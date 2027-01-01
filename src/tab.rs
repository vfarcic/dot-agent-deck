use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use thiserror::Error;

use crate::agent_pty::TabMembership;
use crate::event::AgentType;
use crate::pane::{
    AgentSpawnOptions, CloseTabOutcome, PaneController, PaneError, close_panes_concurrently_with,
};
use crate::project_config::{
    OrchestrationConfig, OrchestrationRoleConfig, resolve_orchestration_name,
};

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

pub type TabId = u32;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum TabError {
    #[error("Cannot close the dashboard tab")]
    CannotCloseDashboard,
    #[error("Tab index {0} out of bounds")]
    IndexOutOfBounds(usize),
    #[error("Pane error: {0}")]
    Pane(#[from] PaneError),
    /// Hydration-time API mismatch (PRD #76 M2.12 fixup auditor #3):
    /// the caller passed a `role_pane_ids` vec whose length did not
    /// match `config.roles.len()`. Reported as an error rather than
    /// panicking so a malformed daemon record + a future-caller bug
    /// can't crash the TUI from a hydration-only API.
    #[error(
        "open_orchestration_tab_with_existing_role_panes: role_pane_ids length {got} does not match config.roles.len() {expected}"
    )]
    MismatchedRoleCount { expected: usize, got: usize },
    /// Issue #868: `add_role_to_existing_orchestration`
    /// would otherwise append past
    /// [`crate::agent_pty::ORCHESTRATION_ROLE_INDEX_MAX`] with nothing to
    /// enforce it — the wire-boundary validators
    /// (`validate_tab_membership`/`validate_orchestration_surface`) never see
    /// this in-process append at all.
    #[error("cannot grow orchestration tab past the maximum of {max} roles")]
    RoleIndexCapExceeded { max: usize },
    /// PRD #1790 Stage 4: a role's pane could not be created after `started`
    /// of the tab's roles had started or may have started — the roles before
    /// it whose panes were created, and the failing role itself when its
    /// start was accepted or its outcome is unknown
    /// ([`PaneError::MayHaveStarted`], audit 7). Closing the created panes
    /// was attempted, but their commands may already have run, so a caller
    /// that would retry the whole tab later (a held saved team) must not: it
    /// could run them a second time.
    #[error(
        "Pane error after {started} of its roles started or may have started: {source}{undone}"
    )]
    PartlyStarted {
        started: usize,
        undone: Undone,
        source: PaneError,
    },
    /// PRD #2662 M9f: this role of a team of a repository did not start.
    #[error("role {role} did not start: {source}{undone}")]
    Role {
        role: String,
        undone: Undone,
        source: PaneError,
    },
    /// Issue #929: an `on_demand` orchestration refused before any role
    /// started, because the daemon does not support on-demand orchestrations
    /// (or could not be asked). Carries the sentence the user reads.
    #[error("{0}")]
    OnDemandUnsupported(String),
}

/// PRD #2662 M9f: what became of the roles that a team which did not start
/// had started.
#[derive(Debug, Default)]
pub struct Undone {
    pub closed: Vec<String>,
    /// Those that could not be closed: their panes are still there.
    pub left: Vec<LeftRole>,
}

#[derive(Debug)]
pub struct LeftRole {
    pub role: String,
    pub pane_id: String,
    pub why: String,
}

impl std::fmt::Display for Undone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.closed.is_empty() {
            write!(f, ". Closed again: {}", self.closed.join(", "))?;
        }
        if !self.left.is_empty() {
            let left = self.left.iter();
            let left = left.map(|one| format!("{} ({})", one.role, one.why));
            let left: Vec<String> = left.collect();
            write!(
                f,
                ". Could not be closed, and may still run: {}. Close it from its card",
                left.join(", ")
            )?;
        }
        Ok(())
    }
}

impl TabError {
    /// Why a tab's start failed, for the user
    /// ([`PaneError::start_failure_words`]).
    pub fn start_failure_words(&self) -> String {
        match self {
            Self::Pane(source) => source.start_failure_words(),
            Self::PartlyStarted {
                started,
                undone,
                source,
            } => format!(
                "after {started} of its roles started or may have started: {}{undone}",
                source.start_failure_words()
            ),
            Self::Role {
                role,
                undone,
                source,
            } => format!(
                "role {role} did not start: {}{undone}",
                source.start_failure_words()
            ),
            _ => self.to_string(),
        }
    }

    /// PRD #1790 Stage 4: whether any role of the tab started, or may have
    /// started, before this error ([`TabError::PartlyStarted`]).
    pub fn started_any(&self) -> bool {
        match self {
            TabError::PartlyStarted { .. } => true,
            TabError::Role { undone, .. } => !(undone.closed.is_empty() && undone.left.is_empty()),
            _ => false,
        }
    }

    /// The roles that are left running although their team did not start.
    pub fn left(&self) -> &[LeftRole] {
        match self {
            TabError::PartlyStarted { undone, .. } | TabError::Role { undone, .. } => &undone.left,
            _ => &[],
        }
    }
}

// ---------------------------------------------------------------------------
// Orchestration status
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrchestrationStatus {
    WaitingForOrchestrator,
    Delegated,
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrchestrationRoleStatus {
    Waiting,
    Working,
    Done,
    /// PRD #76 M2.12: the role's agent pane was not present in the daemon
    /// on reconnect — either the agent died before the TUI reattached or
    /// hydration couldn't locate it. The slot is preserved on the
    /// orchestration tab as a dead placeholder rather than silently
    /// respawned (design decision 4), so the user can decide whether to
    /// re-run the orchestration.
    Failed,
}

// ---------------------------------------------------------------------------
// Tab enum
// ---------------------------------------------------------------------------

// A deck holds one Dashboard and a handful of orchestration tabs, stored once
// in `TabManager::tabs` and matched on everywhere; boxing the large variant
// would buy nothing measurable and cost a `Box` at every construction and
// pattern.
#[allow(clippy::large_enum_variant)]
pub enum Tab {
    Dashboard {
        /// PRD #83: session id of the dashboard card last selected on this
        /// tab. `None` = no remembered selection (defaults to the first
        /// card). Keyed by stable session id, not a positional index, so
        /// filter/sort changes and session restarts don't move the
        /// selection to the wrong card. `UiState.selected_index` is
        /// derived from this each frame.
        selected_session_id: Option<String>,
        /// PRD #313: whether this tab's focused pane takes the whole frame,
        /// with the card sidebar and the non-focused panes not drawn. Ephemeral
        /// and per-tab, exactly like [`Tab::Orchestration::zoomed`] — the two
        /// are deliberately separate values rather than one global, so zooming
        /// the Dashboard does not silently zoom an orchestration tab you were
        /// supervising, or the reverse.
        zoomed: bool,
    },
    Orchestration {
        id: TabId,
        name: String,
        /// Pane IDs for each role, in the same order as config roles.
        role_pane_ids: Vec<String>,
        /// Per-role status for the orchestration sidebar.
        role_statuses: Vec<OrchestrationRoleStatus>,
        cwd: String,
        /// PRD #83: which role pane has focus on this tab, keyed by stable
        /// pane id. `None` = default to the start (orchestrator) role pane
        /// on switch-in.
        focused_role_pane_id: Option<String>,
        /// Index into `role_pane_ids` for the start (orchestrator) role.
        start_role_index: usize,
        /// Pre-built prompt to inject into the start role once it is ready.
        orchestrator_prompt: Option<String>,
        /// Full orchestration config, kept for dispatch (M5) access to
        /// role prompt_template, clear flag, and command.
        config: OrchestrationConfig,
        /// Tracks whether the orchestration is waiting, delegated, or completed.
        status: OrchestrationStatus,
        /// PRD #336: whether the sidebar/pane-column split is toggled to the
        /// narrower-sidebar 25/75 ratio. `false` = the 34/66 default.
        ///
        /// The split is GLOBAL, not per-tab: sidebar width is a reading
        /// preference, not a property of which orchestration is open. This
        /// field is therefore a per-tab *mirror* of
        /// [`TabManager::orchestration_split_narrow`], which is the single
        /// source of truth. Only two writers exist, both inside `TabManager`
        /// and both in this file — the construction sites (which seed it from
        /// the global) and [`TabManager::toggle_orchestration_split`] (which
        /// rewrites the global and every open orchestration tab in one pass).
        /// Nothing outside `TabManager` may write it, so the invariant "every
        /// `Tab::Orchestration::split_narrow` equals the global" holds at every
        /// point a reader could observe it, with no call-ordering requirement.
        ///
        /// Deliberately not persisted across launches — a fresh process starts
        /// at the 34/66 default (PRD #336 keeps persistence out of scope).
        split_narrow: bool,
        /// PRD #313: whether this tab's focused role pane is zoomed to the
        /// whole frame, with the sidebar and the non-focused panes not drawn.
        /// `false` = the normal supervisory view.
        ///
        /// Unlike [`Self::Orchestration::split_narrow`] this is **per-tab and
        /// is itself the source of truth** — there is deliberately no
        /// `TabManager`-level global mirroring it. tmux zooms a *window*, not a
        /// session, and the two states answer different questions: the split is
        /// a standing reading preference, while zoom says "I have stopped
        /// supervising and am working in *this* agent". A tab the user never
        /// zoomed must not silently lose its sidebar, which a global would do —
        /// and keeping it per-tab means no cross-tab broadcast loop like
        /// [`TabManager::toggle_orchestration_split`]'s is needed at all.
        ///
        /// Ephemeral in the same way, and more so: not persisted across
        /// launches *and* not written to the saved session, so a detach/reattach
        /// always returns the full supervisory view. It is pure presentation —
        /// nothing about it reaches the daemon.
        zoomed: bool,
        /// Issue #868: the PRD #140 per-tab
        /// orchestration id this tab was opened under, when it has one —
        /// `None` for a tab opened without one (a test fixture, or a caller
        /// that has no surface to read it from). [`TabManager::orchestration_tab_index_for`]
        /// requires this to match a candidate surface's own token whenever
        /// BOTH sides carry one, rather than falling back to the bare
        /// `(cwd, name)` tuple that cannot tell two same-named, same-cwd
        /// orchestration instances apart.
        orchestration_id: Option<String>,
        /// Issue #1233: the per-publish coordinator-context file this tab's
        /// pending or last delivered prompt names, so the compaction and
        /// `/clear` re-arm reads the task back from this orchestration's own
        /// file (`orchestrator_context::reassert_orchestrator_prompt`). Set when
        /// the TUI's `Ctrl+n` opens the tab and replaced by every re-arm.
        /// A tab rebuilt from the daemon's records
        /// ([`TabManager::open_orchestration_tab_with_existing_role_panes`]) or
        /// from a live surface opens with `None` and is then given the path the
        /// daemon recorded for its start role
        /// ([`TabManager::set_orchestration_context_path`], issue #1395) — only
        /// when that path names a per-publish file directly under the tab's own
        /// project (`agent_pty::is_own_context_path`). Left `None`, the tab
        /// re-arms with no task and the TUI says so (issue #1395).
        context_path: Option<std::path::PathBuf>,
        /// Issue #929 (review R4): the role names of the slots this tab added
        /// for on-demand instances, so a slot is known to be an instance
        /// from how it was added, not guessed from its name: a declared role
        /// named `reviewer-1` is a declared role. A closed instance's slot is
        /// removed from the tab with its name ([`TabManager::forget_closed_panes`]).
        instance_names: Vec<String>,
        /// PRD #82: whether [`Self::Orchestration::context_path`] came from the
        /// daemon's record of this orchestration's start role, which means the
        /// daemon records a context file for it and, when it advertises
        /// [`crate::daemon_protocol::CAP_REARM_ORCHESTRATOR`], re-arms its
        /// coordinator itself. The TUI then leaves the re-arm to the daemon, so
        /// the coordinator is not sent its role twice. `false` for a tab the
        /// TUI's `Ctrl+n` opened: the TUI published its file, the daemon
        /// records none, and the TUI re-arms it.
        context_recorded_by_daemon: bool,
    },
}

impl Tab {
    fn label(&self) -> &str {
        match self {
            Tab::Dashboard { .. } => "Dashboard",
            Tab::Orchestration { name, .. } => name,
        }
    }
}

// ---------------------------------------------------------------------------
// TabManager
// ---------------------------------------------------------------------------

/// PRD #1223: what [`TabManager::forget_externally_closed_pane`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalPaneClose {
    /// The tab had no live pane left and was removed.
    pub tab_removed: bool,
    /// The tab was the active one when the pane was struck.
    pub was_active: bool,
    /// For a removed orchestration tab, the synthetic dead-slot ids it still
    /// carried: each has a placeholder `No agent` card the caller must retire
    /// with the tab. Empty when the tab was kept.
    pub dead_slot_pane_ids: Vec<String>,
}

pub struct TabManager {
    tabs: Vec<Tab>,
    active_index: usize,
    next_id: TabId,
    pane_controller: Arc<dyn PaneController>,
    /// PRD #336: the orchestration sidebar/pane-column split, as a GLOBAL
    /// reading preference — `true` = the narrower-sidebar 25/75 ratio,
    /// `false` = the 34/66 default. Single source of truth; see
    /// [`Tab::Orchestration::split_narrow`] for why it lives here rather than
    /// on the tab, and [`toggle_orchestration_split`](Self::toggle_orchestration_split)
    /// for the one place it changes.
    orchestration_split_narrow: bool,
}

impl TabManager {
    pub fn new(pane_controller: Arc<dyn PaneController>) -> Self {
        Self {
            tabs: vec![Tab::Dashboard {
                selected_session_id: None,
                // PRD #313: a fresh deck is never zoomed; zoom is ephemeral and
                // is not restored from a saved session.
                zoomed: false,
            }],
            active_index: 0,
            next_id: 1,
            pane_controller,
            orchestration_split_narrow: false,
        }
    }

    /// PRD #336: the current GLOBAL orchestration split. Read by the spawn
    /// path so a role pane's PTY opens at the width it will actually be
    /// rendered at, rather than at the default the tab no longer starts from.
    pub fn orchestration_split_narrow(&self) -> bool {
        self.orchestration_split_narrow
    }

    /// PRD #336: flip the GLOBAL orchestration split and apply it to every
    /// open orchestration tab, returning the new value.
    ///
    /// The split is global because sidebar width is a reading preference, not
    /// a property of which orchestration is open: per-tab state meant every
    /// newly opened tab reset to 34/66, so anyone who prefers the narrow
    /// sidebar re-toggled forever.
    ///
    /// Owning it here — rather than in a thread-local or a free-floating
    /// global, as an earlier revision did — is what keeps the global scope
    /// from recreating that revision's ordering hazard. `TabManager` already
    /// owns `tabs`, so the write to the global and the writes to every tab
    /// happen together in one `&mut self` method that cannot be observed
    /// half-applied. No caller has to remember to sync anything before
    /// rendering, which is precisely the assumption the thread-local rested
    /// on.
    pub fn toggle_orchestration_split(&mut self) -> bool {
        let narrow = !self.orchestration_split_narrow;
        self.orchestration_split_narrow = narrow;
        for tab in &mut self.tabs {
            if let Tab::Orchestration { split_narrow, .. } = tab {
                *split_narrow = narrow;
            }
        }
        narrow
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn active_index(&self) -> usize {
        self.active_index
    }

    pub fn active_tab(&self) -> &Tab {
        &self.tabs[self.active_index]
    }

    pub fn active_tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active_index]
    }

    pub fn switch_to(&mut self, index: usize) -> bool {
        if index < self.tabs.len() {
            self.active_index = index;
            true
        } else {
            false
        }
    }

    /// PRD #83 M2 — capture the process-wide focused pane id into the
    /// currently active tab's per-tab selection field, just before a tab
    /// switch leaves it. Orchestration tabs record the focused role pane. A focused pane
    /// that doesn't belong to the active tab (e.g. focus moved elsewhere
    /// programmatically) leaves the field unchanged. Dashboard is a
    /// no-op: its `selected_session_id` is maintained every frame from
    /// the focused pane by the render loop, which has the session list
    /// this method lacks.
    pub fn capture_focus_on_switch_out(&mut self) {
        let focused = self.pane_controller.focused_pane_id();
        match &mut self.tabs[self.active_index] {
            Tab::Dashboard { .. } => {}
            Tab::Orchestration {
                role_pane_ids,
                focused_role_pane_id,
                ..
            } => {
                let Some(focused) = focused else { return };
                if role_pane_ids.iter().any(|id| id == &focused) {
                    *focused_role_pane_id = Some(focused);
                }
            }
        }
    }

    /// PRD #83 — record that `pane_id` is now the focused pane of the
    /// active tab, updating its per-tab selection field. Used by the
    /// programmatic "jump to the tab owning this pane and focus it"
    /// paths (Enter-on-card, config-prompt focus) so the tab's remembered
    /// focus matches the pane the controller was just told to focus —
    /// otherwise the next render would highlight a stale pane. Dashboard is a no-op
    /// (its selection is keyed by session id, synced from the render loop).
    pub fn record_focus(&mut self, pane_id: &str) {
        self.record_focus_on_tab(self.active_index, pane_id);
    }

    /// The per-tab half of [`Self::record_focus`], for the one caller that has
    /// to write a tab OTHER than the active one: issue #949's
    /// [`Self::apply_focus_snapshot`], which restores every tab's remembered
    /// pane in one pass at startup and so cannot switch to each in turn.
    /// Out-of-range indices are ignored rather than panicking, because unlike
    /// `active_index` the caller's index comes from a search that can miss.
    pub fn record_focus_on_tab(&mut self, tab_index: usize, pane_id: &str) {
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        match tab {
            Tab::Dashboard { .. } => {}
            Tab::Orchestration {
                role_pane_ids,
                focused_role_pane_id,
                ..
            } => {
                if role_pane_ids.iter().any(|id| id == pane_id) {
                    *focused_role_pane_id = Some(pane_id.to_string());
                }
            }
        }
    }

    /// PRD #83 M2/M4 — restore the active tab's remembered pane focus on
    /// switch-in by calling `focus_pane` on the embedded controller.
    /// Orchestration tabs focus their remembered role pane (or
    /// the start role pane). A remembered id that no longer exists in the
    /// tab's live pane set is cleared and the default is focused instead
    /// (stale-id fallback). Dashboard is a no-op HERE — its selection is keyed by
    /// session id, not a pane id, and `TabManager` carries no session→pane map, so
    /// its remembered card is re-focused by `switch_tab_with_focus` (which has the
    /// live snapshot) instead. The two decks are otherwise symmetric: each keeps
    /// its remembered selection on leave and re-focuses it on return.
    /// Returns the pane id focus was restored to (if any) so callers can keep a
    /// focus baseline in sync — PRD #113 (PR #151) uses it to pre-seed
    /// `UiState.last_focused_pane_id`, so the switch-induced focus change isn't
    /// read as a reactivating user transition by the next reconcile frame.
    pub fn restore_focus_on_switch_in(&mut self) -> Option<String> {
        let target: Option<String> = match &mut self.tabs[self.active_index] {
            Tab::Dashboard { .. } => None,
            Tab::Orchestration {
                role_pane_ids,
                focused_role_pane_id,
                start_role_index,
                ..
            } => {
                let is_live = |id: &String| {
                    !id.is_empty()
                        && !crate::ui::is_dead_slot_pane_id(id)
                        && role_pane_ids.iter().any(|p| p == id)
                };
                if let Some(id) = focused_role_pane_id.as_ref()
                    && !is_live(id)
                {
                    *focused_role_pane_id = None;
                }
                focused_role_pane_id.clone().or_else(|| {
                    // Default to the start role pane, else the first live role pane.
                    role_pane_ids
                        .get(*start_role_index)
                        .filter(|id| is_live(id))
                        .cloned()
                        .or_else(|| role_pane_ids.iter().find(|id| is_live(id)).cloned())
                })
            }
        };
        if let Some(id) = target.as_ref() {
            let _ = self.pane_controller.focus_pane(id);
        }
        target
    }

    /// Issue #949 — whether `pane_id` is a value worth remembering as focus at
    /// all. The same three-part predicate `restore_focus_on_switch_in` applies
    /// to a stored id, minus the per-tab membership term (which a
    /// [`Self::tab_index_owning_pane`] lookup answers instead): non-empty, and
    /// not a synthetic dead-slot id.
    ///
    /// Filtering at CAPTURE as well as at restore is what keeps the two halves
    /// consistent — a dead-slot id written to disk would be cleared by
    /// `restore_focus_on_switch_in` the moment the tab was switched in anyway,
    /// so storing one buys a fallback dressed up as a restore.
    fn focus_worth_remembering(pane_id: &str) -> bool {
        !pane_id.is_empty() && !crate::ui::is_dead_slot_pane_id(pane_id)
    }

    /// Issue #949 — the tab that owns `pane_id`. This is exactly
    /// [`Self::tab_index_for_pane`], which already rejects empty and dead-slot
    /// ids; the name is kept because it says what the focus-snapshot callers
    /// are asking.
    pub fn tab_index_owning_pane(&self, pane_id: &str) -> Option<usize> {
        self.tab_index_for_pane(pane_id)
    }

    /// Issue #949 — snapshot where the user is looking, for
    /// [`crate::config::SavedFocus`]. Answers `None` when there is nothing worth
    /// remembering: a deck whose only tab is the Dashboard has no per-tab focus
    /// to restore and no tab choice to make, and answering `Some` there would
    /// keep an otherwise-empty `session.toml` alive purely to record that the
    /// only tab was active.
    ///
    /// The ACTIVE tab's entry comes from the pane controller rather than from
    /// the tab's own field, because an orchestration tab stores `None` to mean
    /// "the start role's pane" — and the value has to double as the locator for
    /// which tab was active, which `None` cannot do. Every other tab's entry is
    /// its own remembered field, which is exactly what
    /// `capture_focus_on_switch_out` put there when the user left it.
    pub fn capture_focus_snapshot(&self) -> Option<crate::config::SavedFocus> {
        if self.tabs.len() <= 1 {
            return None;
        }
        let active_pane = self
            .pane_controller
            .focused_pane_id()
            .filter(|id| Self::focus_worth_remembering(id))
            .filter(|id| self.tab_index_owning_pane(id) == Some(self.active_index));
        let mut tab_panes: Vec<String> = Vec::new();
        for (index, tab) in self.tabs.iter().enumerate() {
            let remembered = match tab {
                // The Dashboard's selection is keyed by SESSION id, not a pane
                // id, so it has no entry here; `restore_focus_on_switch_in` is
                // a no-op for it for the same reason.
                Tab::Dashboard { .. } => None,
                Tab::Orchestration {
                    focused_role_pane_id,
                    ..
                } => focused_role_pane_id.clone(),
            };
            let entry = if index == self.active_index {
                active_pane.clone().or(remembered)
            } else {
                remembered
            };
            if let Some(id) = entry.filter(|id| Self::focus_worth_remembering(id))
                && !tab_panes.contains(&id)
            {
                tab_panes.push(id);
            }
        }
        Some(crate::config::SavedFocus {
            version: 1,
            dashboard_active: matches!(self.tabs[self.active_index], Tab::Dashboard { .. }),
            active_pane,
            tab_panes,
        })
    }

    /// Issue #949 — write a captured [`crate::config::SavedFocus`] back onto
    /// the live tabs, and answer which tab the deck should land on (`None` =
    /// leave the caller's own landing choice alone).
    ///
    /// **Liveness of a value this process has never seen.** Every id is
    /// re-resolved against the tabs that exist NOW, and an id no tab owns is
    /// dropped: a pane the user closed in the meantime, or a role whose agent
    /// died (hydration gives such a role a synthetic dead-slot id, so the
    /// remembered real id matches nothing). A dropped id leaves that tab's
    /// remembered focus untouched, so `restore_focus_on_switch_in` falls back to
    /// the start role exactly as it does today — a graceful degrade to current
    /// behaviour, and never a landing on a dead role.
    ///
    /// **A remembered Dashboard is a real position, not an absent one.** When
    /// it is what was recorded, restore it — deliberately overriding PRD #111's
    /// "land a reconnect on the first rebuilt orchestration tab", which exists
    /// to stop a reconnect showing an overview the user never chose. When the
    /// user DID choose the overview, honouring that serves the same intent;
    /// #111's heuristic stays in force whenever nothing was remembered. The
    /// Dashboard is located by KIND rather than assumed to be index 0, since
    /// nothing else here depends on its position.
    ///
    /// The Dashboard's own card selection is deliberately not restored: it is
    /// keyed by session id rather than by a pane id, and the render loop's
    /// per-frame `reconcile_dashboard_selection` re-arms the highlight from the
    /// focused pane, so there is nothing here that would not be recomputed.
    pub fn apply_focus_snapshot(&mut self, snapshot: &crate::config::SavedFocus) -> Option<usize> {
        for pane_id in &snapshot.tab_panes {
            if let Some(index) = self.tab_index_owning_pane(pane_id) {
                self.record_focus_on_tab(index, pane_id);
            }
        }
        match snapshot.active_pane.as_deref() {
            Some(pane_id) => self.tab_index_owning_pane(pane_id),
            None if snapshot.dashboard_active => self
                .tabs
                .iter()
                .position(|tab| matches!(tab, Tab::Dashboard { .. })),
            None => None,
        }
    }

    pub fn show_tab_bar(&self) -> bool {
        self.tabs.len() > 1
    }

    pub fn tab_labels(&self) -> Vec<String> {
        self.tabs.iter().map(|t| t.label().to_string()).collect()
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn tabs_mut(&mut self) -> &mut [Tab] {
        &mut self.tabs
    }

    /// Open a new orchestration tab. Creates one pane per role.
    /// `orchestrator_prompt` is injected into the start role once its agent is ready.
    /// Returns `(tab_index, role_pane_ids)`.
    ///
    /// The orchestrator is the role the config's one rule seats
    /// ([`OrchestrationConfig::orchestrator_role_index`], issue #523); see
    /// [`Self::open_orchestration_tab_seated`] for the one caller that seats a
    /// different role on purpose.
    pub fn open_orchestration_tab(
        &mut self,
        config: &OrchestrationConfig,
        cwd: &str,
        orchestrator_prompt: Option<String>,
        display_title: Option<&str>,
        spawn_dims: (u16, u16),
    ) -> Result<(usize, Vec<String>), TabError> {
        self.open_orchestration_tab_seated(
            config,
            cwd,
            orchestrator_prompt,
            display_title,
            spawn_dims,
            None,
        )
    }

    /// [`Self::open_orchestration_tab`] with an explicit orchestrator SEAT.
    ///
    /// `seat` is `None` everywhere but the snapshot restore, which passes the
    /// SAVED start cursor: PRD #89 F3 honours that cursor even where it
    /// differs from what the config would seat now (`session/restore/011`),
    /// and it has to be honoured by the membership sent to the daemon (who may
    /// `delegate`) and the Pi seed as well as by focus and prompt delivery, or
    /// the prompt lands on one pane while a different one is registered to act
    /// on it (issue #523 review). An out-of-range `seat` falls back to the
    /// config's rule; the restore path has already refused one as drift.
    pub fn open_orchestration_tab_seated(
        &mut self,
        config: &OrchestrationConfig,
        cwd: &str,
        orchestrator_prompt: Option<String>,
        display_title: Option<&str>,
        spawn_dims: (u16, u16),
        seat: Option<usize>,
    ) -> Result<(usize, Vec<String>), TabError> {
        self.open_orchestration_tab_inner(
            config,
            cwd,
            orchestrator_prompt,
            display_title,
            spawn_dims,
            seat,
            None,
            None,
        )
    }

    /// PRD #2662 M9f: a team of `repository`, which the deck prepared as
    /// `repository.prepared` with its project folder at `project_dir`. The deck
    /// fills in what each role runs and its first message, so the tab delivers
    /// none.
    pub fn open_repository_team(
        &mut self,
        team: &OrchestrationConfig,
        repository: &crate::substrate::repository::RepositorySource,
        project_dir: &str,
        display_title: Option<&str>,
        spawn_dims: (u16, u16),
    ) -> Result<(usize, Vec<String>), TabError> {
        self.open_orchestration_tab_inner(
            team,
            project_dir,
            None,
            display_title,
            spawn_dims,
            None,
            None,
            Some(repository),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_orchestration_tab_inner(
        &mut self,
        config: &OrchestrationConfig,
        cwd: &str,
        orchestrator_prompt: Option<String>,
        // PRD #107 / orchestration-identity fix: the user's form name (the
        // name typed or accepted in the new-pane form — usually the dir
        // basename). Routed to the tab TITLE only (`Tab::Orchestration.name`,
        // rendered by `Tab::label`); when `None`/empty the title falls back
        // to the resolved canonical name. The orchestration IDENTITY stamped
        // on every role pane's `TabMembership` is ALWAYS derived from
        // `resolve_orchestration_name(&config.name, cwd)` — never from this
        // title — so the daemon's delegate role lookup compares against the
        // canonical on-disk config name (see the in-body comment below).
        display_title: Option<&str>,
        // PRD #76 M2.15: initial PTY dims for every role pane in this
        // orchestration. The caller computes these from
        // `terminal.get_frame().area()` + the dashboard-layout helper, so
        // the daemon-side PTY opens at the viewport size instead of the
        // legacy 24×80. Callers without a real viewport (tests) pass
        // `(24, 80)`. PRD #84 M4: the per-frame `resize_panes_to_layout`
        // pass reconciles each role pane to its exact inner area (and the
        // active tab's focus state) on the first frame.
        spawn_dims: (u16, u16),
        seat: Option<usize>,
        // Issue #929: which roles to start, by index (`None` = every role).
        // A role left out gets a dead-slot card instead of a pane; the seated
        // start role is started whatever this says.
        start_roles: Option<&[bool]>,
        // PRD #2662 M9f: where the roles' work comes from, on a deck in a
        // cluster; `cwd` then is the deck's own folder for the team, and no
        // role starts in it.
        repository: Option<&crate::substrate::repository::RepositorySource>,
    ) -> Result<(usize, Vec<String>), TabError> {
        // Issue #929: an on-demand orchestration opens only against a daemon
        // that starts its workers on delegate; an older one would start none
        // of them, so the open is refused before any role starts.
        self.pane_controller
            .require_on_demand_orchestration(config.on_demand)
            .map_err(TabError::OnDemandUnsupported)?;
        let mut role_pane_ids: Vec<String> = Vec::with_capacity(config.roles.len());
        let (spawn_rows, spawn_cols) = spawn_dims;

        // PRD #201 native prompt delivery: when the START (orchestrator) role is
        // a Pi pane, its first prompt is delivered NATIVELY — stashed daemon-side
        // at spawn time (`AgentSpawnOptions.seed`) and pulled by the pane's
        // extension via `get-seed` → `pi.sendUserMessage`, dissolving the last
        // keystroke-injection workaround. For a Pi start role we therefore (a)
        // attach the seed at spawn below, and (b) DROP the tab's
        // `orchestrator_prompt` so the render-loop PTY-injection site
        // (`ui.rs`) skips it — the daemon owns delivery (native pull + its own
        // PTY-injection safety net). A non-Pi start role is unchanged: no seed,
        // and the tab keeps `orchestrator_prompt` for the existing injection.
        // Issue #523: the ONE answer to "which role is the orchestrator",
        // by the rule the daemon's dispatched spawn also reads. It decides the
        // membership flag below (i.e. which pane the daemon lets `delegate`),
        // the Pi seed, and `start_role_index` (default focus, the all-clear
        // focus move and where `orchestrator_prompt` is delivered). Before #523
        // those read the bare `start` flag, with a role-0 fallback and no
        // name-based one, so a config that named its orchestrator but set no
        // `start` opened with the prompt on whichever role came first.
        let orch_idx = seat
            .filter(|i| *i < config.roles.len())
            .unwrap_or_else(|| config.orchestrator_role_index());
        let start_role_is_pi = config
            .roles
            .get(orch_idx)
            // Issue #308: the role's RESOLVED type — its `agent = "…"`
            // declaration when it made one, else the type derived from the
            // command — so a Pi orchestrator launched through a wrapper script
            // still gets native seeding instead of silently falling back to
            // keystroke injection.
            .map(|r| r.resolved_agent_type() == Some(AgentType::Pi))
            .unwrap_or(false);

        // CodeRabbit round-9 #7 / round-10 #1: `config.name` defaults
        // to an empty string when the user didn't name their
        // orchestration. We fall back to the cwd basename so the
        // daemon-side `TabMembership` carries the same resolved label
        // as the local `Tab::Orchestration` record AND the same label
        // that `load_project_config` now writes into the parsed
        // `OrchestrationConfig.name` on the daemon side. Without that
        // three-way agreement, every Orchestration `TabMembership`
        // would echo "" on reconnect (`partition_hydrated_panes` keys
        // against `("", cwd)`, collapsing parallel unnamed
        // orchestrations) AND the daemon's `handle_delegate` lookup
        // would never match the role's `prompt_template` for
        // unnamed orchestrations.
        let resolved_name = resolve_orchestration_name(&config.name, std::path::Path::new(cwd));

        // PRD #107 / orchestration-identity fix: decouple the display TITLE
        // from the orchestration IDENTITY. `resolved_name` is the canonical
        // identity (config name, or the cwd-basename fallback for an unnamed
        // orchestration — matching `load_project_config`'s normalization so
        // the daemon's `lookup_orchestration_role` resolves the role and its
        // `clear`/`prompt_template`). The `title` is purely cosmetic and may
        // be the user's form name. Pre-fix these were one field, so the
        // form/basename leaked into the identity and broke the delegate
        // respawn in every worktree whose basename != the config name.
        // Normalise the user-typed form name once: `None`/empty collapses to
        // `None` so both the local title and the persisted membership fall
        // back to the canonical `resolved_name`.
        let display_title_owned = display_title.filter(|t| !t.is_empty()).map(str::to_string);
        let title = display_title_owned
            .clone()
            .unwrap_or_else(|| resolved_name.clone());

        // PRD #140 M1.2: mint ONE instance token for the whole tab, before
        // the role loop, and stamp it on every role's membership. This is
        // what makes two tabs of the SAME orchestration in the SAME directory
        // two distinct daemon-side routing groups — `resolved_name` and `cwd`
        // are byte-identical between them, so without the token the daemon
        // cross-delivers delegate/work-done between the two tabs (issue #140).
        let orchestration_id = crate::agent_pty::mint_orchestration_id();

        // PRD #76 M2.12: tag each role pane with its orchestration tab
        // membership so the daemon-side registry can echo it back via
        // `list_agents` and the TUI rebuilds the orchestration tab on
        // reconnect instead of stranding all role panes on the dashboard.
        for (role_index, role) in config.roles.iter().enumerate() {
            // Issue #929: a role the restored snapshot did not record as running
            // keeps its card, as a dead slot named by this tab's identity, and
            // starts no process. The start role always starts. In an
            // `on_demand` orchestration it is the only role started at open: a
            // delegate starts each worker.
            let start_this_role = role_index == orch_idx
                || (!config.on_demand
                    && start_roles
                        .is_none_or(|start| start.get(role_index).copied().unwrap_or(true)));
            if !start_this_role {
                role_pane_ids.push(crate::ui::dead_slot_pane_id(
                    &crate::state::OrchestrationIdentity {
                        id: orchestration_id.clone(),
                        name: resolved_name.clone(),
                    },
                    role_index,
                ));
                continue;
            }
            let opts = AgentSpawnOptions {
                display_name: Some(role.name.as_str()),
                tab_membership: Some(TabMembership::Orchestration {
                    name: resolved_name.clone(),
                    role_index,
                    role_name: role.name.clone(),
                    is_start_role: role_index == orch_idx,
                    // Round-11 auditor #C: carry the orchestration's
                    // cwd (shared across every role pane in this tab)
                    // so the daemon can disambiguate two unnamed
                    // orchestrations whose basenames collide.
                    orchestration_cwd: Some(cwd.to_string()),
                    // PRD #107 follow-up: persist the user-typed title on
                    // every role pane so reattach restores it (see the
                    // hydration path in `open_orchestration_tab_with_existing_role_panes`).
                    display_title: display_title_owned.clone(),
                    // PRD #140 M1.2: same token on every role of this tab.
                    orchestration_id: Some(orchestration_id.clone()),
                }),
                rows: spawn_rows,
                cols: spawn_cols,
                // PRD #76 M2.13: tag each role's daemon-side registry
                // entry with the agent type inferred from its command
                // (e.g. `claude` → `ClaudeCode`). The daemon echoes this
                // back via `list_agents` on reconnect so the hydration
                // path can build the placeholder session with the right
                // type instead of "No agent".
                // Issue #308: a role may DECLARE its agent (`agent = "codex"`)
                // for a command no parser can resolve — `devbox run -- codex`,
                // `make codex`, a bespoke `run-codex.sh`. The declaration wins
                // here, so such a role badges and wraps at spawn instead of
                // reading "No agent" until its first delegated task.
                agent_type: role.resolved_agent_type(),
                // PRD #201: only the Pi start-role pane is started with its
                // prompt as the seed, which the daemon posts as the pane's
                // first inbox message (PRD #1666 S5).
                seed: if role_index == orch_idx && start_role_is_pi {
                    orchestrator_prompt.clone()
                } else {
                    None
                },
                // Issue #1540: a role start never becomes the deck's last
                // command.
                remember_command: false,
                authoring_kind: None,
                from_snapshot: false,
                repository: repository.cloned(),
            };
            let (pane_id, _resolved) = match self.pane_controller.create_pane_with_options(
                Some(&role.command),
                repository.is_none().then_some(cwd),
                opts,
            ) {
                Ok(p) => p,
                Err(e) => {
                    // Try to close any panes already created (a dead slot has
                    // none); a close that fails is not retried, and its pane
                    // stays for the caller to show.
                    let mut undone = Undone::default();
                    for (id, role) in role_pane_ids
                        .iter()
                        .zip(&config.roles)
                        .filter(|(id, _)| !crate::ui::is_dead_slot_pane_id(id))
                    {
                        let role = role.name.clone();
                        match self.pane_controller.close_pane(id) {
                            Ok(()) => undone.closed.push(role),
                            Err(why) => undone.left.push(LeftRole {
                                role,
                                pane_id: id.clone(),
                                why: why.to_string(),
                            }),
                        }
                    }
                    let mut started = undone.closed.len() + undone.left.len();
                    // PRD #1790 audit 7: this role's own start may have run
                    // although its pane was not created.
                    if matches!(e, PaneError::MayHaveStarted(_)) {
                        started += 1;
                    }
                    // PRD #1790 Stage 4: say whether any role started or may
                    // have, since its command may have run whatever became of
                    // its pane.
                    return Err(if repository.is_some() {
                        TabError::Role {
                            role: role.name.clone(),
                            undone,
                            source: e,
                        }
                    } else if started == 0 {
                        TabError::Pane(e)
                    } else {
                        TabError::PartlyStarted {
                            started,
                            undone,
                            source: e,
                        }
                    });
                }
            };
            role_pane_ids.push(pane_id);
        }

        let id = self.next_id;
        self.next_id += 1;

        let start_role_index = orch_idx;

        self.tabs.push(Tab::Orchestration {
            id,
            // Display TITLE only (see `title` above). The IDENTITY lives on
            // each role pane's `TabMembership::Orchestration.name`, which used
            // `resolved_name`.
            name: title,
            role_pane_ids: role_pane_ids.clone(),
            // Issue #929: a dead slot reads `Failed`, as on a rebuilt tab.
            role_statuses: role_pane_ids
                .iter()
                .map(|id| {
                    if crate::ui::is_dead_slot_pane_id(id) {
                        OrchestrationRoleStatus::Failed
                    } else {
                        OrchestrationRoleStatus::Waiting
                    }
                })
                .collect(),
            cwd: cwd.to_string(),
            focused_role_pane_id: None,
            start_role_index,
            // PRD #201: a Pi start role is seeded natively at spawn, so drop the
            // prompt here — the render-loop injection site skips a `None`.
            orchestrator_prompt: if start_role_is_pi {
                None
            } else {
                orchestrator_prompt
            },
            config: config.clone(),
            status: OrchestrationStatus::WaitingForOrchestrator,
            // A brand-new tab has no waiting-episode history to edge-trigger
            // off of.
            // PRD #336: adopt the current GLOBAL split, not the 34/66 default.
            split_narrow: self.orchestration_split_narrow,
            // PRD #313: zoom is PER-TAB, so a newly opened tab always starts
            // unzoomed regardless of what any other tab is doing.
            zoomed: false,
            // Issue #868: reuse the SAME instance token minted
            // above and stamped on every role's `TabMembership`, rather
            // than minting a second one — this tab's identity and its role
            // panes' daemon-side identity must be the same token.
            orchestration_id: Some(orchestration_id.clone()),
            // Issue #1233: set by the caller that published the context
            // (`set_orchestration_context_path`), which knows the file.
            context_path: None,
            instance_names: Vec::new(),
            context_recorded_by_daemon: false,
        });

        let index = self.tabs.len() - 1;
        self.active_index = index;

        Ok((index, role_pane_ids))
    }

    /// Issue #1233: record which per-publish context file the orchestration tab
    /// at `index` was opened with ([`Tab::Orchestration`]'s `context_path`). A
    /// no-op for any other tab or an index out of range.
    pub fn set_orchestration_context_path(
        &mut self,
        index: usize,
        path: Option<std::path::PathBuf>,
    ) {
        if let Some(Tab::Orchestration { context_path, .. }) = self.tabs.get_mut(index) {
            *context_path = path;
        }
    }

    /// PRD #82: [`Self::set_orchestration_context_path`] for a path taken from
    /// the daemon's record of the orchestration's start role (issue #1395),
    /// which also marks the tab as one whose context file the daemon records
    /// ([`Tab::Orchestration`]'s `context_recorded_by_daemon`).
    pub fn set_daemon_recorded_context_path(&mut self, index: usize, path: std::path::PathBuf) {
        if let Some(Tab::Orchestration {
            context_path,
            context_recorded_by_daemon,
            ..
        }) = self.tabs.get_mut(index)
        {
            *context_path = Some(path);
            *context_recorded_by_daemon = true;
        }
    }

    /// Issue #929: [`Self::open_orchestration_tab_seated`] for the daemon-empty
    /// session restore, starting only the roles `start_roles` marks (see
    /// [`crate::config::OrchestrationSnapshot::roles_to_start_on_restore`]).
    /// Each other role keeps its card as a dead slot, as on a tab rebuilt from
    /// a daemon whose agent for that role is gone; the returned ids hold that
    /// slot's synthetic id, which is no pane and must not be registered as one.
    #[allow(clippy::too_many_arguments)]
    pub fn open_orchestration_tab_restoring(
        &mut self,
        config: &OrchestrationConfig,
        cwd: &str,
        orchestrator_prompt: Option<String>,
        display_title: Option<&str>,
        spawn_dims: (u16, u16),
        seat: Option<usize>,
        start_roles: &[bool],
    ) -> Result<(usize, Vec<String>), TabError> {
        self.open_orchestration_tab_inner(
            config,
            cwd,
            orchestrator_prompt,
            display_title,
            spawn_dims,
            seat,
            Some(start_roles),
            None,
        )
    }

    /// Issue #929: before a saved-session snapshot is written, record on each
    /// orchestration tab's saved block (keyed by its start role's pane) which
    /// roles are running: those whose slot holds a pane in `live_panes`, the
    /// daemon-managed set the snapshot is built from. An emptied slot or a
    /// dead-slot placeholder is not running. The block is stamped with
    /// [`crate::config::ORCHESTRATION_SNAPSHOT_VERSION`], which is what tells a
    /// restore the list can be believed. A tab with no saved block is left
    /// alone, as the grow path leaves it (issue #868).
    pub fn record_started_roles(
        &self,
        pane_metadata: &mut HashMap<String, crate::config::SavedPane>,
        live_panes: &HashSet<String>,
    ) {
        for tab in &self.tabs {
            let Tab::Orchestration {
                role_pane_ids,
                start_role_index,
                ..
            } = tab
            else {
                continue;
            };
            let Some(snapshot) = role_pane_ids
                .get(*start_role_index)
                .and_then(|start_pane| pane_metadata.get_mut(start_pane))
                .and_then(|saved| saved.orchestration.as_mut())
            else {
                continue;
            };
            snapshot.version = crate::config::ORCHESTRATION_SNAPSHOT_VERSION;
            snapshot.started_role_indices = role_pane_ids
                .iter()
                .enumerate()
                .filter(|(_, id)| {
                    !id.is_empty()
                        && !crate::ui::is_dead_slot_pane_id(id)
                        && live_panes.contains(id.as_str())
                })
                .map(|(index, _)| index)
                .collect();
        }
    }

    /// PRD #76 M2.12: hydration entry point for orchestration tabs.
    /// Unlike [`open_orchestration_tab`], does not spawn role panes —
    /// `role_pane_ids[i]` is either `Some(existing_pane_id)` (the slot
    /// is wired to that hydrated daemon pane and starts in the `Working`
    /// state) or `None` (the slot is dead: the role's agent terminated
    /// before reconnect, so it's preserved as a placeholder in
    /// `OrchestrationRoleStatus::Failed`, never silently respawned —
    /// design decision 4).
    ///
    /// `orchestrator_prompt` is always `None` because the prompt is
    /// display polish only — the orchestrator role already received it
    /// at start time and has the conversation in its scrollback (design
    /// decision 3). The wire-format `role_pane_ids` length must match
    /// `config.roles.len()`; out-of-bounds role_index entries should be
    /// dropped to the dashboard by the caller (logged as a config-drift
    /// bug per design decision 5).
    ///
    /// Returns `(tab_index, role_pane_ids_flat)` where the flat vec
    /// substitutes empty strings for `None` slots so the existing
    /// `Tab::Orchestration::role_pane_ids: Vec<String>` shape stays
    /// stable. Callers can cross-reference `role_statuses` to tell live
    /// from dead slots.
    pub fn open_orchestration_tab_with_existing_role_panes(
        &mut self,
        config: &OrchestrationConfig,
        cwd: &str,
        role_pane_ids: Vec<Option<String>>,
        display_title: Option<&str>,
        orchestration_id: Option<&str>,
    ) -> Result<(usize, Vec<String>), TabError> {
        self.open_orchestration_tab_with_existing_role_panes_seated(
            config,
            cwd,
            role_pane_ids,
            display_title,
            orchestration_id,
            None,
        )
    }

    /// [`Self::open_orchestration_tab_with_existing_role_panes`] with an
    /// explicit orchestrator seat — the one the daemon registered, read off
    /// the surviving role memberships
    /// ([`OrchestrationConfig::live_orchestrator_seat`], issue #523 review).
    /// `None`, or an out-of-range seat, falls back to the config's rule.
    pub fn open_orchestration_tab_with_existing_role_panes_seated(
        &mut self,
        config: &OrchestrationConfig,
        cwd: &str,
        role_pane_ids: Vec<Option<String>>,
        // PRD #107 follow-up: the user-typed title the daemon echoed back on
        // each role pane's `TabMembership::Orchestration.display_title`. Used
        // for the tab TITLE so detach/reattach preserves the name the user
        // entered; `None`/empty falls back to the canonical resolved name
        // (the pre-fix behaviour). The IDENTITY still derives from
        // `resolve_orchestration_name` below — this is title-only.
        display_title: Option<&str>,
        // Issue #868: the PRD #140 per-tab
        // orchestration id this tab's role panes were hydrated/spawned under
        // -- `bucket.orchestration_id` at the hydration/reconnect call sites,
        // the daemon's `OrchestrationSurface.orchestration_id` at the live
        // `pane spawn` call site, `None` where the caller has neither. Stored on the built tab so
        // `Self::orchestration_tab_index_for` can match by instance instead
        // of the bare `(cwd, name)` tuple.
        orchestration_id: Option<&str>,
        seat: Option<usize>,
    ) -> Result<(usize, Vec<String>), TabError> {
        // M2.12 fixup auditor #3: this is a hydration-oriented API, so
        // mismatched lengths must surface as a `TabError` for the
        // caller to handle (log + fallback to dashboard) rather than
        // panic. The current caller constructs the vec correctly, but
        // a malformed daemon record + a future-caller bug should not
        // tear down the whole TUI.
        if role_pane_ids.len() != config.roles.len() {
            return Err(TabError::MismatchedRoleCount {
                expected: config.roles.len(),
                got: role_pane_ids.len(),
            });
        }

        // Flatten Option<String> → String. Dead slots get the empty
        // sentinel so the Vec<String> shape of `Tab::Orchestration`
        // doesn't have to change. Downstream lookups (`role_pane_ids[i]`
        // for delegation routing in `ui.rs`) will see "" and find no
        // matching pane — same observable effect as the role being
        // missing.
        // Follow-up to 0d5e651 (reviewer finding #5): synthetic
        // dead-slot ids (`__dead-slot__-…`) are seeded into otherwise
        // `None` slots BEFORE this call so the orchestration tab keeps
        // the role's card visible. They are placeholder cards, not
        // live agents — classify them as `Failed` instead of `Working`
        // so any future consumer (e.g. a "role died" badge) reads the
        // correct semantic signal.
        let role_statuses: Vec<OrchestrationRoleStatus> = role_pane_ids
            .iter()
            .map(|slot| match slot {
                Some(id) if crate::ui::is_dead_slot_pane_id(id) => OrchestrationRoleStatus::Failed,
                Some(_) => OrchestrationRoleStatus::Working,
                None => OrchestrationRoleStatus::Failed,
            })
            .collect();
        let role_pane_ids_flat: Vec<String> = role_pane_ids
            .into_iter()
            .map(|slot| slot.unwrap_or_default())
            .collect();

        let id = self.next_id;
        self.next_id += 1;

        // Issue #523: the pane the daemon registered as the orchestrator — the
        // caller's `seat`, read off the memberships — so a rebuilt tab focuses
        // the pane that may delegate; else the config's rule.
        let start_role_index = seat
            .filter(|i| *i < config.roles.len())
            .unwrap_or_else(|| config.orchestrator_role_index());

        // Title-only: prefer the user-typed title the daemon round-tripped,
        // falling back to the canonical resolved name when absent/empty.
        let name = display_title
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| resolve_orchestration_name(&config.name, std::path::Path::new(cwd)));

        self.tabs.push(Tab::Orchestration {
            id,
            name,
            role_pane_ids: role_pane_ids_flat.clone(),
            role_statuses,
            cwd: cwd.to_string(),
            focused_role_pane_id: None,
            start_role_index,
            // Design decision 3: don't replay orchestrator_prompt on
            // reconnect. The orchestrator already received it at start
            // time and the conversation is in its scrollback.
            orchestrator_prompt: None,
            config: config.clone(),
            status: OrchestrationStatus::WaitingForOrchestrator,
            // Not persisted, so a rebuilt tab starts with no waiting-episode
            // history — the same clean slate a fresh one gets above.
            // PRD #336: a hydrated/restored tab adopts the current GLOBAL
            // split, exactly like a freshly opened one — the split belongs to
            // the session, not to the tab. The global itself is not persisted
            // across launches, so a restore during startup lands on the 34/66
            // default; a restore mid-session picks up whatever is in effect.
            split_narrow: self.orchestration_split_narrow,
            // PRD #313: zoom is ephemeral view state and is never persisted, so
            // a hydrated/restored tab comes back with the full supervisory view.
            zoomed: false,
            orchestration_id: orchestration_id.map(str::to_string),
            // Set afterwards from the daemon's record of the start role, when it
            // has one (`set_orchestration_context_path`, issue #1395).
            context_path: None,
            instance_names: Vec::new(),
            context_recorded_by_daemon: false,
        });

        let index = self.tabs.len() - 1;
        self.active_index = index;

        Ok((index, role_pane_ids_flat))
    }

    /// Issue #868: grow an already-open orchestration tab in place with a
    /// newly-spawned role, instead of `surface_one_orchestration` falling
    /// through to [`Self::open_orchestration_tab_with_existing_role_panes`]
    /// and building a duplicate tab for the same orchestration.
    ///
    /// Two outcomes, distinguished in the returned `bool` (`true` = a
    /// genuinely NEW slot was appended, `false` = an existing same-named
    /// slot was replaced): the common case is a role appended to the end of
    /// `.dot-agent-deck.toml`'s role list after the tab was opened, but a
    /// tab can also already carry a DEAD SLOT for this role name (its pane
    /// closed while the TUI was detached and reattached with no daemon
    /// registration to back it) — that slot is replaced in place, not
    /// duplicated. The caller MUST use this bool rather than `.is_ok()` to
    /// decide whether to push the role name onto the persisted session
    /// snapshot — pushing unconditionally on the replace path lists the role
    /// twice and permanently fails `resolve_orchestration_for_restore`'s
    /// exact-sequence drift guard, which is the exact failure this
    /// function's replace path exists to prevent.
    ///
    /// **Issue #1096 — a new role is PLACED, not appended.** `config_roles`
    /// is the role list of the CURRENT `.dot-agent-deck.toml`, in config
    /// order — the same list the daemon stamps `TabMembership.role_index`
    /// from — not the tab's own copy, which is frozen at whatever the config
    /// said when the tab opened. A role the operator inserted in the MIDDLE
    /// of that list (`[orchestrator, coder]` becoming `[orchestrator,
    /// reviewer, coder]`) used to be appended regardless, leaving the tab
    /// ordered `[orchestrator, coder, reviewer]`; the persisted snapshot
    /// then no longer matched the config and
    /// `resolve_orchestration_for_restore`'s exact-sequence drift guard
    /// rejected the next restore, dropping the whole orchestration tab to a
    /// plain pane. [`Self::role_placement_index`] decides the slot instead,
    /// and `role_pane_ids` / `role_statuses` / `config.roles` shift
    /// together so they stay parallel. `start_role_index` shifts with them,
    /// so `role_pane_ids[start_role_index]` still names the same pane — the
    /// key `ui.pane_metadata`'s orchestration snapshot is stored under.
    ///
    /// What this does NOT reconcile, deliberately: roles REMOVED, REORDERED
    /// or RENAMED in the config since the tab opened. Those are not
    /// expressible as a `pane spawn` of one role — they would mean deleting
    /// or moving slots whose panes are live — and the tab keeps its existing
    /// roles in their existing order. Where such a drift leaves the tab
    /// unable to express the current config at all, placement degrades to
    /// the old append (see [`Self::role_placement_index`]) and restore falls
    /// back to a plain pane exactly as it does today.
    pub fn add_role_to_existing_orchestration(
        &mut self,
        tab_index: usize,
        role_config: OrchestrationRoleConfig,
        pane_id: String,
        config_roles: &[OrchestrationRoleConfig],
    ) -> Result<(usize, bool), TabError> {
        let Some(Tab::Orchestration {
            role_pane_ids,
            role_statuses,
            start_role_index,
            config,
            ..
        }) = self.tabs.get_mut(tab_index)
        else {
            return Err(TabError::IndexOutOfBounds(tab_index));
        };

        // A tab can already carry a DEAD SLOT for this role name — a role
        // whose pane closed while the TUI was detached and reattached with
        // no daemon registration to back it. Replace that slot instead of
        // appending a second entry for the same role, which would otherwise
        // desync `role_index` from the role's real position in
        // `.dot-agent-deck.toml`, list the role twice in the persisted
        // session snapshot, and permanently fail
        // `resolve_orchestration_for_restore`'s exact-sequence drift guard.
        if let Some(existing_index) = config.roles.iter().position(|r| r.name == role_config.name) {
            role_pane_ids[existing_index] = pane_id;
            role_statuses[existing_index] = OrchestrationRoleStatus::Working;
            // Keep the FRESH role_config the caller just resolved rather
            // than the tab's stale one — otherwise a role whose
            // `command`/`agent` was edited in `.dot-agent-deck.toml` after
            // the tab was opened comes back through `pane spawn` with the
            // tab still holding the pre-edit config, while the daemon
            // spawned the child from the current one.
            config.roles[existing_index] = role_config;
            return Ok((existing_index, false));
        }

        // The HIGHEST index this growth produces is the old length,
        // wherever inside the vectors the new slot actually lands — so the
        // cap check is unchanged by issue #1096's placement. This in-process
        // path enforced it nowhere — `validate_tab_membership` /
        // `validate_orchestration_surface` only apply at the wire boundary,
        // never to a role added directly here. Mirror their exact bound
        // rather than silently clamping.
        let highest_index_after_growth = config.roles.len();
        if highest_index_after_growth > crate::agent_pty::ORCHESTRATION_ROLE_INDEX_MAX {
            return Err(TabError::RoleIndexCapExceeded {
                max: crate::agent_pty::ORCHESTRATION_ROLE_INDEX_MAX,
            });
        }
        let role_index = Self::role_placement_index(&config.roles, config_roles, &role_config.name);
        config.roles.insert(role_index, role_config);
        role_pane_ids.insert(role_index, pane_id);
        // A freshly-spawned role is a live agent, not a dead slot — unlike
        // `open_orchestration_tab_with_existing_role_panes`'s dead-slot
        // handling, there's no `None` case here since M3's spawn only ever
        // calls this on a real, just-spawned agent.
        role_statuses.insert(role_index, OrchestrationRoleStatus::Working);
        // `start_role_index` indexes `role_pane_ids`, so a slot inserted at
        // or before it moves the start role one place along. Without this
        // the tab's orchestrator pane — and the `ui.pane_metadata` key the
        // session snapshot hangs off — would silently become whichever role
        // the insert pushed into that index.
        if role_index <= *start_role_index {
            *start_role_index += 1;
        }
        Ok((role_index, true))
    }

    /// Issue #929 (review R4): record that the slot named `name` in
    /// orchestration tab `tab_index` holds an on-demand instance, because the
    /// caller added it as one ([`crate::ui::on_demand_instance_role`]).
    pub fn mark_instance_slot(&mut self, tab_index: usize, name: &str) {
        if let Some(Tab::Orchestration { instance_names, .. }) = self.tabs.get_mut(tab_index)
            && !instance_names.iter().any(|instance| instance == name)
        {
            instance_names.push(name.to_string());
        }
    }

    /// PRD #1223: the synthetic DEAD-SLOT pane id currently standing in for the
    /// role named `role_name` in orchestration tab `tab_index`, if that role's
    /// slot is a dead slot. `None` for a live slot, an unknown role, or a tab
    /// that is not an orchestration.
    ///
    /// Asked before [`Self::add_role_to_existing_orchestration`] fills the slot,
    /// because that call overwrites the id and the dead slot's placeholder card
    /// is keyed by it: without the id the caller cannot retire the card, and the
    /// role then renders twice — once live, once as a `No agent` ghost.
    pub fn dead_slot_pane_for_role(&self, tab_index: usize, role_name: &str) -> Option<String> {
        let Some(Tab::Orchestration {
            role_pane_ids,
            config,
            ..
        }) = self.tabs.get(tab_index)
        else {
            return None;
        };
        let index = config.roles.iter().position(|r| r.name == role_name)?;
        role_pane_ids
            .get(index)
            .filter(|id| crate::ui::is_dead_slot_pane_id(id))
            .cloned()
    }

    /// Issue #1096: which slot a role that is NEW to this tab belongs in,
    /// given the tab's own (possibly stale) role list and the CURRENT
    /// `.dot-agent-deck.toml` order.
    ///
    /// The rule is "insert before the first role the current config places
    /// AFTER this one, otherwise append". Stated that way it needs nothing
    /// from the tab's list beyond the names in it, which is what makes it
    /// safe under the drifts this function cannot repair: a tab role the
    /// config no longer mentions (removed or renamed) is simply not evidence
    /// about where the new role goes, so it is skipped rather than treated
    /// as a boundary. Two consequences worth stating rather than leaving to
    /// be rediscovered:
    ///
    /// * A role absent from `config_roles` entirely — a config that changed
    ///   again between the daemon resolving the spawn and this call, or an
    ///   empty list — appends, which is exactly the pre-#1096 behaviour.
    /// * Existing slots are never MOVED. If the config reordered two roles
    ///   that both already have live panes, the tab keeps them as they are
    ///   and the restore drift guard still rejects the snapshot — placing
    ///   the new role correctly cannot rescue a tab that was already
    ///   unorderable, and moving live panes under the operator to chase a
    ///   config edit is a bigger promise than `pane spawn` makes.
    fn role_placement_index(
        tab_roles: &[OrchestrationRoleConfig],
        config_roles: &[OrchestrationRoleConfig],
        new_role_name: &str,
    ) -> usize {
        let Some(new_config_index) = config_roles.iter().position(|r| r.name == new_role_name)
        else {
            return tab_roles.len();
        };
        tab_roles
            .iter()
            .position(|tab_role| {
                config_roles
                    .iter()
                    .position(|r| r.name == tab_role.name)
                    .is_some_and(|i| i > new_config_index)
            })
            .unwrap_or(tab_roles.len())
    }

    /// Issue #868: find an already-open orchestration tab by its `(cwd,
    /// name)` identity, refined to require the PRD #140 per-tab `Instance`
    /// token to match whenever BOTH the caller and the candidate tab carry
    /// one. Lets a mid-session spawn (whose broadcast carries only the
    /// brand-new role's never-before-seen pane id, so `tab_index_for_pane`
    /// can't find it) join the tab that's already open instead of building a
    /// duplicate — without cross-wiring two parallel same-name, same-cwd
    /// orchestration INSTANCES, which the bare tuple alone cannot tell apart.
    ///
    /// Matching rule, by `(orchestration_id, tab's stored orchestration_id)`:
    /// - `(Some(a), Some(b))` — match iff `a == b`. Never degrade a tokened
    ///   surface's match into a bare-tuple match; that reopens exactly the
    ///   cross-wiring hole this fix closes.
    /// - `(None, None)` — both sides are token-less (an older daemon's
    ///   surface, or a tab opened before this fix existed): fall back to the
    ///   legacy `(cwd, name)` match, exactly as before this fix.
    /// - Otherwise (exactly one side carries a token) — no match. A
    ///   token-less caller must never be treated as matching a tokened tab
    ///   (it cannot prove it's the same instance), and a tokened caller
    ///   matching a token-less tab would silently assume an identity that
    ///   tab never claimed.
    ///
    /// `name` must be compared against the tab's CANONICAL identity, not its
    /// stored `name` field — that field is a cosmetic display title (PRD
    /// #107: routed to the tab TITLE only, decoupled from the canonical
    /// orchestration identity, which is ALWAYS derived from
    /// `resolve_orchestration_name(&config.name, cwd)`) and can differ from
    /// it — exactly the case here, where the live-opened tab's title is the
    /// New Agent form's typed name while `OrchestrationSurface.name` (this
    /// `name` param) is the canonical resolved identity. Recompute the same
    /// canonical name from the tab's own stored `config` so both sides
    /// compare like with like.
    pub fn orchestration_tab_index_for(
        &self,
        cwd: &str,
        name: &str,
        orchestration_id: Option<&str>,
    ) -> Option<usize> {
        self.tabs
            .iter()
            .position(|t| tab_is_orchestration(t, cwd, name, orchestration_id))
    }

    /// Whether the tab at `index` is the orchestration `(cwd, name,
    /// orchestration_id)` names, by exactly the matching rule of
    /// [`Self::orchestration_tab_index_for`]. For a caller that already knows
    /// WHICH tab (by a pane it owns) and must confirm it is the same instance
    /// rather than find the first one that is.
    pub fn orchestration_tab_is(
        &self,
        index: usize,
        cwd: &str,
        name: &str,
        orchestration_id: Option<&str>,
    ) -> bool {
        self.tabs
            .get(index)
            .is_some_and(|t| tab_is_orchestration(t, cwd, name, orchestration_id))
    }

    /// PRD #92 F4: close an orchestration tab and return a
    /// [`CloseTabOutcome`] capturing per-pane close results. Pre-F4
    /// this returned `Vec<String>` of "managed pane IDs" with every
    /// `close_pane` error silently swallowed via `let _ =`; the
    /// resulting partial failure left agents alive in the daemon
    /// registry while their cards vanished from the dashboard.
    ///
    /// Callers inspect `outcome.closed` to know which dashboard cards
    /// may be removed and `outcome.failed` to know which cards must be
    /// preserved (with the rendered error surfaced via
    /// `ui.status_message`).
    ///
    /// **PRD #241 — the tab is removed LAST, and only if every pane
    /// closed.** Until this PRD the tab was removed from `self.tabs`
    /// *before* the per-pane closes ran, so a genuine `stop-agent`
    /// failure produced an incoherent result: the tab was gone while
    /// the failed pane's card was deliberately retained "so the user
    /// can retry" — with nothing left to press `Ctrl+W` on. Now:
    ///
    /// * every pane closes first (concurrently — see
    ///   [`close_panes_concurrently`](crate::pane::close_panes_concurrently));
    /// * `outcome.is_clean()` removes the tab, exactly as before;
    /// * any failure keeps the tab, and the panes that DID close are
    ///   forgotten from it via [`Self::forget_closed_panes`].
    ///
    /// Closing is deliberately **not transactional**: panes that
    /// already closed stay closed. The retained tab therefore holds
    /// only what could not be stopped, which is both the honest state
    /// and the one where a retry re-attempts exactly the failures.
    pub fn close_tab(&mut self, index: usize) -> Result<CloseTabOutcome, TabError> {
        self.close_tab_with(index, false)
    }

    /// Issue #1958: [`Self::close_tab`], keeping the dispatched worktree the
    /// tab's roles share when `keep_worktree` is set — every role pane's stop
    /// carries the keep, because the daemon keeps the tree at the first stop
    /// that carries it, whichever one it handles first.
    pub fn close_tab_with(
        &mut self,
        index: usize,
        keep_worktree: bool,
    ) -> Result<CloseTabOutcome, TabError> {
        if index == 0 {
            return Err(TabError::CannotCloseDashboard);
        }
        if index >= self.tabs.len() {
            return Err(TabError::IndexOutOfBounds(index));
        }

        // Enumerate the tab's panes WITHOUT mutating it — the tab has to
        // survive intact in case a close fails.
        let pane_ids: Vec<String> = match &self.tabs[index] {
            Tab::Orchestration { role_pane_ids, .. } => role_pane_ids
                .iter()
                // M2.12: skip the empty-string dead-slot sentinel
                // inserted by `open_orchestration_tab_with_existing_role_panes`
                // for roles that didn't survive reconnect — there's
                // no pane to close, and leaking "" through a pane-id
                // API confuses downstream callers.
                // Symptom 2 fix (`.dot-agent-deck/agent-card-lifecycle-bugs.md`):
                // also skip synthetic dead-slot pane ids
                // (`__dead-slot__-...`) — those carry a placeholder
                // session on the dashboard but have no backing PTY,
                // so `close_pane` would fail with NotFound.
                .filter(|id| !id.is_empty() && !crate::ui::is_dead_slot_pane_id(id))
                .cloned()
                .collect(),
            Tab::Dashboard { .. } => Vec::new(),
        };

        let outcome =
            close_panes_concurrently_with(self.pane_controller.as_ref(), &pane_ids, keep_worktree);

        if !outcome.is_clean() {
            // At least one agent is still alive on the daemon. Keep the tab so
            // the user has something to retry against, minus whatever really
            // did close.
            self.forget_closed_panes(index, &outcome.closed);
            return Ok(outcome);
        }

        self.tabs.remove(index);

        // Adjust active_index after removal.
        if self.active_index >= self.tabs.len() {
            self.active_index = self.tabs.len() - 1;
        } else if self.active_index > index {
            self.active_index -= 1;
        } else if self.active_index == index {
            // Closed the active tab — fall back to dashboard.
            self.active_index = 0;
        }

        Ok(outcome)
    }

    /// PRD #241: strike the panes that successfully closed off a tab that is
    /// being KEPT because a sibling pane's close failed.
    ///
    /// Successfully-closed panes are already out of the controller's registry,
    /// so leaving their ids on the tab would make the next `Ctrl+W` re-close
    /// them, collect "Pane N not found" errors, and keep the tab forever — the
    /// same permanently-unclosable state issue #218 reported for a single card.
    /// A closed orchestration role slot becomes the pre-existing empty-string dead
    /// slot, which every pane-id consumer (`close_tab`, `all_managed_pane_ids`,
    /// `tab_index_for_pane`, the resize pass) already skips. Focus pointing at
    /// a pane that no longer exists is reset to the tab's default.
    fn forget_closed_panes(&mut self, index: usize, closed: &[String]) {
        if closed.is_empty() {
            return;
        }
        let gone: HashSet<&str> = closed.iter().map(String::as_str).collect();
        match &mut self.tabs[index] {
            Tab::Orchestration {
                role_pane_ids,
                role_statuses,
                focused_role_pane_id,
                config,
                start_role_index,
                instance_names,
                ..
            } => {
                // Issue #929 (review R6): a closed on-demand instance does not
                // come back in its slot — the next delegate starts a new one
                // under a new number — so its slot leaves the tab, rather
                // than stay as a dead slot that counts toward the role-index
                // cap for as long as the tab is open.
                let mut slot = 0;
                while slot < role_pane_ids.len() {
                    let is_closed_instance = gone.contains(role_pane_ids[slot].as_str())
                        && config
                            .roles
                            .get(slot)
                            .is_some_and(|role| instance_names.contains(&role.name));
                    if !is_closed_instance || slot == *start_role_index {
                        slot += 1;
                        continue;
                    }
                    let name = config.roles.remove(slot).name;
                    instance_names.retain(|instance| *instance != name);
                    role_pane_ids.remove(slot);
                    if slot < role_statuses.len() {
                        role_statuses.remove(slot);
                    }
                    if slot < *start_role_index {
                        *start_role_index -= 1;
                    }
                }
                for (slot, id) in role_pane_ids.iter_mut().enumerate() {
                    if gone.contains(id.as_str()) {
                        id.clear();
                        // Matches the convention `open_orchestration_tab_with_existing_role_panes`
                        // already uses for an absent role pane.
                        if let Some(status) = role_statuses.get_mut(slot) {
                            *status = OrchestrationRoleStatus::Failed;
                        }
                    }
                }
                if focused_role_pane_id
                    .as_deref()
                    .is_some_and(|id| gone.contains(id))
                {
                    *focused_role_pane_id = None;
                }
            }
            Tab::Dashboard { .. } => {}
        }
    }

    /// PRD #1223: drop `pane_id` from whichever orchestration tab holds it,
    /// for a pane whose agent ANOTHER client stopped — the daemon announced it
    /// gone, so there is nothing to stop and `close_tab`'s `close_pane` round
    /// trip must not run.
    ///
    /// The pane is struck exactly as [`Self::close_tab`] strikes a pane that did
    /// close while a sibling did not ([`Self::forget_closed_panes`]). When that
    /// leaves the tab with no live pane at all — every role slot empty or a
    /// synthetic dead slot — the tab is removed, with `close_tab`'s own active-index rule: a user on the
    /// removed tab lands on the Dashboard, and a user anywhere else stays where
    /// they are. A tab that still has live panes is kept, as `close_tab` keeps
    /// one holding panes that would not stop.
    ///
    /// `None` when no orchestration tab holds the pane (a Dashboard pane,
    /// or one already closed) — the idempotent case.
    pub fn forget_externally_closed_pane(&mut self, pane_id: &str) -> Option<ExternalPaneClose> {
        if pane_id.is_empty() || crate::ui::is_dead_slot_pane_id(pane_id) {
            return None;
        }
        let index = self.tabs.iter().position(|tab| match tab {
            Tab::Orchestration { role_pane_ids, .. } => {
                role_pane_ids.iter().any(|id| id == pane_id)
            }
            Tab::Dashboard { .. } => false,
        })?;
        self.forget_closed_panes(index, &[pane_id.to_string()]);
        Some(self.remove_tab_if_no_live_pane(index))
    }

    /// Remove the orchestration tab at `index` when it holds no live pane at
    /// all — every role slot empty or a synthetic dead slot — with
    /// `close_tab`'s active-index rule, as
    /// [`Self::forget_externally_closed_pane`] does once it has struck a pane.
    /// A tab with a live pane, and a Dashboard tab, are kept. Issue #929
    /// (review on PR #2778, "Reconnect can leave an empty team tab"): also
    /// what the resync runs on a tab it built only from dead slots once none
    /// of the instances it was built for attached.
    pub fn remove_tab_if_no_live_pane(&mut self, index: usize) -> ExternalPaneClose {
        let (has_live_pane, dead_slot_pane_ids) = match self.tabs.get(index) {
            Some(Tab::Orchestration { role_pane_ids, .. }) => (
                role_pane_ids
                    .iter()
                    .any(|id| !id.is_empty() && !crate::ui::is_dead_slot_pane_id(id)),
                role_pane_ids
                    .iter()
                    .filter(|id| crate::ui::is_dead_slot_pane_id(id))
                    .cloned()
                    .collect(),
            ),
            Some(Tab::Dashboard { .. }) | None => (true, Vec::new()),
        };
        if has_live_pane {
            return ExternalPaneClose {
                tab_removed: false,
                was_active: index == self.active_index,
                dead_slot_pane_ids: Vec::new(),
            };
        }
        let was_active = index == self.active_index;
        self.tabs.remove(index);
        // The same adjustment `close_tab` makes after its removal.
        if self.active_index >= self.tabs.len() {
            self.active_index = self.tabs.len() - 1;
        } else if self.active_index > index {
            self.active_index -= 1;
        } else if self.active_index == index {
            self.active_index = 0;
        }
        ExternalPaneClose {
            tab_removed: true,
            was_active,
            dead_slot_pane_ids,
        }
    }

    /// Collect every live pane ID owned by an orchestration tab — the panes
    /// the dashboard excludes because they render on their own tab.
    pub fn all_managed_pane_ids(&self) -> Vec<String> {
        let mut ids = Vec::new();
        for tab in &self.tabs {
            match tab {
                Tab::Orchestration { role_pane_ids, .. } => {
                    // M2.12: skip the empty-string dead-slot sentinel.
                    // Symptom 2 fix: also skip synthetic dead-slot pane
                    // ids (`__dead-slot__-...`) — those are placeholder
                    // sessions only, not real panes the embedded
                    // controller owns.
                    ids.extend(
                        role_pane_ids
                            .iter()
                            .filter(|id| !id.is_empty() && !crate::ui::is_dead_slot_pane_id(id))
                            .cloned(),
                    );
                }
                Tab::Dashboard { .. } => {}
            }
        }
        ids
    }

    /// Find which tab index owns a given pane ID.
    pub fn tab_index_for_pane(&self, pane_id: &str) -> Option<usize> {
        for (i, tab) in self.tabs.iter().enumerate() {
            match tab {
                // M2.12: an empty pane_id would falsely match the
                // dead-slot sentinel — skip the empty-string case
                // explicitly so a caller asking about pane_id="" doesn't
                // get a spurious orchestration tab match.
                // Follow-up to 0d5e651 (reviewer finding #6): also skip
                // synthetic dead-slot pane ids for consistency with
                // `close_tab` and `all_managed_pane_ids`. No production
                // caller hits the synthetic-id branch today, but the
                // inconsistency is a footgun for any future code that
                // assumes "if `tab_index_for_pane` returns Some, the
                // pane is real."
                Tab::Orchestration { role_pane_ids, .. }
                    if !pane_id.is_empty()
                        && !crate::ui::is_dead_slot_pane_id(pane_id)
                        && role_pane_ids.contains(&pane_id.to_string()) =>
                {
                    return Some(i);
                }
                _ => {}
            }
        }
        None
    }

    /// PRD #1666 part 2 (G-fix7c): the role `pane_id` holds in an
    /// orchestration tab, and that tab's name, as `(role, orchestration)`.
    /// `None` for a pane no orchestration tab holds.
    pub fn role_of_pane(&self, pane_id: &str) -> Option<(String, String)> {
        let index = self.tab_index_for_pane(pane_id)?;
        let Tab::Orchestration {
            name,
            role_pane_ids,
            config,
            ..
        } = &self.tabs[index]
        else {
            return None;
        };
        let slot = role_pane_ids.iter().position(|id| id == pane_id)?;
        let role = config.roles.get(slot)?.name.clone();
        Some((role, name.clone()))
    }
}

/// The identity rule behind [`TabManager::orchestration_tab_index_for`] and
/// [`TabManager::orchestration_tab_is`]; that method's doc has the reasoning.
fn tab_is_orchestration(tab: &Tab, cwd: &str, name: &str, orchestration_id: Option<&str>) -> bool {
    match tab {
        Tab::Orchestration {
            cwd: c,
            config,
            orchestration_id: tab_id,
            ..
        } => {
            if c != cwd || resolve_orchestration_name(&config.name, Path::new(c)) != name {
                return false;
            }
            match (orchestration_id, tab_id.as_deref()) {
                (Some(a), Some(b)) => a == b,
                (None, None) => true,
                _ => false,
            }
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::{PaneController, PaneDirection, PaneError, PaneInfo, RenameOutcome};
    use crate::project_config::{OrchestrationConfig, OrchestrationRoleConfig};
    use spec::spec;
    use std::sync::Mutex;

    /// Mock `PaneController` for PRD #83 tab-selection tests. It mints
    /// sequential pane ids on create, remembers the single focused pane
    /// (so `focused_pane_id` round-trips the last `focus_pane`), and
    /// records every `focus_pane` id so tests can assert which pane the
    /// switch/restore path actually focused.
    struct MockPaneController {
        next: Mutex<u32>,
        focused: Mutex<Option<String>>,
        focus_calls: Mutex<Vec<String>>,
        /// The `TabMembership` each `create_pane_with_options` call carried,
        /// in call order — what the daemon would register the pane as.
        memberships: Mutex<Vec<Option<crate::agent_pty::TabMembership>>>,
        /// The Pi native seed each `create_pane_with_options` call carried.
        seeds: Mutex<Vec<Option<String>>>,
        /// When set, the `create_pane_with_options` call with this index (in
        /// call order, from 0) and every later one fails.
        fail_from: Mutex<Option<usize>>,
        /// Whether a call [`Self::fail_from`] fails reports that its start
        /// may have run ([`PaneError::MayHaveStarted`]).
        fail_may_have_started: Mutex<bool>,
        /// The panes that do not close.
        stuck: Mutex<Vec<String>>,
    }

    impl MockPaneController {
        fn new() -> Self {
            Self {
                next: Mutex::new(0),
                focused: Mutex::new(None),
                focus_calls: Mutex::new(Vec::new()),
                memberships: Mutex::new(Vec::new()),
                seeds: Mutex::new(Vec::new()),
                fail_from: Mutex::new(None),
                fail_may_have_started: Mutex::new(false),
                stuck: Mutex::new(Vec::new()),
            }
        }

        fn focus_calls(&self) -> Vec<String> {
            self.focus_calls.lock().unwrap().clone()
        }

        fn last_focus(&self) -> Option<String> {
            self.focus_calls.lock().unwrap().last().cloned()
        }
    }

    impl PaneController for MockPaneController {
        fn create_pane(
            &self,
            _command: Option<&str>,
            _cwd: Option<&str>,
        ) -> Result<String, PaneError> {
            let mut n = self.next.lock().unwrap();
            let id = format!("pane-{n}");
            *n += 1;
            Ok(id)
        }
        fn create_pane_with_options(
            &self,
            command: Option<&str>,
            cwd: Option<&str>,
            opts: AgentSpawnOptions<'_>,
        ) -> Result<(String, String), PaneError> {
            let call = {
                let mut memberships = self.memberships.lock().unwrap();
                memberships.push(opts.tab_membership.clone());
                memberships.len() - 1
            };
            if self
                .fail_from
                .lock()
                .unwrap()
                .is_some_and(|from| call >= from)
            {
                let message = format!("mock: create {call} refused");
                return Err(if *self.fail_may_have_started.lock().unwrap() {
                    PaneError::MayHaveStarted(message)
                } else {
                    PaneError::CommandFailed(message)
                });
            }
            self.seeds.lock().unwrap().push(opts.seed.clone());
            let resolved = crate::agent_pty::resolve_display_name(opts.display_name, command);
            Ok((self.create_pane(command, cwd)?, resolved))
        }
        fn focus_pane(&self, pane_id: &str) -> Result<(), PaneError> {
            *self.focused.lock().unwrap() = Some(pane_id.to_string());
            self.focus_calls.lock().unwrap().push(pane_id.to_string());
            Ok(())
        }
        fn focused_pane_id(&self) -> Option<String> {
            self.focused.lock().unwrap().clone()
        }
        fn close_pane(&self, pane_id: &str) -> Result<(), PaneError> {
            if self.stuck.lock().unwrap().iter().any(|id| id == pane_id) {
                return Err(PaneError::CommandFailed("no answer".into()));
            }
            Ok(())
        }
        fn list_panes(&self) -> Result<Vec<PaneInfo>, PaneError> {
            Ok(Vec::new())
        }
        fn resize_pane(
            &self,
            _pane_id: &str,
            _direction: PaneDirection,
            _amount: u16,
        ) -> Result<(), PaneError> {
            Ok(())
        }
        fn rename_pane(&self, _pane_id: &str, name: &str) -> Result<RenameOutcome, PaneError> {
            Ok(RenameOutcome::applied(name))
        }
        fn write_to_pane(&self, _pane_id: &str, _text: &str) -> Result<(), PaneError> {
            Ok(())
        }
        fn name(&self) -> &str {
            "mock"
        }
        fn is_available(&self) -> bool {
            true
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    fn orch_config(name: &str) -> OrchestrationConfig {
        OrchestrationConfig {
            default: false,
            on_demand: false,
            branches: Default::default(),
            name: name.to_string(),
            roles: vec![
                OrchestrationRoleConfig {
                    agent: None,
                    name: "orchestrator".to_string(),
                    command: "echo orch".to_string(),
                    start: true,
                    description: None,
                    prompt_template: None,
                    clear: false,
                    size: None,
                },
                OrchestrationRoleConfig {
                    agent: None,
                    name: "coder".to_string(),
                    command: "echo coder".to_string(),
                    start: false,
                    description: None,
                    prompt_template: None,
                    clear: false,
                    size: None,
                },
            ],
        }
    }

    /// Issue #523: the `Ctrl+n` tab seats ONE orchestrator, by the same rule
    /// the daemon's dispatched spawn uses, and uses that one answer for the
    /// membership it sends the daemon (who may `delegate`), for default focus
    /// and for the tab's `start_role_index` (where the orchestrator prompt
    /// goes). The config puts the worker first, so a role-0 fallback is
    /// visibly wrong.
    #[test]
    fn orchestration_tab_seats_the_one_orchestrator_the_rule_names() {
        let role = |name: &str, start: bool| OrchestrationRoleConfig {
            agent: None,
            name: name.to_string(),
            command: format!("echo {name}"),
            start,
            description: None,
            prompt_template: None,
            clear: false,
            size: None,
        };
        let cases = [
            // The goal's config: named `orchestrator`, no `start` anywhere.
            (
                "named, unflagged",
                vec![role("coder", false), role("orchestrator", false)],
                1,
            ),
            // `start = true` is the declaration and outranks the name.
            (
                "flagged beside a named role",
                vec![
                    role("coder", false),
                    role("orchestrator", false),
                    role("lead", true),
                ],
                2,
            ),
            // Two flags (validation's error): the first, and only the first.
            (
                "two flags",
                vec![role("coder", false), role("a", true), role("b", true)],
                1,
            ),
        ];
        for (case, roles, want) in cases {
            let pc = Arc::new(MockPaneController::new());
            let mut tm = TabManager::new(pc.clone());
            let config = OrchestrationConfig {
                default: false,
                on_demand: false,
                branches: Default::default(),
                name: "seat".to_string(),
                roles,
            };
            let (idx, role_ids) = tm
                .open_orchestration_tab(&config, "/work", Some("go".into()), None, (24, 80))
                .expect("open orchestration tab");

            let flagged: Vec<usize> = pc
                .memberships
                .lock()
                .unwrap()
                .iter()
                .filter_map(|m| match m {
                    Some(TabMembership::Orchestration {
                        role_index,
                        is_start_role: true,
                        ..
                    }) => Some(*role_index),
                    _ => None,
                })
                .collect();
            assert_eq!(
                flagged,
                vec![want],
                "[{case}] exactly one membership names the orchestrator"
            );
            match &tm.tabs[idx] {
                Tab::Orchestration {
                    start_role_index, ..
                } => assert_eq!(*start_role_index, want, "[{case}] start_role_index"),
                _ => panic!("[{case}] expected an orchestration tab"),
            }
            assert!(tm.switch_to(idx));
            assert_eq!(
                tm.restore_focus_on_switch_in().as_deref(),
                Some(role_ids[want].as_str()),
                "[{case}] default focus lands on the orchestrator"
            );
        }
    }

    /// Issue #523 review: an explicit seat (the snapshot restore's saved
    /// cursor) is the tab's one orchestrator for the membership sent to the
    /// daemon as well as for `start_role_index`; an out-of-range seat falls
    /// back to the config's rule.
    #[test]
    fn an_explicit_seat_is_the_one_orchestrator() {
        let role = |name: &str| OrchestrationRoleConfig {
            agent: None,
            name: name.to_string(),
            command: format!("echo {name}"),
            start: false,
            description: None,
            prompt_template: None,
            clear: false,
            size: None,
        };
        let config = OrchestrationConfig {
            default: false,
            on_demand: false,
            branches: Default::default(),
            name: "seat".to_string(),
            roles: vec![role("coder"), role("orchestrator")],
        };
        for (seat, want) in [(Some(0), 0), (Some(99), 1), (None, 1)] {
            let pc = Arc::new(MockPaneController::new());
            let mut tm = TabManager::new(pc.clone());
            let (idx, _) = tm
                .open_orchestration_tab_seated(&config, "/work", None, None, (24, 80), seat)
                .expect("open orchestration tab");
            let flagged: Vec<usize> = pc
                .memberships
                .lock()
                .unwrap()
                .iter()
                .filter_map(|m| match m {
                    Some(TabMembership::Orchestration {
                        role_index,
                        is_start_role: true,
                        ..
                    }) => Some(*role_index),
                    _ => None,
                })
                .collect();
            assert_eq!(flagged, vec![want], "seat {seat:?}: membership");
            match &tm.tabs[idx] {
                Tab::Orchestration {
                    start_role_index, ..
                } => assert_eq!(*start_role_index, want, "seat {seat:?}: start_role_index"),
                _ => panic!("expected an orchestration tab"),
            }
        }
    }

    /// Issue #523 × PRD #201: the Pi native seed follows the seat too. A Pi
    /// orchestrator that is NAMED `orchestrator` but flags no `start` is seeded
    /// with the orchestrator prompt at spawn (and the tab drops its PTY-injection
    /// copy); before #523 the seed keyed on the bare flag, so no pane was seeded
    /// and the prompt fell back to injection into role 0.
    #[test]
    fn pi_seed_goes_to_the_seated_orchestrator() {
        let role = |name: &str, command: &str| OrchestrationRoleConfig {
            agent: None,
            name: name.to_string(),
            command: command.to_string(),
            start: false,
            description: None,
            prompt_template: None,
            clear: false,
            size: None,
        };
        let pc = Arc::new(MockPaneController::new());
        let mut tm = TabManager::new(pc.clone());
        let config = OrchestrationConfig {
            default: false,
            on_demand: false,
            branches: Default::default(),
            name: "seat".to_string(),
            roles: vec![role("coder", "echo coder"), role("orchestrator", "pi")],
        };
        let (idx, _) = tm
            .open_orchestration_tab(&config, "/work", Some("go".into()), None, (24, 80))
            .expect("open orchestration tab");
        assert_eq!(
            *pc.seeds.lock().unwrap(),
            vec![None, Some("go".to_string())],
            "only the seated Pi orchestrator is seeded"
        );
        match &tm.tabs[idx] {
            Tab::Orchestration {
                orchestrator_prompt,
                ..
            } => assert_eq!(
                *orchestrator_prompt, None,
                "a natively seeded prompt is not also injected"
            ),
            _ => panic!("expected an orchestration tab"),
        }
    }

    /// Scenario: an orchestration tab whose second role's pane cannot be
    /// created after the first role started reports that part of it had
    /// started; one whose first role fails reports that nothing had. Neither
    /// opens a tab.
    #[test]
    fn a_role_that_fails_after_another_started_reports_a_partial_start() {
        for (fail_from, partly) in [(0, false), (1, true)] {
            let pc = Arc::new(MockPaneController::new());
            *pc.fail_from.lock().unwrap() = Some(fail_from);
            let mut tm = TabManager::new(pc);
            let err = tm
                .open_orchestration_tab(&orch_config("team"), "/work", None, None, (24, 80))
                .unwrap_err();
            assert_eq!(
                err.started_any(),
                partly,
                "create {fail_from} refused: {err}"
            );
            assert_eq!(tm.tabs().len(), 1, "no orchestration tab opens");
        }
    }

    /// Scenario: one role of a team of a repository does not start (PRD #2662
    /// M9f). The error names it and why, and says that the roles before it were
    /// closed when there were any; no tab opens.
    #[test]
    fn a_role_of_a_repositorys_team_that_fails_is_named() {
        for (fail_from, closed) in [(0, false), (1, true)] {
            let pc = Arc::new(MockPaneController::new());
            *pc.fail_from.lock().unwrap() = Some(fail_from);
            let mut tm = TabManager::new(pc);
            let team = orch_config("team");
            let err = tm
                .open_repository_team(&team, &Default::default(), "/runs/1", None, (24, 80))
                .unwrap_err();
            let said = err.to_string();
            let role = &team.roles[fail_from].name;
            assert!(
                said.starts_with(&format!("role {role} did not start: ")),
                "{said}"
            );
            assert_eq!(
                said.ends_with(&format!(". Closed again: {}", team.roles[0].name)),
                closed,
                "{said}"
            );
            assert_eq!(err.started_any(), closed);
            assert_eq!(tm.tabs().len(), 1, "no orchestration tab opens");
        }
    }

    /// Scenario: the third role of a team does not start, and of the two
    /// before it one does not close. The error says which was closed and
    /// which may still run, and hands its pane over to be shown, for a team of
    /// a repository as for one of a directory.
    #[test]
    fn a_role_that_cannot_be_closed_again_is_named_and_handed_over() {
        let mut team = orch_config("team");
        let mut third = team.roles[1].clone();
        third.name = "third".into();
        team.roles.push(third);
        for from_repository in [true, false] {
            let pc = Arc::new(MockPaneController::new());
            *pc.fail_from.lock().unwrap() = Some(2);
            let before = MockPaneController::new();
            let first = before.create_pane(None, None).unwrap();
            pc.stuck.lock().unwrap().push(first.clone());
            let mut tm = TabManager::new(pc);
            let opened = if from_repository {
                tm.open_repository_team(&team, &Default::default(), "/runs/1", None, (24, 80))
            } else {
                tm.open_orchestration_tab(&team, "/work", None, None, (24, 80))
            };
            let err = opened.unwrap_err();
            let (stuck, closed) = (&team.roles[0].name, &team.roles[1].name);
            let said = err.to_string();
            assert!(
                said.contains(&format!(". Closed again: {closed}. ")),
                "{said}"
            );
            assert!(
                said.contains(&format!("may still run: {stuck} (")),
                "{said}"
            );
            assert!(said.contains("no answer"), "{said}");
            let left: Vec<_> = err.left().iter().map(|one| &one.pane_id).collect();
            assert_eq!(left, [&first]);
            assert!(err.started_any());
        }
    }

    /// Scenario: an orchestration tab whose first role's start may have run
    /// although its pane was not created (PRD #1790 audit 7) reports that
    /// part of it started, and opens no tab.
    #[test]
    fn a_first_role_that_may_have_started_reports_a_partial_start() {
        let pc = Arc::new(MockPaneController::new());
        *pc.fail_from.lock().unwrap() = Some(0);
        *pc.fail_may_have_started.lock().unwrap() = true;
        let mut tm = TabManager::new(pc);
        let err = tm
            .open_orchestration_tab(&orch_config("team"), "/work", None, None, (24, 80))
            .unwrap_err();
        assert!(err.started_any(), "{err}");
        assert!(
            err.to_string().contains("1 of its roles"),
            "the failing role counts: {err}"
        );
        assert_eq!(tm.tabs().len(), 1, "no orchestration tab opens");
    }

    /// A saved orchestration block for `orch_config("team")`'s two roles, as the
    /// tab-open path captures it: the old `[start]` list under version 1.
    fn captured_block(pane_id: &str) -> (String, crate::config::SavedPane) {
        (
            pane_id.to_string(),
            crate::config::SavedPane {
                dir: "/work".into(),
                name: "orchestrator".into(),
                command: "echo orch".into(),
                mode: None,
                orchestration: Some(crate::config::OrchestrationSnapshot {
                    version: 1,
                    roles: vec!["orchestrator".into(), "coder".into()],
                    start_role_index: 0,
                    orchestrator_prompt: String::new(),
                    config_name: "team".into(),
                    project_path: "/work".into(),
                    started_role_indices: vec![0],
                    display_title: None,
                }),
            },
        )
    }

    /// Scenario: Open a two-role orchestration tab, then take the saved-session
    /// snapshot three ways: with both role panes live, after the `coder` pane
    /// was closed (its slot emptied), and with the `coder` slot a dead-slot
    /// placeholder. The saved block lists, under the current version, exactly
    /// the roles whose panes were live: both, then only the orchestrator twice.
    #[spec("session/save/005")]
    #[test]
    fn save_005_snapshot_records_the_roles_whose_panes_are_live() {
        let pc = Arc::new(MockPaneController::new());
        let mut tm = TabManager::new(pc);
        let (idx, ids) = tm
            .open_orchestration_tab(&orch_config("team"), "/work", None, None, (24, 80))
            .expect("open the tab");
        let started = |tm: &TabManager, live: &[&str]| {
            let mut metadata: HashMap<_, _> = [captured_block(&ids[0])].into_iter().collect();
            let live: HashSet<String> = live.iter().map(|s| s.to_string()).collect();
            tm.record_started_roles(&mut metadata, &live);
            let block = metadata[&ids[0]].orchestration.clone().unwrap();
            (block.version, block.started_role_indices)
        };

        assert_eq!(
            started(&tm, &[&ids[0], &ids[1]]),
            (crate::config::ORCHESTRATION_SNAPSHOT_VERSION, vec![0, 1]),
            "both role panes are live"
        );
        // A pane the daemon no longer manages is not running, even if the tab
        // still names it.
        assert_eq!(
            started(&tm, &[&ids[0]]),
            (crate::config::ORCHESTRATION_SNAPSHOT_VERSION, vec![0]),
            "the coder pane is gone from the live set"
        );
        // The coder pane closed: its slot is emptied.
        tm.forget_closed_panes(idx, std::slice::from_ref(&ids[1]));
        assert_eq!(
            started(&tm, &[&ids[0], &ids[1]]),
            (crate::config::ORCHESTRATION_SNAPSHOT_VERSION, vec![0]),
            "an emptied slot is not a started role"
        );

        // A dead-slot placeholder is not a started role either.
        let identity = crate::state::OrchestrationIdentity {
            id: "orch-test-0".to_string(),
            name: "team".into(),
        };
        let dead = crate::ui::dead_slot_pane_id(&identity, 1);
        let mut tm = TabManager::new(Arc::new(MockPaneController::new()));
        tm.open_orchestration_tab_with_existing_role_panes(
            &orch_config("team"),
            "/work",
            vec![Some("lead-pane".into()), Some(dead.clone())],
            None,
            None,
        )
        .expect("open the tab");
        let mut metadata: HashMap<_, _> = [captured_block("lead-pane")].into_iter().collect();
        let live: HashSet<String> = ["lead-pane".to_string(), dead].into_iter().collect();
        tm.record_started_roles(&mut metadata, &live);
        let block = metadata["lead-pane"].orchestration.clone().unwrap();
        assert_eq!(block.started_role_indices, vec![0]);
    }

    /// Issue #929: a restore that starts only some roles spawns exactly those,
    /// always including the start role, and gives every other role a dead-slot
    /// card rather than a pane.
    #[test]
    fn restoring_open_starts_only_the_listed_roles_and_always_the_start_role() {
        let pc = Arc::new(MockPaneController::new());
        let mut tm = TabManager::new(pc.clone());
        // The list leaves the start role (index 0) out; it starts anyway.
        let (idx, ids) = tm
            .open_orchestration_tab_restoring(
                &orch_config("team"),
                "/work",
                None,
                None,
                (24, 80),
                None,
                &[false, false],
            )
            .expect("open the tab");
        assert_eq!(pc.memberships.lock().unwrap().len(), 1, "one pane spawned");
        assert!(!crate::ui::is_dead_slot_pane_id(&ids[0]));
        assert!(crate::ui::is_dead_slot_pane_id(&ids[1]), "{ids:?}");
        assert_eq!(tm.all_managed_pane_ids(), vec![ids[0].clone()]);
        match &tm.tabs()[idx] {
            Tab::Orchestration { role_statuses, .. } => assert_eq!(
                role_statuses[1],
                OrchestrationRoleStatus::Failed,
                "the empty role reads as a dead slot"
            ),
            _ => panic!("expected an orchestration tab"),
        }
    }

    /// PRD #1223: the dead-slot lookup names only a role whose slot is a dead
    /// slot, so the grow path retires exactly that placeholder card.
    #[test]
    fn dead_slot_pane_for_role_names_only_dead_slots() {
        let pc = Arc::new(MockPaneController::new());
        let mut tm = TabManager::new(pc);
        let identity = crate::state::OrchestrationIdentity {
            id: "orch-test-0".to_string(),
            name: "team".into(),
        };
        let dead = crate::ui::dead_slot_pane_id(&identity, 1);
        let (idx, _) = tm
            .open_orchestration_tab_with_existing_role_panes(
                &orch_config("team"),
                "/work",
                vec![Some("lead-pane".into()), Some(dead.clone())],
                None,
                None,
            )
            .expect("open the tab");
        assert_eq!(tm.dead_slot_pane_for_role(idx, "coder"), Some(dead));
        assert_eq!(tm.dead_slot_pane_for_role(idx, "orchestrator"), None);
        assert_eq!(tm.dead_slot_pane_for_role(idx, "nobody"), None);
        assert_eq!(
            tm.dead_slot_pane_for_role(0, "coder"),
            None,
            "the Dashboard"
        );
    }

    /// Issue #929 (review R6): a closed on-demand instance's slot leaves the
    /// tab with its name, keeping the role vectors aligned and the start role
    /// in place, so a long-lived tab that opens and closes instances one at a
    /// time never reaches the role-index cap. A declared role's closed slot
    /// stays, as before.
    #[test]
    fn a_closed_instance_slot_leaves_the_tab() {
        let pc = Arc::new(MockPaneController::new());
        let mut tm = TabManager::new(pc);
        let mut config = orch_config("team");
        config.on_demand = true;
        let (idx, _) = tm
            .open_orchestration_tab_with_existing_role_panes(
                &config,
                "/work",
                vec![Some("lead".into()), Some("coder".into())],
                None,
                None,
            )
            .expect("open the tab");
        let instance = |n: usize| OrchestrationRoleConfig {
            name: format!("coder-{n}"),
            ..config.roles[1].clone()
        };
        for n in 1..=crate::agent_pty::ORCHESTRATION_ROLE_INDEX_MAX + 10 {
            let (slot, grew) = tm
                .add_role_to_existing_orchestration(
                    idx,
                    instance(n),
                    format!("pane-{n}"),
                    &config.roles,
                )
                .unwrap_or_else(|e| panic!("instance {n} must fit: {e:?}"));
            assert!(grew);
            assert_eq!(slot, 2);
            tm.mark_instance_slot(idx, &format!("coder-{n}"));
            let kept = tm.forget_externally_closed_pane(&format!("pane-{n}"));
            assert!(kept.is_some_and(|close| !close.tab_removed));
        }
        let Some(Tab::Orchestration {
            role_pane_ids,
            role_statuses,
            config: tab_config,
            start_role_index,
            instance_names,
            ..
        }) = tm.tabs().get(idx)
        else {
            panic!("the orchestration tab");
        };
        assert_eq!(role_pane_ids, &["lead", "coder"]);
        assert_eq!(role_statuses.len(), 2);
        assert_eq!(tab_config.roles.len(), 2);
        assert_eq!(*start_role_index, 0);
        assert!(instance_names.is_empty());
        // A declared role's slot stays when its pane closes.
        tm.forget_externally_closed_pane("coder");
        let Some(Tab::Orchestration { role_pane_ids, .. }) = tm.tabs().get(idx) else {
            panic!("the orchestration tab");
        };
        assert_eq!(role_pane_ids, &["lead", ""]);
    }

    /// PRD #1223: a pane another client stopped is struck from its tab without
    /// a `close_pane` round trip; the tab survives while a live pane remains,
    /// and goes — handing back its dead-slot ids — once none does. A pane no
    /// tab holds is the idempotent `None`.
    #[test]
    fn forget_externally_closed_pane_removes_the_tab_with_its_last_live_pane() {
        let pc = Arc::new(MockPaneController::new());
        let mut tm = TabManager::new(pc);
        let identity = crate::state::OrchestrationIdentity {
            id: "orch-test-0".to_string(),
            name: "team".into(),
        };
        let dead = crate::ui::dead_slot_pane_id(&identity, 1);
        let config = orch_config_4("team");
        let (idx, _) = tm
            .open_orchestration_tab_with_existing_role_panes(
                &config,
                "/work",
                vec![
                    Some("lead".into()),
                    Some(dead.clone()),
                    Some("coder".into()),
                    Some("reviewer".into()),
                ],
                None,
                None,
            )
            .expect("open the tab");
        assert_eq!(
            tm.active_index(),
            idx,
            "precondition: the user is on the tab"
        );

        assert_eq!(tm.forget_externally_closed_pane("nobody"), None);
        assert_eq!(
            tm.forget_externally_closed_pane(&dead),
            None,
            "never a dead slot"
        );

        for pane in ["lead", "coder"] {
            let outcome = tm.forget_externally_closed_pane(pane).expect("held pane");
            assert!(!outcome.tab_removed, "{pane}: a live role remains");
            assert_eq!(tm.tab_count(), 2);
        }
        assert_eq!(
            tm.forget_externally_closed_pane("coder"),
            None,
            "a pane already struck is not found again"
        );

        let outcome = tm
            .forget_externally_closed_pane("reviewer")
            .expect("the last live role");
        assert_eq!(
            outcome,
            ExternalPaneClose {
                tab_removed: true,
                was_active: true,
                dead_slot_pane_ids: vec![dead],
            }
        );
        assert_eq!(tm.tab_count(), 1, "only the Dashboard is left");
        assert_eq!(tm.active_index(), 0, "the user lands on the Dashboard");
    }

    /// PRD #1223: removing a tab the user is NOT on keeps them where they are,
    /// with the index shifted past the removed tab exactly as `close_tab` does.
    #[test]
    fn forget_externally_closed_pane_keeps_a_user_on_another_tab_there() {
        let pc = Arc::new(MockPaneController::new());
        let mut tm = TabManager::new(pc);
        tm.open_orchestration_tab_with_existing_role_panes(
            &orch_config("first"),
            "/one",
            vec![Some("a-lead".into()), Some("a-coder".into())],
            None,
            None,
        )
        .expect("open the first tab");
        let (second, _) = tm
            .open_orchestration_tab_with_existing_role_panes(
                &orch_config("second"),
                "/two",
                vec![Some("b-lead".into()), Some("b-coder".into())],
                None,
                None,
            )
            .expect("open the second tab");
        assert_eq!(tm.active_index(), second);

        tm.forget_externally_closed_pane("a-lead");
        let outcome = tm
            .forget_externally_closed_pane("a-coder")
            .expect("the first tab's last role");
        assert!(outcome.tab_removed);
        assert!(!outcome.was_active);
        assert_eq!(tm.tab_count(), 2);
        assert_eq!(
            tm.active_index(),
            1,
            "still on the second tab, one place left"
        );
        assert!(matches!(
            tm.active_tab(),
            Tab::Orchestration { name, .. } if name.contains("second")
        ));
    }

    /// Scenario: Create an orchestration with a user-typed name ("My Custom
    /// Run") and confirm the tab shows it; then simulate detach/reattach via
    /// the hydration entry point and confirm the user-typed title is
    /// restored (PRD #107 follow-up — the daemon round-trips it on
    /// `TabMembership::Orchestration.display_title`). Finally, reattach with
    /// no persisted title and confirm the tab falls back to the canonical
    /// config name, matching daemon-spawned/older-client behaviour.
    #[test]
    fn orchestration_010_reattach_preserves_user_title() {
        let pc = Arc::new(MockPaneController::new());
        let mut tm = TabManager::new(pc.clone());

        // Create: the user-typed form name becomes the tab title.
        let (created_idx, _) = tm
            .open_orchestration_tab(
                &orch_config("orch"),
                "/work",
                None,
                Some("My Custom Run"),
                (24, 80),
            )
            .expect("create orchestration");
        assert_eq!(tm.tab_labels()[created_idx], "My Custom Run");

        // Reattach with the persisted title (the value the daemon
        // round-trips via `TabMembership::Orchestration.display_title`): the
        // tab keeps the user-typed name instead of the canonical config name.
        let (reattach_idx, _) = tm
            .open_orchestration_tab_with_existing_role_panes(
                &orch_config("orch"),
                "/work",
                vec![Some("p0".into()), Some("p1".into())],
                Some("My Custom Run"),
                None,
            )
            .expect("reattach with title");
        assert_eq!(tm.tab_labels()[reattach_idx], "My Custom Run");

        // Reattach without a persisted title falls back to the canonical
        // resolved name (the config name) — the pre-fix behaviour preserved
        // for daemon-spawned/older orchestrations.
        let (fallback_idx, _) = tm
            .open_orchestration_tab_with_existing_role_panes(
                &orch_config("orch"),
                "/work",
                vec![Some("p0".into()), Some("p1".into())],
                None,
                None,
            )
            .expect("reattach without title");
        assert_eq!(tm.tab_labels()[fallback_idx], "orch");
    }

    /// Scenario: Give the Dashboard and two Orchestration tabs each their own
    /// stable-id selection field, switch through every tab and back, and assert
    /// each tab still holds its own remembered id — proving the selection state
    /// is per-tab, not a single global value.
    #[spec("tabs/selection/001")]
    #[test]
    fn selection_001_per_tab_field_round_trip() {
        let pc = Arc::new(MockPaneController::new());
        let mut tm = TabManager::new(pc.clone());
        let (a_idx, a_roles) = tm
            .open_orchestration_tab(&orch_config("orch-a"), "/work", None, None, (24, 80))
            .expect("open orchestration tab a");
        let (b_idx, b_roles) = tm
            .open_orchestration_tab(&orch_config("orch-b"), "/work", None, None, (24, 80))
            .expect("open orchestration tab b");

        // Stamp a distinct remembered id onto each tab.
        if let Tab::Dashboard {
            selected_session_id,
            ..
        } = &mut tm.tabs[0]
        {
            *selected_session_id = Some("sess-dashboard".to_string());
        }
        for (idx, id) in [(a_idx, &a_roles[1]), (b_idx, &b_roles[0])] {
            if let Tab::Orchestration {
                focused_role_pane_id,
                ..
            } = &mut tm.tabs[idx]
            {
                *focused_role_pane_id = Some(id.clone());
            }
        }

        // Walk across every tab and back; switch_to is a pure index move,
        // so each tab must keep its own id untouched.
        for idx in [0, a_idx, b_idx, a_idx, 0] {
            assert!(tm.switch_to(idx));
        }

        assert!(matches!(
            &tm.tabs[0],
            Tab::Dashboard { selected_session_id: Some(s), .. } if s == "sess-dashboard"
        ));
        assert!(matches!(
            &tm.tabs[a_idx],
            Tab::Orchestration { focused_role_pane_id: Some(p), .. } if *p == a_roles[1]
        ));
        assert!(matches!(
            &tm.tabs[b_idx],
            Tab::Orchestration { focused_role_pane_id: Some(p), .. } if *p == b_roles[0]
        ));
    }

    /// Scenario: On an Orchestration tab focus the second role pane, switch out
    /// and assert that pane id was captured into the tab's field; switch back
    /// and assert `focus_pane` fired with that exact id. Then clear the field to
    /// `None` and assert switch-in instead focuses the start (orchestrator) role
    /// pane.
    #[spec("tabs/selection/002")]
    #[test]
    fn selection_002_switch_to_focus_restore_and_capture() {
        let pc = Arc::new(MockPaneController::new());
        let mut tm = TabManager::new(pc.clone());
        let (orch_idx, role_ids) = tm
            .open_orchestration_tab(&orch_config("orch"), "/work", None, None, (24, 80))
            .expect("open orchestration tab");
        // open_orchestration_tab leaves the new tab active.
        assert_eq!(tm.active_index(), orch_idx);

        // User focuses the second role pane on the tab.
        let target = role_ids[1].clone();
        pc.focus_pane(&target).unwrap();

        // Switch-out capture records the focused role pane into the tab.
        tm.capture_focus_on_switch_out();
        assert!(matches!(
            &tm.tabs[orch_idx],
            Tab::Orchestration { focused_role_pane_id: Some(p), .. } if *p == target
        ));

        // Leave to the dashboard, then come back: restore must focus the
        // remembered role pane.
        assert!(tm.switch_to(0));
        assert!(tm.switch_to(orch_idx));
        tm.restore_focus_on_switch_in();
        assert_eq!(pc.last_focus().as_deref(), Some(target.as_str()));

        // With no remembered pane, restore focuses the start role's pane.
        if let Tab::Orchestration {
            focused_role_pane_id,
            ..
        } = &mut tm.tabs[orch_idx]
        {
            *focused_role_pane_id = None;
        }
        tm.restore_focus_on_switch_in();
        assert_eq!(pc.last_focus().as_deref(), Some(role_ids[0].as_str()));
    }

    /// Scenario: On the Dashboard, set `selected_session_id` to the second
    /// card in a filtered list and assert `sync_and_derive_selection`
    /// derives that card's index, and that a focused pane mapping to a
    /// visible card adopts that card.
    #[spec("tabs/selection/003")]
    #[test]
    fn selection_003_dashboard_derived_index_and_gated_sync() {
        let filtered: &[(&str, Option<&str>)] =
            &[("s1", Some("p1")), ("s2", Some("p2")), ("s3", Some("p3"))];

        let mut dash = Tab::Dashboard {
            selected_session_id: Some("s2".to_string()),
            zoomed: false,
        };
        // No focused pane: index derives purely from the remembered id.
        let idx = crate::ui::sync_and_derive_selection(&mut dash, None, filtered, None);
        assert_eq!(idx, Some(1));

        // A focused pane that maps to a visible card adopts that card.
        let idx = crate::ui::sync_and_derive_selection(&mut dash, Some("p3"), filtered, None);
        assert_eq!(idx, Some(2));
        assert!(matches!(
            &dash,
            Tab::Dashboard { selected_session_id: Some(s), .. } if s == "s3"
        ));
    }

    /// Scenario: A remembered id that's no longer in the filtered list (a
    /// gone session / removed role pane) is cleared and the selection
    /// falls back to the first card; two cards on one role pane can each
    /// hold the highlight.
    #[spec("tabs/selection/004")]
    #[test]
    fn selection_004_stale_id_fallback() {
        // Dashboard: remembered session id no longer present → cleared + 0.
        let filtered: &[(&str, Option<&str>)] = &[("s1", Some("p1")), ("s2", Some("p2"))];
        let mut dash = Tab::Dashboard {
            selected_session_id: Some("gone".to_string()),
            zoomed: false,
        };
        let idx = crate::ui::sync_and_derive_selection(&mut dash, None, filtered, None);
        assert_eq!(idx, Some(0));
        assert!(matches!(
            &dash,
            Tab::Dashboard {
                selected_session_id: None,
                ..
            }
        ));

        // Orchestration: remembered role pane gone from the list → cleared.
        let mut orch = Tab::Orchestration {
            id: 2,
            name: "orch".to_string(),
            role_pane_ids: vec!["p1".to_string(), "p2".to_string()],
            role_statuses: vec![
                OrchestrationRoleStatus::Working,
                OrchestrationRoleStatus::Working,
            ],
            cwd: "/work".to_string(),
            focused_role_pane_id: Some("gone".to_string()),
            start_role_index: 0,
            orchestrator_prompt: None,
            config: orch_config("orch"),
            status: OrchestrationStatus::WaitingForOrchestrator,
            split_narrow: false,
            zoomed: false,
            orchestration_id: None,
            context_path: None,
            instance_names: Vec::new(),
            context_recorded_by_daemon: false,
        };
        let idx = crate::ui::sync_and_derive_selection(&mut orch, None, filtered, None);
        assert_eq!(idx, Some(0));
        assert!(matches!(
            &orch,
            Tab::Orchestration {
                focused_role_pane_id: None,
                ..
            }
        ));

        // Two visible cards on ONE role pane: the highlight must be able to
        // rest on either. The Orchestration arm keys on pane id, and
        // `position` returns the FIRST match, so re-deriving every frame used
        // to pin the highlight to index 0 and make the second card impossible
        // to select — the observable symptom of a duplicated Pi card sitting
        // at deck indices 3 and 4 with only the first selectable.
        let dup: &[(&str, Option<&str>)] = &[("s-a", Some("p1")), ("s-b", Some("p1"))];
        let mut dup_tab = Tab::Orchestration {
            id: 3,
            name: "orch".to_string(),
            role_pane_ids: vec!["p1".to_string()],
            role_statuses: vec![OrchestrationRoleStatus::Working],
            cwd: "/work".to_string(),
            focused_role_pane_id: Some("p1".to_string()),
            start_role_index: 0,
            orchestrator_prompt: None,
            config: orch_config("orch"),
            status: OrchestrationStatus::WaitingForOrchestrator,
            split_narrow: false,
            zoomed: false,
            orchestration_id: None,
            context_path: None,
            instance_names: Vec::new(),
            context_recorded_by_daemon: false,
        };
        assert_eq!(
            crate::ui::sync_and_derive_selection(&mut dup_tab, None, dup, Some(1)),
            Some(1),
            "the highlight must hold on the second card of a same-pane group, not snap to the first"
        );
        // With no current highlight, the first member is still the right answer.
        assert_eq!(
            crate::ui::sync_and_derive_selection(&mut dup_tab, None, dup, None),
            Some(0)
        );
        // An out-of-range or mismatched current index must not be trusted.
        assert_eq!(
            crate::ui::sync_and_derive_selection(&mut dup_tab, None, dup, Some(9)),
            Some(0)
        );
    }

    /// Scenario: Drive the Problem-section walkthrough across a Dashboard and
    /// three Orchestration tabs. Focus a worker role pane on two of them,
    /// switch through the tabs, and assert every switch-in restores that tab's
    /// own remembered pane (or its start role) via a `focus_pane` call — the
    /// cross-tab focus memory the PRD requires.
    #[spec("tabs/selection/005")]
    #[test]
    fn selection_005_integration_multi_tab_walkthrough() {
        let pc = Arc::new(MockPaneController::new());
        let mut tm = TabManager::new(pc.clone());
        let (o1, o1_roles) = tm
            .open_orchestration_tab(&orch_config("orch-1"), "/work", None, None, (24, 80))
            .expect("orch 1");
        let (o2, o2_roles) = tm
            .open_orchestration_tab(&orch_config("orch-2"), "/work", None, None, (24, 80))
            .expect("orch 2");
        let (o3, o3_roles) = tm
            .open_orchestration_tab(&orch_config("orch-3"), "/work", None, None, (24, 80))
            .expect("orch 3");

        // Land on orch-1 and focus its worker role pane.
        assert!(tm.switch_to(o1));
        let o1_target = o1_roles[1].clone();
        pc.focus_pane(&o1_target).unwrap();

        // Switch to orch-2 (capture o1's focus, restore o2's default start
        // role since it has no remembered pane yet).
        tm.capture_focus_on_switch_out();
        assert!(tm.switch_to(o2));
        tm.restore_focus_on_switch_in();
        assert_eq!(pc.last_focus().as_deref(), Some(o2_roles[0].as_str()));

        // Focus the worker on orch-2, then jump to orch-3: its default focus
        // is the start (orchestrator) role pane.
        let o2_target = o2_roles[1].clone();
        pc.focus_pane(&o2_target).unwrap();
        tm.capture_focus_on_switch_out();
        assert!(tm.switch_to(o3));
        tm.restore_focus_on_switch_in();
        assert_eq!(pc.last_focus().as_deref(), Some(o3_roles[0].as_str()));

        // Back to orch-1: restore its own remembered worker pane.
        tm.capture_focus_on_switch_out();
        assert!(tm.switch_to(o1));
        tm.restore_focus_on_switch_in();
        assert_eq!(pc.last_focus().as_deref(), Some(o1_target.as_str()));

        // And to orch-2: restore the worker pane focused there earlier.
        tm.capture_focus_on_switch_out();
        assert!(tm.switch_to(o2));
        tm.restore_focus_on_switch_in();
        assert_eq!(pc.last_focus().as_deref(), Some(o2_target.as_str()));

        // Sanity: every assertion above came from a real focus_pane call.
        assert!(pc.focus_calls().len() >= 6);
    }

    /// Four roles (`orchestrator` start=true, `alpha`, `beta`, `gamma`) in
    /// spawn order, for the locked-half ordering test, which needs THREE
    /// non-orchestrator roles waiting at once to observe focus advancing
    /// through them in ascending order rather than merely picking one.
    fn orch_config_4(name: &str) -> OrchestrationConfig {
        OrchestrationConfig {
            default: false,
            on_demand: false,
            branches: Default::default(),
            name: name.to_string(),
            roles: vec![
                OrchestrationRoleConfig {
                    agent: None,
                    name: "orchestrator".to_string(),
                    command: "echo orch".to_string(),
                    start: true,
                    description: None,
                    prompt_template: None,
                    clear: false,
                    size: None,
                },
                OrchestrationRoleConfig {
                    agent: None,
                    name: "alpha".to_string(),
                    command: "echo alpha".to_string(),
                    start: false,
                    description: None,
                    prompt_template: None,
                    clear: false,
                    size: None,
                },
                OrchestrationRoleConfig {
                    agent: None,
                    name: "beta".to_string(),
                    command: "echo beta".to_string(),
                    start: false,
                    description: None,
                    prompt_template: None,
                    clear: false,
                    size: None,
                },
                OrchestrationRoleConfig {
                    agent: None,
                    name: "gamma".to_string(),
                    command: "echo gamma".to_string(),
                    start: false,
                    description: None,
                    prompt_template: None,
                    clear: false,
                    size: None,
                },
            ],
        }
    }

    /// A `SavedFocus` with `version: 1` and the given parts, so the tests below
    /// read as the shape being asserted rather than as struct boilerplate.
    fn saved_focus(
        dashboard_active: bool,
        active_pane: Option<&str>,
        tab_panes: &[&str],
    ) -> crate::config::SavedFocus {
        crate::config::SavedFocus {
            version: 1,
            dashboard_active,
            active_pane: active_pane.map(str::to_string),
            tab_panes: tab_panes.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// Scenario: Build a deck with TWO orchestration tabs, park the user on the
    /// second one with its non-start `coder` role focused while the first tab
    /// separately remembers its own `coder`, and capture the position. Then
    /// rebuild the two tabs in a FRESH `TabManager` in the OPPOSITE order — what
    /// a reattach does, since warm-daemon hydration rebuilds tabs in the
    /// daemon's bucket order rather than the order the user opened them — and
    /// apply the capture. It must land on the tab that owns the remembered pane
    /// (not on an index), focus that pane on the controller, AND leave the other
    /// tab remembering its own role, so a later switch to it restores that role
    /// instead of its start role.
    #[spec("session/restore/017")]
    #[test]
    fn restore_017_focus_snapshot_round_trips_by_pane_id_across_a_rebuild() {
        // --- the deck the user detaches from -------------------------------
        let pc = Arc::new(MockPaneController::new());
        let mut before = TabManager::new(pc.clone());
        let (first_idx, _) = before
            .open_orchestration_tab_with_existing_role_panes(
                &orch_config("first"),
                "/work/first",
                vec![Some("first-lead".into()), Some("first-coder".into())],
                None,
                None,
            )
            .expect("open the first orchestration tab");
        let (second_idx, _) = before
            .open_orchestration_tab_with_existing_role_panes(
                &orch_config("second"),
                "/work/second",
                vec![Some("second-lead".into()), Some("second-coder".into())],
                None,
                None,
            )
            .expect("open the second orchestration tab");

        // Stamped directly rather than through `record_focus_on_tab`, so the
        // setup does not depend on the code under test.
        if let Tab::Orchestration {
            focused_role_pane_id,
            ..
        } = &mut before.tabs[first_idx]
        {
            *focused_role_pane_id = Some("first-coder".to_string());
        }
        if let Tab::Orchestration {
            focused_role_pane_id,
            ..
        } = &mut before.tabs[second_idx]
        {
            *focused_role_pane_id = Some("second-coder".to_string());
        }
        assert!(before.switch_to(second_idx));
        pc.focus_pane("second-coder").expect("focus the live pane");

        let snapshot = before
            .capture_focus_snapshot()
            .expect("a deck with three tabs has a position worth remembering");
        assert!(
            !snapshot.dashboard_active,
            "an orchestration tab was active, not the Dashboard: {snapshot:?}"
        );
        assert_eq!(
            snapshot.active_pane.as_deref(),
            Some("second-coder"),
            "the active tab's entry comes from the controller's live focus: {snapshot:?}"
        );
        assert!(
            snapshot.tab_panes.contains(&"first-coder".to_string())
                && snapshot.tab_panes.contains(&"second-coder".to_string()),
            "every tab that remembers a pane must appear, not just the active one: {snapshot:?}"
        );

        // --- the deck the user reattaches with ------------------------------
        let pc2 = Arc::new(MockPaneController::new());
        let mut after = TabManager::new(pc2.clone());
        let (rebuilt_second, _) = after
            .open_orchestration_tab_with_existing_role_panes(
                &orch_config("second"),
                "/work/second",
                vec![Some("second-lead".into()), Some("second-coder".into())],
                None,
                None,
            )
            .expect("rebuild the second orchestration tab first");
        let (rebuilt_first, _) = after
            .open_orchestration_tab_with_existing_role_panes(
                &orch_config("first"),
                "/work/first",
                vec![Some("first-lead".into()), Some("first-coder".into())],
                None,
                None,
            )
            .expect("rebuild the first orchestration tab second");
        assert_ne!(
            rebuilt_second, second_idx,
            "the rebuild must land the remembered tab at a DIFFERENT index, or this test \
             cannot tell a pane-id locator from a persisted index"
        );
        assert!(
            after.switch_to(0),
            "start from the Dashboard landing default"
        );

        assert_eq!(
            after.apply_focus_snapshot(&snapshot),
            Some(rebuilt_second),
            "the landing tab must be resolved from the remembered PANE, wherever the rebuild \
             put its tab"
        );
        assert!(after.switch_to(rebuilt_second));
        assert_eq!(
            after.restore_focus_on_switch_in().as_deref(),
            Some("second-coder"),
            "the remembered non-start role must win over the start-role fallback"
        );
        assert_eq!(
            pc2.last_focus().as_deref(),
            Some("second-coder"),
            "restoring the tab's field is only half of it — the controller has to be told too"
        );

        // The OTHER tab kept its own remembered role, which is the half the
        // active tab alone cannot cover.
        assert!(after.switch_to(rebuilt_first));
        assert_eq!(
            after.restore_focus_on_switch_in().as_deref(),
            Some("first-coder"),
            "a background tab's remembered role must survive too, else the next Tab press \
             dumps the user on that tab's start role"
        );
    }

    /// Scenario: Drive every way applying a remembered position to tabs the
    /// snapshot has never seen can degrade. (a) An id no tab owns — a pane the
    /// user closed, or a role whose agent died and came back as a synthetic
    /// dead-slot — yields NO landing tab and leaves the orchestration tab's
    /// start-role fallback intact, i.e. exactly today's behaviour rather than an
    /// error. (b) A dead-slot id sitting in a tab's remembered field is never
    /// captured in the first place, so it can never shadow a live role. (c) A
    /// remembered Dashboard resolves to the Dashboard tab, located by kind
    /// rather than by assuming index 0, while a fully defaulted position leaves
    /// the deck's own landing choice alone. (d) An id the DAEMON did not supply
    /// is filtered out by `retain_pane_ids` even when it would resolve, and (e)
    /// the same id with the daemon set populated restores normally — so (d)
    /// pins the filter rather than something about the id.
    #[spec("session/restore/018")]
    #[test]
    fn restore_018_focus_snapshot_degrades_to_todays_fallback() {
        let pc = Arc::new(MockPaneController::new());
        let mut tm = TabManager::new(pc.clone());
        let (orch_idx, _) = tm
            .open_orchestration_tab_with_existing_role_panes(
                &orch_config("orch"),
                "/work",
                vec![Some("live-lead".into()), Some("live-coder".into())],
                None,
                None,
            )
            .expect("open the orchestration tab");

        // (a) Nothing owns these ids, so there is nothing to land on and
        // nothing to write.
        let stale = saved_focus(false, Some("closed-pane"), &["closed-pane", "also-gone"]);
        assert_eq!(
            tm.apply_focus_snapshot(&stale),
            None,
            "a remembered pane no tab owns must not name a landing tab"
        );
        assert!(tm.switch_to(orch_idx));
        assert_eq!(
            tm.restore_focus_on_switch_in().as_deref(),
            Some("live-lead"),
            "with nothing restorable the tab must fall back to its start role — today's \
             behaviour, not a failure"
        );

        // (b) A dead-slot id can genuinely reach a tab's remembered field:
        // hydration puts synthetic ids in `role_pane_ids`, and `record_focus`
        // accepts any member of that list. Capturing one would write a value
        // `restore_focus_on_switch_in` clears on the very next switch-in, so
        // the capture filters it out instead.
        let dead = format!("{}orch-1", crate::ui::DEAD_SLOT_PREFIX);
        if let Tab::Orchestration {
            role_pane_ids,
            focused_role_pane_id,
            ..
        } = &mut tm.tabs[orch_idx]
        {
            role_pane_ids[1] = dead.clone();
            *focused_role_pane_id = Some(dead.clone());
        }
        let captured = tm
            .capture_focus_snapshot()
            .expect("two tabs still have a position");
        assert!(
            !captured.tab_panes.contains(&dead),
            "a synthetic dead-slot id must never be remembered as focus: {captured:?}"
        );
        assert_ne!(
            captured.active_pane.as_deref(),
            Some(dead.as_str()),
            "nor as the active-tab locator: {captured:?}"
        );

        // (c) A remembered Dashboard is a real position. Located by kind, so
        // this keeps holding if the Dashboard ever stops being tab 0.
        let dashboard_index = tm
            .tabs
            .iter()
            .position(|tab| matches!(tab, Tab::Dashboard { .. }))
            .expect("every deck has a Dashboard");
        assert_eq!(
            tm.apply_focus_snapshot(&saved_focus(true, None, &[])),
            Some(dashboard_index),
            "a remembered Dashboard must be restored, not treated as 'nothing remembered'"
        );
        // And the inverse: neither a pane nor the Dashboard flag means the
        // caller's own landing choice stands.
        assert_eq!(
            tm.apply_focus_snapshot(&saved_focus(false, None, &[])),
            None,
            "a fully defaulted position must leave the deck's landing choice alone"
        );

        // (d) Only ids the DAEMON supplied are honoured. Everything else on
        // screen — every pane on the daemon-empty rebuild path — carries a fresh
        // `allocate_id` counter that matches a remembered number by
        // coincidence, so honouring one can focus the WRONG pane. `live-coder`
        // below WOULD resolve, which is what makes dropping it observable.
        if let Tab::Orchestration {
            role_pane_ids,
            focused_role_pane_id,
            ..
        } = &mut tm.tabs[orch_idx]
        {
            role_pane_ids[1] = "live-coder".to_string();
            *focused_role_pane_id = None;
        }
        let remembered = saved_focus(true, Some("live-coder"), &["live-coder"]);
        let no_daemon_ids: HashSet<String> = HashSet::new();
        assert_eq!(
            tm.apply_focus_snapshot(&remembered.retain_pane_ids(&no_daemon_ids)),
            Some(dashboard_index),
            "the id-free half of a position must still apply when every id is filtered out"
        );
        assert!(
            matches!(
                &tm.tabs[orch_idx],
                Tab::Orchestration {
                    focused_role_pane_id: None,
                    ..
                }
            ),
            "no pane id may be written from a filtered position, even one that would \
             resolve — a locally allocated counter is not the id that was remembered"
        );

        // (e) …and the same position with that id in the daemon-supplied set
        // restores normally, so (d) proves the FILTER rather than something
        // about the id itself.
        let daemon_ids: HashSet<String> = ["live-coder".to_string()].into_iter().collect();
        assert_eq!(
            tm.apply_focus_snapshot(&remembered.retain_pane_ids(&daemon_ids)),
            Some(orch_idx),
            "a daemon-supplied id must still locate its tab"
        );
        assert!(
            matches!(
                &tm.tabs[orch_idx],
                Tab::Orchestration { focused_role_pane_id: Some(p), .. } if p == "live-coder"
            ),
            "and must still be written as that tab's remembered focus"
        );
    }
}
