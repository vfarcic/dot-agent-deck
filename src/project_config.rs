use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::event::AgentType;
use crate::inbox::{OrchestrationSubscriptions, RoleSubscriptions, Subscriptions};
use crate::substrate::settings::SizeSettings;

pub const CONFIG_FILE_NAME: &str = ".dot-agent-deck.toml";

#[derive(Debug)]
pub enum ProjectConfigError {
    Io {
        path: String,
        source: std::io::Error,
    },
    Parse {
        path: String,
        source: toml::de::Error,
    },
}

/// Issue #308 follow-up: the ONE place a `ProjectConfigError` becomes terminal
/// output, and therefore the one place it is made safe to be terminal output.
///
/// Hand-written rather than `thiserror`-derived precisely so this escaping
/// exists — the derive would emit the two format strings straight through.
///
/// Both variants interpolate untrusted text. `path` is whatever directory the
/// caller passed (`dot-agent-deck validate <path>`), and `source` on the
/// `Parse` variant is a `toml` error that renders **the offending source line
/// verbatim**, so real `0x1B` bytes in a `.dot-agent-deck.toml` reach the
/// terminal:
///
/// ```text
/// Failed to parse …: TOML parse error at line 3, column 10
///   |
/// 3 | bogus = <ESC>[31mPWNED<ESC>[0m
/// ```
///
/// That is the same class and the same delivery vector as
/// [`crate::config_validation::ValidationIssue`]'s seam, which this PR sealed —
/// but strictly wider, because it needs no *valid* config at all: a file that
/// merely fails to parse is enough, and `.dot-agent-deck.toml` travels with a
/// repository (a clone, a contributor branch, a PR checkout).
///
/// Sealed here at `Display` rather than at `main.rs`'s `eprintln!("{e}")` for
/// the reason the `ValidationIssue` seam records: one seam covers every sink by
/// construction and cannot be forgotten by a later addition. That is not
/// hypothetical for this type — `validate` is only its most obvious sink;
/// `dispatch::list_targets` folds the same error into a message rendered to a
/// coding agent's terminal, and the hydration path logs it with `error = %e`.
///
/// [`escape_multiline_for_terminal`](crate::config_validation) keeps the
/// frame's own newlines, so a genuine syntax error stays exactly as readable as
/// it is today — the gutter rendering is the whole value of a `toml` error, and
/// escaping it to a single `\n`-riddled line would trade one defect for
/// another.
impl std::fmt::Display for ProjectConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let raw = match self {
            Self::Io { path, source } => format!("Failed to read {path}: {source}"),
            Self::Parse { path, source } => format!("Failed to parse {path}: {source}"),
        };
        f.write_str(&crate::config_validation::escape_multiline_for_terminal(
            &raw,
        ))
    }
}

/// Kept from the `thiserror` derive this type used to carry, so the error chain
/// stays intact for programmatic inspection.
///
/// Note that a caller who walked the chain and printed a link directly would be
/// printing the `toml` crate's own error — the raw value the `Display` above
/// exists to wrap — so escaping is a property of rendering *this* type, not of
/// everything reachable from it. Nothing in the deck walks it; every sink
/// renders the error itself with `{e}` or `%e`.
impl std::error::Error for ProjectConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Parse { source, .. } => Some(source),
        }
    }
}

/// A parsed, **fully resolved** `.dot-agent-deck.toml`.
///
/// Resolved is load-bearing: every `[[orchestrations]]` entry here carries its
/// complete role list, with any `extends` already flattened into it
/// ([`RawOrchestration`]). Nothing downstream re-resolves, which matters more
/// than it looks — `state::lookup_orchestration_role_indexed` re-reads this file
/// on EVERY delegate, `spawn` reads it per fire, and the TUI reads it per tab.
/// A resolution step any one of them could skip is a resolution step one of them
/// eventually would.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "RawProjectConfig")]
pub struct ProjectConfig {
    /// Issue #1199: the file declared a `[[modes]]` block. Workspace modes were
    /// removed, and the block is now ignored rather than rejected — a hard error
    /// would break every config written before the removal, and ignoring it
    /// silently would leave the user wondering where their mode went. So the
    /// parse layer accepts ANY `[[modes]]` shape (invalid regexes, zero reactive
    /// panes, unknown keys) and records only that one was there; the surfaces a
    /// user looks at — the New Agent form's status line and `dot-agent-deck
    /// validate` — turn this into a warning.
    ///
    /// Deliberately not warned about inside [`load_project_config`]: the daemon
    /// re-reads this file on every delegate and every scheduled spawn, so a
    /// warning there would repeat for as long as the block stays in the file.
    pub legacy_modes_declared: bool,
    pub orchestrations: Vec<OrchestrationConfig>,
    /// PRD #126: how long the daemon waits for a delegated worker to send
    /// `work-done` before injecting an idle prompt into the orchestrator's
    /// pane (see [`crate::state::worker_response_timeout`]). Absent from a
    /// config means the [`DEFAULT_WORKER_RESPONSE_TIMEOUT_MINUTES`] default,
    /// so existing configs keep working untouched.
    ///
    /// **Accepted values** (PRD #126 M1 audit finding 4 — must flow into the
    /// M3.1 docs page):
    ///
    /// * `0` — **detector disabled**. No idle watch is armed for this
    ///   orchestration's delegations, so a silent worker is never reported and
    ///   no timer is created. Other reports about a delegation, such as issue
    ///   #714's blocked-worker notice, are unaffected (issue #2230). `0` does
    ///   NOT mean "report immediately": that raced the worker's own dispatch
    ///   and reported every worker as stuck before it had a chance to answer.
    /// * `1` ..=
    ///   [`MAX_WORKER_RESPONSE_TIMEOUT_MINUTES`](crate::state::MAX_WORKER_RESPONSE_TIMEOUT_MINUTES)
    ///   (7 days) — honored as written.
    /// * anything larger — rejected with a warning; the daemon falls back to
    ///   [`DEFAULT_WORKER_RESPONSE_TIMEOUT_MINUTES`]. Such a value is
    ///   indistinguishable from "disabled" while still costing a live watch
    ///   task, so it is treated as a misconfiguration rather than honored.
    ///
    /// ⚠️ TOML placement: this is a **top-level scalar**, so it must appear
    /// *before* the first table header (`[[orchestrations]]`).
    /// Appended at the end of the file it would silently become a key of the
    /// last table and be ignored.
    pub worker_response_timeout_minutes: u64,
    /// Review (PR #2778, Qodo "Dispatched teams can use unrelated roles"):
    /// which of [`Self::orchestrations`], index-aligned, the file left with no
    /// `name`. [`load_project_config`] replaces such a name with the
    /// directory's, after which an unnamed block and one named after the
    /// directory read the same; this keeps the difference, for
    /// [`Self::orchestration_was_unnamed`]. Kept beside the orchestrations,
    /// like [`Self::inbox`], so the places that build one by hand need not
    /// know about it.
    pub unnamed_orchestrations: Vec<bool>,
    /// PRD #1666: the topics and offer pools this file subscribes its panes
    /// to — `subscribe` on an orchestration and on a role, `take_offers` on a
    /// role, `subscribe` under `[dispatch]`. Kept beside the orchestrations
    /// rather than on them, index-aligned, so the many places that build a
    /// role or an orchestration by hand need not know about the inbox.
    pub inbox: InboxConfig,
    /// Issue #2616: the `[fleet_view]` table — what this repository tells a
    /// agent composing its Brief. Absent means nothing to add.
    pub fleet_view: FleetViewConfig,
}

/// Issue #2616: `[fleet_view]`, as written.
///
/// Read leniently on purpose: a wrong shape here is reported (by
/// `dot-agent-deck validate` and by `brief catalog`) rather than failing the
/// whole file, because the daemon re-reads this file on every delegate and a
/// typo in a dispatcher's guidance must not stop an orchestration.
///
/// ⚠️ TOML placement: `[fleet_view]` is a table, so every line after its
/// header up to the next header belongs to it. A top-level key such as
/// `worker_response_timeout_minutes` written below it becomes
/// `fleet_view.worker_response_timeout_minutes` and stops applying;
/// [`FleetViewConfig::problems`] names such a key so `validate` can say so.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FleetViewConfig {
    /// `guidance`: prose `dot-agent-deck brief catalog` prints at its end,
    /// for the dispatcher composing a view in this repository. `None` when
    /// absent, blank or not text.
    pub guidance: Option<String>,
    /// What is wrong with the table as written: a `guidance` that is not
    /// text, or a key this table does not take.
    pub problems: Vec<String>,
}

impl FleetViewConfig {
    fn from_raw(raw: Option<toml::Value>) -> Self {
        let mut out = Self::default();
        let Some(raw) = raw else {
            return out;
        };
        let toml::Value::Table(table) = raw else {
            out.problems
                .push("`fleet_view` must be a table (`[fleet_view]`)".to_string());
            return out;
        };
        for (key, value) in table {
            match (key.as_str(), value) {
                ("guidance", toml::Value::String(text)) => {
                    if !text.trim().is_empty() {
                        out.guidance = Some(text);
                    }
                }
                ("guidance", _) => out
                    .problems
                    .push("`guidance` must be text, such as `guidance = \"\"\"…\"\"\"`".to_string()),
                (other, _) => out.problems.push(format!(
                    "`[fleet_view]` takes only `guidance`, not `{other}`. A top-level key written below `[fleet_view]` belongs to that table and is ignored; move it above the first table header"
                )),
            }
        }
        out
    }
}

/// PRD #1666: what [`ProjectConfig::inbox`] holds, as written (after
/// `extends`). [`ProjectConfig::subscriptions`] keys it by orchestration name
/// for the daemon.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InboxConfig {
    /// One entry per [`ProjectConfig::orchestrations`] entry, same order.
    pub orchestrations: Vec<OrchestrationSubscriptions>,
    /// `[dispatch] subscribe`: the topics a pane that dispatched a unit
    /// receives from that unit's tree.
    pub dispatch: Vec<String>,
}

impl ProjectConfig {
    /// The subscriptions by orchestration name, for scope resolution. Two
    /// blocks that share a name (a validation warning) subscribe to the
    /// union of theirs.
    pub fn subscriptions(&self) -> Subscriptions {
        let mut out = Subscriptions {
            dispatch: self.inbox.dispatch.clone(),
            ..Subscriptions::default()
        };
        for (orchestration, subs) in self.orchestrations.iter().zip(&self.inbox.orchestrations) {
            let entry = out
                .orchestrations
                .entry(orchestration.name.clone())
                .or_default();
            union(&mut entry.subscribe, &subs.subscribe);
            for (role, role_subs) in &subs.roles {
                let into = entry.roles.entry(role.clone()).or_default();
                union(&mut into.subscribe, &role_subs.subscribe);
                union(&mut into.take_offers, &role_subs.take_offers);
            }
        }
        out
    }
}

fn union(into: &mut Vec<String>, from: &[String]) {
    for item in from {
        if !into.contains(item) {
            into.push(item.clone());
        }
    }
}

/// PRD #126: two hours — long enough that a worker chewing through a real
/// task is never nagged, short enough that a genuinely stuck delegation
/// surfaces within one working session.
pub const DEFAULT_WORKER_RESPONSE_TIMEOUT_MINUTES: u64 = 120;

fn default_worker_response_timeout_minutes() -> u64 {
    DEFAULT_WORKER_RESPONSE_TIMEOUT_MINUTES
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationConfig {
    /// The block's `name` as written, or the cwd basename when it had none —
    /// normalised at load by [`load_project_config`].
    pub name: String,
    /// Issue #704: this block declares itself the orchestration a run opens when
    /// the caller named none — `default = true` in the TOML.
    ///
    /// It exists because the alternative is POSITION: before this flag, both the
    /// bare `dispatch --orchestration=` form and the scheduler took whichever
    /// role-bearing block happened to be first in the file. Position-as-policy is
    /// invisible in review — a diff that reorders two blocks changes which
    /// provider every default run uses, with nothing in the diff saying so.
    ///
    /// Declared ON THE BLOCK rather than as a top-level `default_orchestration =`
    /// key for two reasons. It travels with the block when the block moves, which
    /// is the whole point; and a top-level key would inherit the placement trap
    /// documented on [`ProjectConfig::worker_response_timeout_minutes`] — written
    /// below the first table header TOML silently reads it as a key of that
    /// table, `dot-agent-deck validate` still prints `Config is valid.`, and the
    /// declaration does nothing. A key on the block cannot land in the wrong
    /// table.
    ///
    /// Resolution lives in [`default_orchestration`]; `dot-agent-deck validate`
    /// rejects a config that declares it twice, or declares it on a block with no
    /// roles.
    pub default: bool,
    /// Issue #929: `on_demand = true` in the TOML. Opening the orchestration
    /// starts only its orchestrator, and each `delegate --to <role>` starts a
    /// new instance of that role (`<role>-<N>`) instead of reaching a worker
    /// started at open. Off by default, and with it off nothing changes. A
    /// block that `extends` another inherits the parent's value unless it
    /// states its own. A client opens such an orchestration only against a
    /// daemon that advertises
    /// [`crate::daemon_protocol::CAP_ON_DEMAND_ORCHESTRATION`].
    pub on_demand: bool,
    /// PRD #2662 M9f: how the branches of a team started from a repository
    /// are named ([`crate::substrate::team_branches`]). A deck on a machine
    /// names none.
    pub branches: BranchPatterns,
    pub roles: Vec<OrchestrationRoleConfig>,
}

/// PRD #2662 M9f: `[orchestrations.branches]`. A branch is its pattern with
/// `{orchestration}`, `{run}` and, for a worker's, `{role}` filled in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchPatterns {
    /// The orchestrator's branch.
    pub base: String,
    /// Each worker's.
    pub role: String,
}

impl Default for BranchPatterns {
    fn default() -> Self {
        Self {
            base: "deck/{orchestration}/{run}/base".into(),
            role: "deck/{orchestration}/{run}/{role}".into(),
        }
    }
}

/// PRD #111: minimal description of one occupied role slot, as seen by
/// the TUI hydration path when rebuilding orchestration tabs after a
/// reconnect. `role_index` is the slot's position in the daemon's
/// `OrchestrationConfig.roles`; `role_name` and `is_start_role` come
/// from the daemon's `TabMembership::Orchestration` payload. Defined
/// here (rather than in `ui.rs`) so the synthesise helper can stay
/// next to `OrchestrationConfig` without a back-edge import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthesisRoleSlot {
    pub role_index: usize,
    pub role_name: String,
    pub is_start_role: bool,
}

/// Issue #523: THE rule for which role of an orchestration is its orchestrator
/// — the pane that is focused when the tab opens, receives the orchestrator
/// context and prompt, is registered in `AppState::orchestrator_pane_ids` and
/// so may `delegate`, and is marked `(orchestrator)` in `daemon status`.
///
/// The first role with `start = true`, else the role NAMED `orchestrator`,
/// else role 0. `roles` empty answers 0, which indexes nothing; callers only
/// ask it of an orchestration with roles.
///
/// The flag outranks the name because the flag is the declaration: the docs,
/// `validate` and the desktop's launch all say `start = true` marks the
/// orchestrator, so for every config `validate` accepts (exactly one flag) the
/// answer is simply that role. The name is only a fallback for a config that
/// sets no flag at all.
///
/// Every caller reads this one function. Before #523 there were three answers
/// — the daemon's dispatched spawn tried the name FIRST, the `Ctrl+n` tab read
/// the bare flag for delegate permission, and the same tab fell back to role 0
/// with no name fallback for focus and prompt delivery — so one toml opened
/// with a different orchestrator depending on which path started it. Taking
/// the roles through two accessors lets the config's roles and the spawn
/// path's `RoleSpawn`s share it.
pub fn orchestrator_index<T>(
    roles: &[T],
    name: impl Fn(&T) -> &str,
    is_start: impl Fn(&T) -> bool,
) -> usize {
    roles
        .iter()
        .position(&is_start)
        .or_else(|| roles.iter().position(|r| name(r) == "orchestrator"))
        .unwrap_or(0)
}

impl OrchestrationConfig {
    /// Index into `roles` of this orchestration's orchestrator — see
    /// [`orchestrator_index`], the one rule every path reads.
    pub fn orchestrator_role_index(&self) -> usize {
        orchestrator_index(&self.roles, |r| r.name.as_str(), |r| r.start)
    }

    /// The orchestrator role itself; `None` only for an orchestration with no
    /// roles.
    pub fn orchestrator_role(&self) -> Option<&OrchestrationRoleConfig> {
        self.roles.get(self.orchestrator_role_index())
    }

    /// Issue #523 review: the seat of a LIVE orchestration being rebuilt from
    /// the daemon's role memberships (reconnect hydration, the live surface).
    /// `flagged` are the `role_index`es whose membership carries
    /// `is_start_role` — what the daemon actually registered as the
    /// orchestrator. The first of them in range wins; with none, the config's
    /// rule ([`Self::orchestrator_role_index`]).
    ///
    /// The daemon's answer outranks the config's because it is the one
    /// `delegate` is checked against: a tab seated anywhere else would focus,
    /// and TUI-side mirror, one role while the daemon lets a different one
    /// delegate.
    pub fn live_orchestrator_seat(&self, flagged: impl IntoIterator<Item = usize>) -> usize {
        flagged
            .into_iter()
            .find(|index| *index < self.roles.len())
            .unwrap_or_else(|| self.orchestrator_role_index())
    }

    /// PRD #111: synthesise a minimal `OrchestrationConfig` from
    /// daemon-supplied bucket metadata when the local
    /// `.dot-agent-deck.toml` cannot be loaded (laptop TUI reconnecting
    /// to a VM daemon whose `bucket.cwd` doesn't resolve locally).
    ///
    /// The resulting config is structurally correct — `name` matches
    /// the daemon's resolved orchestration name and `roles.len()` is
    /// `max(role_index) + 1` so
    /// `open_orchestration_tab_with_existing_role_panes`'s length check
    /// passes — but the display-only fields (`command`, `description`,
    /// `prompt_template`) are left as defaults. Tab rendering, status
    /// tracking, and daemon-side delegation still work; only the
    /// pre-rendered orchestrator-context enrichment is missing.
    ///
    /// Roles whose `role_index` had no surviving pane keep a synthetic
    /// `name = "role-{i}"` placeholder so the rendered sidebar doesn't
    /// show an empty label.
    pub fn synthesize_from_bucket_metadata(name: &str, slots: &[SynthesisRoleSlot]) -> Self {
        let max_index = slots.iter().map(|s| s.role_index).max().unwrap_or(0);
        // Defense in depth: the wire-boundary validators
        // (`validate_tab_membership` for reconnect, `validate_orchestration_surface`
        // for the live-surface path) cap `role_index` at
        // `ORCHESTRATION_ROLE_INDEX_MAX`, but guard here too so a direct/internal
        // caller can't OOM or hit the debug-mode overflow panic. `saturating_add`
        // avoids the `usize::MAX + 1` panic; the `.min(..)` bounds the placeholder
        // allocation even if an over-cap index slips through. A slot whose
        // `role_index` lands past the clamped count is then skipped by the bounds-
        // checked `roles.get_mut(..)` below (and `claimed[..]` is only indexed via
        // the same short-circuit), so the clamp is safe.
        let role_count = if slots.is_empty() {
            0
        } else {
            max_index
                .saturating_add(1)
                .min(crate::agent_pty::ORCHESTRATION_ROLE_INDEX_MAX + 1)
        };
        let mut roles: Vec<OrchestrationRoleConfig> = (0..role_count)
            .map(|i| OrchestrationRoleConfig {
                agent: None,
                name: format!("role-{i}"),
                command: String::new(),
                start: false,
                description: None,
                prompt_template: None,
                clear: true,
                size: None,
            })
            .collect();
        // PRD #111 reviewer S2: first-wins on duplicate `role_index`,
        // matching the hydration loop's duplicate-pane handling at
        // `src/ui.rs::hydration` (`role_pane_ids[role_index].is_some()` →
        // keep the first slot, drop the rest). Without this guard the
        // two paths drifted: hydration kept the first pane_id while
        // synthesis kept the *last* role_name, producing a tab whose
        // role label and live pane came from different bucket entries.
        // The daemon is not supposed to emit duplicates, but if it does
        // the two paths must at least agree on which slot wins.
        let mut claimed = vec![false; role_count];
        for slot in slots {
            if let Some(role) = roles.get_mut(slot.role_index)
                && !claimed[slot.role_index]
            {
                claimed[slot.role_index] = true;
                if !slot.role_name.is_empty() {
                    role.name = slot.role_name.clone();
                }
                if slot.is_start_role {
                    role.start = true;
                }
            }
        }
        OrchestrationConfig {
            name: name.to_string(),
            // Issue #704: a synthesised config is a RECONSTRUCTION of one live
            // tab, never a candidate for "what does a bare run open" — that
            // question is only ever asked of a config read off disk. `false`
            // keeps it out of [`default_orchestration`]'s reckoning by
            // construction.
            default: false,
            // Issue #929: the bucket metadata does not carry it. A synthesised
            // tab is a rebuild of panes that already exist, so nothing it
            // decides at open depends on this.
            on_demand: false,
            branches: Default::default(),
            roles,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationRoleConfig {
    pub name: String,
    pub command: String,
    /// Issue #308: what agent `command` actually launches, when the command
    /// itself cannot reveal it.
    ///
    /// [`crate::event::AgentType::from_command`] resolves an agent by the
    /// command's basename, so `devbox run -- codex`, `mise exec -- codex`,
    /// `make codex` and a bespoke `run-codex.sh` all resolve to nothing —
    /// correctly, since no parser can see through an arbitrary launcher. The
    /// consequences are visible: the role's card reads "No agent", and because
    /// failed detection also drops the wrapper, a Codex role stays unidentified
    /// until its first delegated task (Codex posts its native `SessionStart`
    /// only when a turn begins, so the wrapper's fork-time one is the only
    /// event that could badge the pane earlier).
    ///
    /// Resolved by [`Self::declared_agent_type`] through
    /// [`crate::agent_registry::resolve_declared_agent`] — the same rule
    /// `wrap --agent` applies, so an unrecognized name yields the neutral
    /// [`crate::event::AgentType::None`] rather than a guess. Absent (the
    /// default, and every config written before this key existed) means "infer
    /// from `command`", i.e. exactly the previous behavior.
    pub agent: Option<String>,
    pub start: bool,
    pub description: Option<String>,
    pub prompt_template: Option<String>,
    pub clear: bool,
    /// PRD #2662 M9g: the size of its sandbox on a deck in a cluster, each
    /// number over the deck's default ([`crate::substrate::sizes`]). A deck
    /// on a machine has none and ignores it.
    /// Its image too, which the file has as the role's own key.
    pub size: Option<SizeSettings>,
}

fn default_clear() -> bool {
    true
}

// ---------------------------------------------------------------------------
// The parse layer (issue #705).
//
// `.dot-agent-deck.toml` is deserialized into these types and immediately
// resolved into the public ones above. Two things live here and nowhere else:
// `extends`, which is flattened away entirely, and the OPTIONALITY of a role's
// fields, which only an override needs.
//
// Why a separate layer rather than more `Option`s on `OrchestrationRoleConfig`:
// that struct is threaded through the daemon, the TUI, the spawn path and the
// snapshot format, and every one of them wants a role whose `command` simply
// IS a string. Making the resolved type carry the parse type's uncertainty
// would push a `.unwrap_or_default()` into a dozen call sites to buy nothing.
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct RawProjectConfig {
    /// Issue #1199: kept only so a leftover `[[modes]]` block can be detected
    /// and reported. `toml::Value` accepts any shape, so a block that the old
    /// `ModeConfig` would have rejected still parses — the point is that the
    /// removal never turns a config that loaded yesterday into a parse error.
    #[serde(default)]
    modes: Option<toml::Value>,
    #[serde(default)]
    orchestrations: Vec<RawOrchestration>,
    #[serde(default = "default_worker_response_timeout_minutes")]
    worker_response_timeout_minutes: u64,
    /// PRD #1666: `[dispatch] subscribe`.
    #[serde(default)]
    dispatch: Option<RawDispatch>,
    /// Issue #2616: `[fleet_view]`, any shape; see [`FleetViewConfig`].
    #[serde(default)]
    fleet_view: Option<toml::Value>,
}

#[derive(Debug, Deserialize)]
struct RawDispatch {
    #[serde(default)]
    subscribe: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct RawOrchestration {
    #[serde(default)]
    name: String,
    #[serde(default)]
    default: bool,
    /// Issue #929: `on_demand`. `Option` so a block that `extends` another can
    /// both inherit it (omitted) and turn it off (`false`).
    #[serde(default)]
    on_demand: Option<bool>,
    /// PRD #2662 M9f. A pattern omitted in a block that `extends` another is
    /// the parent's.
    #[serde(default)]
    branches: RawBranchPatterns,
    /// Issue #705: inherit another block's roles wholesale, then patch them.
    ///
    /// Exists because three orchestrations that differ only in each role's
    /// `command` would otherwise be three copies of a 142-line block, ~70 lines
    /// of which is one `prompt_template`. Issue #304 was closed over the
    /// two-hand-maintained-lists version of that shape, after they drifted until
    /// one was missing a mode the other had; three drift faster than two.
    ///
    /// Names the parent's literal `name`, which is why a block with no `name` (a
    /// legal thing — it resolves to the cwd basename at load) cannot be a parent:
    /// resolution runs before that basename is known, and matching on a name the
    /// file does not contain would be a rule nobody could read off the file.
    #[serde(default)]
    extends: Option<String>,
    /// PRD #1666: topics every role of this orchestration receives. Omitted in
    /// a block that `extends` another, the parent's apply.
    #[serde(default)]
    subscribe: Option<Vec<String>>,
    #[serde(default)]
    roles: Vec<RawRole>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RawBranchPatterns {
    base: Option<String>,
    role: Option<String>,
}

/// One role as written. Every field but `name` is optional, because in a block
/// that `extends` another this is a PATCH: an omitted field keeps the parent's
/// value, which is what lets a variant restate six commands and nothing else.
///
/// `start` and `clear` are `Option<bool>` rather than plain `bool` for exactly
/// that reason — with a plain `bool`, "omitted" and "explicitly false" are the
/// same token, so a patch could never turn OFF an inherited `clear = true`, and
/// `clear`'s own default is `true`. Being unable to express half a boolean is
/// the kind of limitation that gets discovered by someone hitting it.
#[derive(Debug, Clone, Deserialize)]
struct RawRole {
    name: String,
    #[serde(default)]
    command: Option<String>,
    /// Issue #308's declaration, carried here because this is the ONLY place a
    /// role is deserialized — [`OrchestrationRoleConfig`] is the resolved type
    /// and no longer derives `Deserialize`. Omitting it here would not be a
    /// merge conflict; it would silently drop `agent = "codex"` from every
    /// config in existence and put the badge back to "No agent".
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    start: Option<bool>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    prompt_template: Option<String>,
    #[serde(default)]
    clear: Option<bool>,
    /// PRD #2662 M9g: [`OrchestrationRoleConfig::size`].
    #[serde(default)]
    size: Option<RawSize>,
    /// PRD #2662: the image of its sandbox on a deck in a cluster.
    #[serde(default)]
    image: Option<String>,
    /// PRD #1666: topics this role receives, beyond its orchestration's.
    #[serde(default)]
    subscribe: Option<Vec<String>>,
    /// PRD #1666: the offer pools this role takes jobs from.
    #[serde(default)]
    take_offers: Option<Vec<String>>,
}

/// A role's `size`, whose numbers may be written with or without quotes.
#[derive(Debug, Clone, Deserialize)]
struct RawSize {
    #[serde(default)]
    cpu: Option<toml::Value>,
    #[serde(default)]
    memory: Option<toml::Value>,
}

impl RawSize {
    /// Each number it names, over the one `role` inherits. Whether it is a
    /// size is for the deck that uses it.
    fn over(&self, inherited: Option<SizeSettings>) -> Option<SizeSettings> {
        let text = |value: &toml::Value| match value {
            toml::Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        let mut size = inherited.unwrap_or_default();
        for (named, own) in [(&self.cpu, &mut size.cpu), (&self.memory, &mut size.memory)] {
            if let Some(value) = named {
                *own = Some(text(value));
            }
        }
        Some(size)
    }
}

/// `size` with the image a role names, over the one it inherits.
fn with_image(size: Option<SizeSettings>, image: Option<&String>) -> Option<SizeSettings> {
    let Some(image) = image else {
        return size;
    };
    Some(SizeSettings {
        image: Some(image.clone()),
        ..size.unwrap_or_default()
    })
}

impl TryFrom<RawProjectConfig> for ProjectConfig {
    type Error = String;

    fn try_from(raw: RawProjectConfig) -> Result<Self, Self::Error> {
        let (orchestrations, subscriptions) = resolve_orchestrations(&raw.orchestrations)?;
        Ok(ProjectConfig {
            legacy_modes_declared: raw.modes.is_some(),
            unnamed_orchestrations: raw
                .orchestrations
                .iter()
                .map(|o| o.name.is_empty())
                .collect(),
            orchestrations,
            worker_response_timeout_minutes: raw.worker_response_timeout_minutes,
            inbox: InboxConfig {
                orchestrations: subscriptions,
                dispatch: raw.dispatch.and_then(|d| d.subscribe).unwrap_or_default(),
            },
            fleet_view: FleetViewConfig::from_raw(raw.fleet_view),
        })
    }
}

impl ProjectConfig {
    /// Whether the orchestration at `index` was written with no `name`, so
    /// its name is the directory's ([`resolve_orchestration_name`]) wherever
    /// the file is read. A block still holding an empty name (a config not
    /// read through [`load_project_config`]) is unnamed too.
    pub fn orchestration_was_unnamed(&self, index: usize) -> bool {
        self.unnamed_orchestrations
            .get(index)
            .copied()
            .unwrap_or(false)
            || self
                .orchestrations
                .get(index)
                .is_some_and(|o| o.name.is_empty())
    }

    /// The index of the orchestration the daemon finds under `name` when it
    /// reads this file in `dir`: the first, in file order, with roles whose
    /// resolved name is `name`.
    pub fn orchestration_index_named(&self, name: &str, dir: &Path) -> Option<usize> {
        self.orchestrations
            .iter()
            .position(|o| !o.roles.is_empty() && resolve_orchestration_name(&o.name, dir) == name)
    }
}

/// Flatten every `extends` chain, in file order.
///
/// An unresolvable `extends` is a hard **parse** error rather than a validation
/// warning. The alternative — leave the child with only its patch roles and let
/// `validate_config` object — produces a config that is wrong in a way whose
/// symptom ("orchestration must have at least 2 roles") names neither the typo
/// nor the file it is in. Loud beats plausible here, and every caller already
/// distinguishes an unparseable config from an absent one.
type ResolvedOrchestration = (OrchestrationConfig, OrchestrationSubscriptions);

fn resolve_orchestrations(
    raw: &[RawOrchestration],
) -> Result<(Vec<OrchestrationConfig>, Vec<OrchestrationSubscriptions>), String> {
    let mut resolved: Vec<Option<ResolvedOrchestration>> = vec![None; raw.len()];
    for i in 0..raw.len() {
        resolve_orchestration_at(raw, i, &mut resolved, &mut Vec::new())?;
    }
    Ok(resolved
        .into_iter()
        .map(|o| o.expect("every index was just resolved"))
        .unzip())
}

/// Resolve one block, resolving its parent first. `stack` carries the chain
/// currently being resolved so a cycle is caught rather than recursed into; it
/// also bounds the recursion depth at `raw.len()`.
fn resolve_orchestration_at(
    raw: &[RawOrchestration],
    index: usize,
    resolved: &mut Vec<Option<ResolvedOrchestration>>,
    stack: &mut Vec<usize>,
) -> Result<(), String> {
    if resolved[index].is_some() {
        return Ok(());
    }
    if stack.contains(&index) {
        let chain: Vec<&str> = stack
            .iter()
            .chain(std::iter::once(&index))
            .map(|i| raw[*i].name.as_str())
            .collect();
        return Err(format!(
            "`extends` forms a cycle: {}. An orchestration cannot inherit from itself, directly \
             or through a chain.",
            chain.join(" -> ")
        ));
    }

    let this = &raw[index];
    let (base, base_subscriptions, base_on_demand, base_branches): (
        Vec<OrchestrationRoleConfig>,
        OrchestrationSubscriptions,
        bool,
        BranchPatterns,
    ) = match &this.extends {
        None => Default::default(),
        Some(parent) => {
            // An unnamed block's `name` is still `""` here — `load_project_config`
            // normalises it to the cwd basename only AFTER this runs — so an
            // empty `extends` would silently adopt the first unnamed block as a
            // parent. Refused rather than allowed, because the rule this module
            // documents is that a block with no `name` cannot be one, and an
            // empty value is a typo in every case where it is not.
            if parent.trim().is_empty() {
                return Err(format!(
                    "orchestration '{}' has an empty `extends`. Name the orchestration to inherit \
                     from, or drop the key.",
                    this.name
                ));
            }
            // Duplicate orchestration names are only a WARNING in
            // `validate_config`, so a file can legally carry two blocks called
            // `mixed` — and `position` would silently inherit from whichever was
            // written first. Without `extends` a duplicate name is merely
            // confusing (two chips wearing one label); with it, it silently
            // decides WHICH AGENTS RUN, which is the same position-decides-in-
            // silence failure issue #704 is about. Refuse instead (Greptile P1 on
            // PR #711).
            if raw.iter().filter(|o| o.name == *parent).count() > 1 {
                return Err(format!(
                    "orchestration '{}' extends '{parent}', but '{parent}' names more than one \
                     `[[orchestrations]]` block in this file, so which one it inherits would be \
                     decided by their order. Give them distinct names.",
                    this.name
                ));
            }
            let parent_index = raw.iter().position(|o| o.name == *parent).ok_or_else(|| {
                let defined: Vec<&str> = raw
                    .iter()
                    .filter(|o| !o.name.is_empty())
                    .map(|o| o.name.as_str())
                    .collect();
                format!(
                    "orchestration '{}' extends '{parent}', which is not defined in this \
                         file{}",
                    this.name,
                    if defined.is_empty() {
                        String::new()
                    } else {
                        format!(" (defined: {})", defined.join(", "))
                    }
                )
            })?;
            stack.push(index);
            let outcome = resolve_orchestration_at(raw, parent_index, resolved, stack);
            stack.pop();
            outcome?;
            let (parent, parent_subscriptions) = resolved[parent_index]
                .as_ref()
                .expect("the parent was just resolved");
            (
                parent.roles.clone(),
                parent_subscriptions.clone(),
                parent.on_demand,
                parent.branches.clone(),
            )
        }
    };

    let roles = apply_role_patches(&this.name, base, &this.roles)?;
    let subscriptions = apply_subscription_patches(base_subscriptions, this);
    resolved[index] = Some((
        OrchestrationConfig {
            name: this.name.clone(),
            default: this.default,
            on_demand: this.on_demand.unwrap_or(base_on_demand),
            branches: BranchPatterns {
                base: this.branches.base.clone().unwrap_or(base_branches.base),
                role: this.branches.role.clone().unwrap_or(base_branches.role),
            },
            roles,
        },
        subscriptions,
    ));
    Ok(())
}

/// PRD #1666: this block's `subscribe` and its roles' `subscribe` and
/// `take_offers` over the ones it inherited. The same patch rule as a role's
/// other fields: an omitted key keeps the parent's value, a written one
/// replaces it (an empty list clears it).
fn apply_subscription_patches(
    mut inherited: OrchestrationSubscriptions,
    this: &RawOrchestration,
) -> OrchestrationSubscriptions {
    if let Some(subscribe) = &this.subscribe {
        inherited.subscribe = subscribe.clone();
    }
    for role in &this.roles {
        let entry: &mut RoleSubscriptions = inherited.roles.entry(role.name.clone()).or_default();
        if let Some(subscribe) = &role.subscribe {
            entry.subscribe = subscribe.clone();
        }
        if let Some(take_offers) = &role.take_offers {
            entry.take_offers = take_offers.clone();
        }
    }
    inherited
}

/// Merge this block's roles onto the ones it inherited.
///
/// Matching is BY ROLE NAME, and the parent's ORDER is preserved: a role's index
/// within the orchestration is what `TabMembership::Orchestration` and the
/// delegate path key panes on, so a variant that reordered the roles would open
/// its tab with the columns shuffled relative to its parent's. A patch naming a
/// role the parent does not have is appended as a new role, which is how a
/// variant adds one.
fn apply_role_patches(
    orchestration: &str,
    mut roles: Vec<OrchestrationRoleConfig>,
    patches: &[RawRole],
) -> Result<Vec<OrchestrationRoleConfig>, String> {
    for patch in patches {
        match roles.iter_mut().find(|r| r.name == patch.name) {
            Some(role) => {
                if let Some(command) = &patch.command {
                    role.command = command.clone();
                }
                // `agent` follows `command`: a variant that repoints a role at a
                // different launcher usually has to repoint the declaration with
                // it, and one that does not keeps the parent's.
                if patch.agent.is_some() {
                    role.agent = patch.agent.clone();
                }
                if let Some(start) = patch.start {
                    role.start = start;
                }
                if patch.description.is_some() {
                    role.description = patch.description.clone();
                }
                if patch.prompt_template.is_some() {
                    role.prompt_template = patch.prompt_template.clone();
                }
                if let Some(clear) = patch.clear {
                    role.clear = clear;
                }
                if let Some(size) = &patch.size {
                    role.size = size.over(role.size.take());
                }
                role.size = with_image(role.size.take(), patch.image.as_ref());
            }
            None => {
                // Nothing to inherit, so `command` is not optional here. Caught
                // at parse time rather than left to `validate_config`'s empty
                // -command error, which cannot say WHY it was empty — and the
                // overwhelmingly likely cause is a typo in a role name that was
                // meant to patch an inherited role.
                let command = patch.command.clone().ok_or_else(|| {
                    format!(
                        "orchestration '{orchestration}' role '{}' has no `command`. Only a role \
                         that PATCHES an inherited one (via `extends`) may omit it — check the \
                         role name matches the parent's.",
                        patch.name
                    )
                })?;
                roles.push(OrchestrationRoleConfig {
                    name: patch.name.clone(),
                    command,
                    agent: patch.agent.clone(),
                    start: patch.start.unwrap_or(false),
                    description: patch.description.clone(),
                    prompt_template: patch.prompt_template.clone(),
                    clear: patch.clear.unwrap_or_else(default_clear),
                    size: with_image(
                        patch.size.as_ref().and_then(|size| size.over(None)),
                        patch.image.as_ref(),
                    ),
                });
            }
        }
    }
    Ok(roles)
}

/// Issue #308: resolve a config-declared agent name to an [`AgentType`].
///
/// The body behind [`OrchestrationRoleConfig::declared_agent_type`], which
/// answers a given name identically — through
/// [`crate::agent_registry::resolve_declared_agent`], identically to
/// `wrap --agent <name>`.
///
/// The three-way distinction in the return type is the whole contract:
///
/// * `None` — **no declaration**. The key is absent, or holds only whitespace.
///   The caller falls back to deriving the type from the command, which is
///   what every config written before this key existed does.
/// * `Some(AgentType::None)` — **declared, but no shipped agent claims that
///   name**. Still a declaration: the user answered the question, so the answer
///   stands and the command is not consulted. The pane gets no agent and no
///   wrapper, which is the same thing `wrap --agent <typo>` produces, and
///   `dot-agent-deck validate` warns about the name.
/// * `Some(real)` — **declared and recognized**. This wins over the command.
///
/// An empty or whitespace-only value maps to "no declaration" rather than to
/// `AgentType::None`: `agent = ""` reads as *unset*, and treating it as an
/// explicit "no agent" would silently strip the wrapper off an otherwise
/// perfectly inferable `codex …` command. Trimming here (rather than inside
/// [`crate::agent_registry::resolve_declared_agent`]) keeps the shared resolver
/// byte-exact with the argv slot `--agent` reads, while still being forgiving
/// about a TOML value a human typed with a stray space.
fn declared_agent_type(declared: Option<&str>) -> Option<AgentType> {
    let name = declared?.trim();
    if name.is_empty() {
        return None;
    }
    Some(crate::agent_registry::resolve_declared_agent(name))
}

impl OrchestrationRoleConfig {
    /// This role's DECLARED agent type — see [`declared_agent_type`] for what
    /// each of the three answers means. `None` when the role declares nothing.
    pub fn declared_agent_type(&self) -> Option<AgentType> {
        declared_agent_type(self.agent.as_deref())
    }

    /// What agent this role runs: the declaration if it made one, otherwise the
    /// type derived from `command`.
    ///
    /// This is the single answer every spawn seam for an orchestration role
    /// asks — the TUI's `Ctrl+N` path, the daemon's dispatch primitive, and the
    /// `clear = true` re-create — so a declared role launches identically
    /// whichever of them created it.
    ///
    /// Declared outranks derived because the two are read in the SAME pass over
    /// the SAME file: the declaration cannot be stale against the command it
    /// sits beside. That is exactly what distinguishes it from
    /// [`crate::agent_pty::RunningAgent::spawn_agent_type`], the frozen
    /// spawn-time identity, which PRD #225 finding 1 deliberately demoted to a
    /// fallback *because* it was captured at a previous spawn and can disagree
    /// with an edited command.
    pub fn resolved_agent_type(&self) -> Option<AgentType> {
        self.declared_agent_type()
            .or_else(|| AgentType::from_command(Some(&self.command)))
    }
}

/// Resolve an orchestration name with the cwd-basename fallback that
/// the TUI applies when constructing `TabMembership::Orchestration` and
/// when labelling the `Tab::Orchestration` record. Empty / whitespace
/// config names — produced by `#[serde(default)]` on `OrchestrationConfig::name`
/// or by the user not writing a `name = ...` line — resolve to the
/// basename of `dir`; falls back to the path's `display()` form when the
/// dir has no basename (e.g. `/`).
///
/// Centralized so the TUI's tab construction site, the TUI's hydration
/// site, and the daemon's `handle_delegate` lookup all agree on the
/// resolved-name string. Without this single-source contract, an
/// unnamed orchestration's TabMembership carries the basename but the
/// daemon's freshly-loaded config still has `name = ""`, and
/// `handle_delegate`'s `orch.name == orchestration_name` lookup
/// misses — silently dropping per-role `prompt_template` wrapping
/// (round-10 reviewer #1).
pub fn resolve_orchestration_name(config_name: &str, dir: &Path) -> String {
    if !config_name.is_empty() {
        return config_name.to_string();
    }
    dir.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| dir.display().to_string())
}

/// Issue #704: how [`default_orchestration`] arrived at its answer, so a caller
/// can say what was chosen and — when the choice was IMPLICIT — what else was on
/// the table.
///
/// The distinction that matters is between the two silent variants and the three
/// loud ones. `Declared` and `OnlyCandidate` are choices nobody could be
/// surprised by; the rest are cases where the file does not say what it means and
/// the resolver picked for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DefaultOrchestrationReason {
    /// Exactly one role-bearing block carries `default = true`. Nothing implicit.
    Declared,
    /// Only one role-bearing orchestration is defined, so there was nothing to
    /// choose between. Also not implicit — it is the only answer there is.
    OnlyCandidate,
    /// Several role-bearing orchestrations are defined and none declared itself
    /// the default, so the FIRST IN FILE ORDER won. This is the case #704 exists
    /// to make visible: reordering the file silently changes it.
    FirstInFile,
    /// More than one role-bearing block declares `default = true`; the first of
    /// them won. `validate` rejects this, but the resolver still has to answer.
    MultipleDeclared,
    /// A block declares `default = true` but defines no roles, so it cannot be
    /// spawned and the implicit rule applied instead. Worth its own variant
    /// because the user DID declare a default and did not get it.
    DeclaredIsRoleless {
        /// The resolved name of the roleless block that made the declaration.
        declared: String,
    },
}

impl DefaultOrchestrationReason {
    /// Was the choice made FOR the user rather than BY them?
    pub fn is_implicit(&self) -> bool {
        !matches!(self, Self::Declared | Self::OnlyCandidate)
    }
}

/// Issue #704: the one answer to "which orchestration does a run open when the
/// caller named none", together with why.
///
/// Borrows the chosen block out of the config rather than cloning it, so a caller
/// that only wants the diagnostic pays nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultOrchestration<'a> {
    /// The chosen orchestration's own config.
    pub config: &'a OrchestrationConfig,
    /// Its index in [`ProjectConfig::orchestrations`].
    ///
    /// Carried because NAME is not an identity here: duplicate orchestration
    /// names are only a validation warning, so a caller matching the chosen one
    /// by name would mark every namesake as the default.
    pub index: usize,
    /// Its resolved name (the cwd-basename fallback already applied).
    pub name: String,
    /// Why this one.
    pub reason: DefaultOrchestrationReason,
    /// Every OTHER role-bearing candidate, resolved, in file order. Empty when
    /// this was the only one.
    pub others: Vec<String>,
}

impl DefaultOrchestration<'_> {
    /// The message to show when the choice was implicit, naming what was chosen
    /// AND what else exists — `None` when the config already said what it meant.
    ///
    /// One string rather than structured fields because every consumer renders it
    /// verbatim into a different medium (a dispatch reply written into the
    /// caller's pane, the `--list-targets` listing, the daemon log), and a
    /// diagnostic that reads differently in each of them is a diagnostic nobody
    /// can grep for.
    pub fn diagnostic(&self) -> Option<String> {
        let others = self.others.join(", ");
        match &self.reason {
            DefaultOrchestrationReason::Declared | DefaultOrchestrationReason::OnlyCandidate => {
                None
            }
            DefaultOrchestrationReason::FirstInFile => Some(format!(
                "no orchestration in .dot-agent-deck.toml declares `default = true`, so '{}' was \
                 chosen because it comes first in the file; {} also defined here. Add \
                 `default = true` to the block you want, or name one with \
                 `--orchestration '<name>'`.",
                self.name, others
            )),
            DefaultOrchestrationReason::MultipleDeclared => Some(format!(
                "more than one orchestration in .dot-agent-deck.toml declares \
                 `default = true`, so '{}' was chosen because it declares it first; {} also \
                 defined here. Leave the declaration on exactly one block.",
                self.name, others
            )),
            DefaultOrchestrationReason::DeclaredIsRoleless { declared } => Some(format!(
                "orchestration '{declared}' declares `default = true` but defines no roles, so \
                 it cannot be spawned; '{}' was chosen instead. Give '{declared}' roles, or move \
                 the declaration to the block you want.",
                self.name
            )),
        }
    }
}

/// Issue #704: THE rule for "which orchestration does a run open when the caller
/// named none". Both paths that ask the question resolve through this function.
///
/// They did not always. `dispatch`'s bare `--orchestration=` form took the first
/// **role-bearing** block, while `decide_target` — the SCHEDULED-TASK path — took
/// the first **entry** and fell through to a single-agent card if that entry
/// happened to be roleless. So a bare dispatch and a scheduled task
/// rooted at the same repo could open different things, and in the roleless-slot-0
/// case the scheduler opened no orchestration at all while `--list-targets` was
/// still offering one. Two rules for one question is a bug whatever either rule
/// says; this is the single rule:
///
/// 1. Only **role-bearing** blocks are candidates — a roleless one cannot be
///    spawned, so offering it is offering a target that fails.
/// 2. A candidate that declares `default = true` wins, wherever it sits in the
///    file. Several declaring it → the first of those, and `validate` rejects the
///    config.
/// 3. Otherwise the first candidate in file order wins — the historical rule,
///    kept so a config that declares nothing behaves as it always did.
///
/// `None` means the dir defines no spawnable orchestration at all, which is the
/// caller's cue to fall back to a single agent.
///
/// `dir` only resolves an unnamed block's name to its cwd-basename, matching the
/// TUI/daemon naming contract ([`resolve_orchestration_name`]).
pub fn default_orchestration<'a>(
    config: &'a ProjectConfig,
    dir: &Path,
) -> Option<DefaultOrchestration<'a>> {
    let candidates: Vec<(usize, &'a OrchestrationConfig)> = config
        .orchestrations
        .iter()
        .enumerate()
        .filter(|(_, o)| !o.roles.is_empty())
        .collect();
    if candidates.is_empty() {
        return None;
    }

    let declared: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, (_, o))| o.default)
        .map(|(i, _)| i)
        .collect();

    let (chosen, reason) = match declared.as_slice() {
        [only] => (*only, DefaultOrchestrationReason::Declared),
        [first, ..] => (*first, DefaultOrchestrationReason::MultipleDeclared),
        // Nothing SPAWNABLE declared it. A roleless block may still have, and
        // saying so is more useful than reporting the positional fallback as if
        // the user had asked for nothing — they asked, and were overruled by
        // their own config.
        [] => {
            let roleless_declarant = config
                .orchestrations
                .iter()
                .find(|o| o.default && o.roles.is_empty())
                .map(|o| resolve_orchestration_name(&o.name, dir));
            match roleless_declarant {
                Some(declared) => (
                    0,
                    DefaultOrchestrationReason::DeclaredIsRoleless { declared },
                ),
                None if candidates.len() == 1 => (0, DefaultOrchestrationReason::OnlyCandidate),
                None => (0, DefaultOrchestrationReason::FirstInFile),
            }
        }
    };

    let (index, config_of_chosen) = candidates[chosen];
    Some(DefaultOrchestration {
        config: config_of_chosen,
        index,
        name: resolve_orchestration_name(&config_of_chosen.name, dir),
        reason,
        others: candidates
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != chosen)
            .map(|(_, (_, o))| resolve_orchestration_name(&o.name, dir))
            .collect(),
    })
}

/// The project file `contents`, of the project in `dir`. Every reader of one
/// comes through here, so an orchestration without a name is called after its
/// project's folder everywhere, and a lookup by name finds what a client
/// opened.
pub(crate) fn parse_project_config(
    contents: &str,
    dir: &Path,
) -> Result<ProjectConfig, toml::de::Error> {
    let mut config: ProjectConfig = toml::from_str(contents)?;
    for orch in &mut config.orchestrations {
        if orch.name.is_empty() {
            orch.name = resolve_orchestration_name(&orch.name, dir);
        }
    }
    Ok(config)
}

pub fn load_project_config(dir: &Path) -> Result<Option<ProjectConfig>, ProjectConfigError> {
    let path = dir.join(CONFIG_FILE_NAME);
    match std::fs::read_to_string(&path) {
        Ok(contents) => parse_project_config(&contents, dir)
            .map(Some)
            .map_err(|source| ProjectConfigError::Parse {
                path: path.display().to_string(),
                source,
            }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(ProjectConfigError::Io {
            path: path.display().to_string(),
            source,
        }),
    }
}

#[cfg(test)]
mod tests {

    /// Issue #523 review (Qodo, PR #1388): a live orchestration rebuilt from
    /// the daemon's memberships is seated where the DAEMON registered its
    /// orchestrator, which can differ from what the config would seat (a
    /// restored tab honouring a saved cursor, PRD #89 F3). The config's rule
    /// is only the fallback for memberships that flag nothing in range.
    #[test]
    fn live_orchestrator_seat_follows_the_daemons_memberships() {
        let role = |name: &str, start: bool| OrchestrationRoleConfig {
            agent: None,
            name: name.to_string(),
            command: "cat".to_string(),
            start,
            description: None,
            prompt_template: None,
            clear: true,
            size: None,
        };
        let config = OrchestrationConfig {
            name: "team".to_string(),
            default: false,
            on_demand: false,
            branches: Default::default(),
            roles: vec![role("orchestrator", true), role("coder", false)],
        };
        assert_eq!(
            config.live_orchestrator_seat([1]),
            1,
            "the daemon seated `coder`"
        );
        assert_eq!(
            config.live_orchestrator_seat([]),
            0,
            "nothing flagged: the config's rule"
        );
        assert_eq!(
            config.live_orchestrator_seat([7]),
            0,
            "out of range: the config's rule"
        );
    }

    use super::*;
    use spec::spec;

    // --- Issue #704: which orchestration a run opens when none was named ---

    fn parse(toml: &str) -> ProjectConfig {
        toml::from_str(toml).expect("parse project config")
    }

    /// A role-bearing orchestration, `n` roles, optionally declaring the default.
    fn orch_toml(name: &str, declares_default: bool) -> String {
        let flag = if declares_default {
            "default = true\n"
        } else {
            ""
        };
        format!(
            "[[orchestrations]]\nname = \"{name}\"\n{flag}\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
             [[orchestrations.roles]]\nname = \"worker\"\ncommand = \"sh\"\n\n"
        )
    }

    #[test]
    fn default_orchestration_none_when_nothing_is_spawnable() {
        let dir = Path::new("/tmp/x");
        assert!(default_orchestration(&parse("[[modes]]\nname = \"dev\"\n"), dir).is_none());
        // A roleless block is not a candidate: the spawn skips it, so offering it
        // would offer a target that cannot start.
        assert!(
            default_orchestration(
                &parse("[[orchestrations]]\nname = \"placeholder\"\nroles = []\n"),
                dir
            )
            .is_none()
        );
    }

    #[test]
    fn default_orchestration_single_candidate_is_not_an_implicit_choice() {
        let dir = Path::new("/tmp/x");
        let cfg = parse(&orch_toml("solo", false));
        let chosen = default_orchestration(&cfg, dir).expect("one candidate");
        assert_eq!(chosen.name, "solo");
        assert_eq!(chosen.reason, DefaultOrchestrationReason::OnlyCandidate);
        assert!(chosen.others.is_empty());
        assert!(
            !chosen.reason.is_implicit(),
            "with one candidate there was nothing to choose between, so there is nothing to warn \
             about — a diagnostic here would fire on every single-orchestration repo"
        );
        assert_eq!(chosen.diagnostic(), None);
    }

    #[test]
    fn default_orchestration_declared_wins_from_any_position() {
        let dir = Path::new("/tmp/x");
        let cfg = parse(&format!(
            "{}{}{}",
            orch_toml("first", false),
            orch_toml("middle", false),
            orch_toml("last", true),
        ));
        let chosen = default_orchestration(&cfg, dir).expect("a candidate");
        assert_eq!(
            chosen.name, "last",
            "the declaration must beat file order — that is the entire point of it"
        );
        assert_eq!(chosen.reason, DefaultOrchestrationReason::Declared);
        assert_eq!(chosen.others, vec!["first", "middle"]);
        assert_eq!(
            chosen.diagnostic(),
            None,
            "a declared choice is not implicit"
        );
    }

    #[test]
    fn default_orchestration_falls_back_to_file_order_and_says_so() {
        let dir = Path::new("/tmp/x");
        let cfg = parse(&format!(
            "{}{}",
            orch_toml("mixed", false),
            orch_toml("gpt", false)
        ));
        let chosen = default_orchestration(&cfg, dir).expect("a candidate");
        assert_eq!(chosen.name, "mixed");
        assert_eq!(chosen.reason, DefaultOrchestrationReason::FirstInFile);
        assert!(chosen.reason.is_implicit());
        let note = chosen
            .diagnostic()
            .expect("an implicit choice must be reported");
        assert!(
            note.contains("'mixed'") && note.contains("gpt"),
            "the diagnostic must name BOTH what was chosen and what else exists — naming only \
             the winner leaves the reader unable to tell there was a choice: {note}"
        );
        assert!(
            note.contains("default = true"),
            "and it must name the fix, not just the situation: {note}"
        );
    }

    /// A config that declares the default twice still has to resolve to exactly
    /// one thing — `validate` rejects it, but a daemon mid-fire cannot.
    #[test]
    fn default_orchestration_multiple_declarations_take_the_first_and_report_it() {
        let dir = Path::new("/tmp/x");
        let cfg = parse(&format!("{}{}", orch_toml("a", true), orch_toml("b", true)));
        let chosen = default_orchestration(&cfg, dir).expect("a candidate");
        assert_eq!(chosen.name, "a");
        assert_eq!(chosen.reason, DefaultOrchestrationReason::MultipleDeclared);
        let note = chosen
            .diagnostic()
            .expect("an ambiguous declaration must be reported");
        assert!(
            note.contains("more than one") && note.contains("'a'"),
            "{note}"
        );
    }

    /// The user DID declare a default and did not get it. Saying "chose the first
    /// one" without mentioning that is technically true and useless.
    #[test]
    fn default_orchestration_roleless_declaration_is_reported_by_name() {
        let dir = Path::new("/tmp/x");
        let cfg = parse(&format!(
            "[[orchestrations]]\nname = \"placeholder\"\ndefault = true\nroles = []\n\n{}",
            orch_toml("real", false)
        ));
        let chosen = default_orchestration(&cfg, dir).expect("the role-bearing block");
        assert_eq!(chosen.name, "real");
        assert_eq!(
            chosen.reason,
            DefaultOrchestrationReason::DeclaredIsRoleless {
                declared: "placeholder".to_string()
            }
        );
        let note = chosen
            .diagnostic()
            .expect("a declaration that did nothing must be reported");
        assert!(
            note.contains("placeholder") && note.contains("no roles") && note.contains("'real'"),
            "{note}"
        );
    }

    /// An unnamed block is reported under the name it will actually spawn as, so
    /// the name in the diagnostic is one the user can pass to `--orchestration`.
    #[test]
    fn default_orchestration_resolves_an_unnamed_block_to_the_dir_basename() {
        let cfg = parse(
            "[[orchestrations]]\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n",
        );
        let chosen =
            default_orchestration(&cfg, Path::new("/home/u/morning-digest")).expect("a candidate");
        assert_eq!(chosen.name, "morning-digest");
    }

    // --- Issue #705: `extends`, so variants share one workflow ---

    /// A base with everything a real orchestration carries, so the inheritance
    /// tests exercise more than `command`.
    const BASE: &str = "\
[[orchestrations]]
name = \"mixed\"
default = true

[[orchestrations.roles]]
name = \"orchestrator\"
command = \"claude\"
start = true
prompt_template = \"You coordinate.\"

[[orchestrations.roles]]
name = \"coder\"
command = \"claude\"
description = \"Implements\"
prompt_template = \"Implement it.\"

[[orchestrations.roles]]
name = \"release\"
command = \"claude\"
description = \"Ships\"
clear = false

";

    #[test]
    fn extends_inherits_every_role_and_field_the_child_does_not_restate() {
        let cfg = parse(&format!(
            "{BASE}[[orchestrations]]\nname = \"gpt\"\nextends = \"mixed\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"opencode\"\n\n\
             [[orchestrations.roles]]\nname = \"coder\"\ncommand = \"opencode\"\n"
        ));
        let child = &cfg.orchestrations[1];
        assert_eq!(child.name, "gpt");
        assert_eq!(
            child.roles.len(),
            3,
            "the un-patched `release` role must come along — inheriting only what you restate \
             would make every variant a full copy again"
        );

        let orchestrator = &child.roles[0];
        assert_eq!(orchestrator.command, "opencode", "the patch wins");
        assert_eq!(
            orchestrator.prompt_template.as_deref(),
            Some("You coordinate."),
            "the workflow is what the child is inheriting — restating it is the duplication this \
             mechanism exists to remove"
        );
        assert!(orchestrator.start, "a bool the child never mentioned");

        assert_eq!(
            child.roles[2].command, "claude",
            "untouched role, parent's command"
        );
        assert!(
            !child.roles[2].clear,
            "`clear = false` must survive inheritance — its own default is TRUE, so an inherited \
             false is exactly the value a naive merge loses"
        );

        // And the parent is untouched by having been extended.
        assert_eq!(cfg.orchestrations[0].roles[0].command, "claude");
        assert!(cfg.orchestrations[0].default);
        assert!(!child.default, "`default` is per-block, never inherited");
    }

    /// Issue #308's `agent` key must survive inheritance — and be overridable.
    ///
    /// This is the merge hazard between #308 and this PR, not a hypothetical:
    /// `OrchestrationRoleConfig` is the RESOLVED type and no longer derives
    /// `Deserialize`, so `RawRole` is the only place a role is parsed. A
    /// `RawRole` without an `agent` field compiles, parses every existing config
    /// without complaint, and silently drops every `agent = "codex"` in
    /// existence — putting the badge back to "No agent" with nothing failing.
    #[test]
    fn extends_carries_the_declared_agent_and_lets_a_patch_repoint_it() {
        let base = "\
[[orchestrations]]
name = \"base\"

[[orchestrations.roles]]
name = \"orchestrator\"
command = \"devbox run agent-orchestrator\"
agent = \"codex\"
start = true

[[orchestrations.roles]]
name = \"coder\"
command = \"devbox run agent-coder\"
agent = \"claude\"

";
        // Parsed at all, on a plain orchestration.
        let plain = parse(base);
        assert_eq!(
            plain.orchestrations[0].roles[0].agent.as_deref(),
            Some("codex"),
            "the raw parse layer must carry `agent`, or #308 is silently undone for every config"
        );

        let cfg = parse(&format!(
            "{base}[[orchestrations]]\nname = \"variant\"\nextends = \"base\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"devbox run oc-big\"\nagent = \"opencode\"\n\n\
             [[orchestrations.roles]]\nname = \"coder\"\ncommand = \"devbox run agent-coder-oc\"\n"
        ));
        let variant = &cfg.orchestrations[1];
        assert_eq!(
            variant.roles[0].agent.as_deref(),
            Some("opencode"),
            "a patch that repoints `command` at another launcher must be able to repoint `agent` \
             with it — otherwise the variant claims to run the parent's agent"
        );
        assert_eq!(
            variant.roles[1].agent.as_deref(),
            Some("claude"),
            "and a patch that leaves `agent` alone inherits it, like every other field"
        );
        // The resolution helper #308 added must work off the inherited value.
        assert_eq!(
            variant.roles[1].declared_agent_type(),
            plain.orchestrations[0].roles[1].declared_agent_type(),
            "an inherited declaration must resolve identically to the one it came from"
        );
    }

    /// Scenario: A project file gives one role an image and a size, and a second team extends it with another image for that role and one for a role that had none. Each role has the image of its own team beside the size it inherits, and a file without images has none.
    #[spec("substrate/sizes/012")]
    #[test]
    fn sizes_012_a_role_names_its_image_and_a_patch_another() {
        let cfg = parse(
            "[[orchestrations]]\nname = \"a\"\n[[orchestrations.roles]]\nname = \"lead\"\n\
             command = \"claude\"\nstart = true\n[[orchestrations.roles]]\nname = \"coder\"\n\
             command = \"codex\"\nimage = \"one@sha256:1\"\nsize = { cpu = 2 }\n\
             [[orchestrations]]\nname = \"b\"\nextends = \"a\"\n[[orchestrations.roles]]\n\
             name = \"coder\"\nimage = \"two@sha256:2\"\n[[orchestrations.roles]]\n\
             name = \"lead\"\nimage = \"three@sha256:3\"\n",
        );
        let of = |team: usize, role: usize| {
            let size = cfg.orchestrations[team].roles[role].size.clone();
            size.map(|size| (size.image.unwrap_or_default(), size.cpu.unwrap_or_default()))
        };
        let pair = |image: &str, cpu: &str| Some((image.to_string(), cpu.to_string()));
        assert_eq!(of(0, 0), None);
        assert_eq!(of(0, 1), pair("one@sha256:1", "2"));
        assert_eq!(of(1, 0), pair("three@sha256:3", ""));
        assert_eq!(of(1, 1), pair("two@sha256:2", "2"));
        let said = crate::config_validation::validate_config(&cfg);
        assert!(
            said.iter().any(|issue| issue
                .message
                .contains("'coder' has an image that is not one")),
            "{said:?}"
        );
    }

    /// Role ORDER is the parent's, because a role's index is what the tab layout
    /// and the delegate path key panes on.
    #[test]
    fn extends_keeps_the_parent_role_order_regardless_of_patch_order() {
        let cfg = parse(&format!(
            "{BASE}[[orchestrations]]\nname = \"gpt\"\nextends = \"mixed\"\n\n\
             [[orchestrations.roles]]\nname = \"release\"\ncommand = \"oc-release\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"opencode\"\n"
        ));
        assert_eq!(
            cfg.orchestrations[1]
                .roles
                .iter()
                .map(|r| (r.name.as_str(), r.command.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("orchestrator", "opencode"),
                ("coder", "claude"),
                ("release", "oc-release")
            ]
        );
    }

    /// A patch naming a role the parent lacks ADDS it — that is how a variant
    /// grows a role — and such a role must bring its own command.
    #[test]
    fn a_patch_for_an_unknown_role_appends_it_and_must_carry_a_command() {
        let cfg = parse(&format!(
            "{BASE}[[orchestrations]]\nname = \"plus\"\nextends = \"mixed\"\n\n\
             [[orchestrations.roles]]\nname = \"auditor\"\ncommand = \"opencode\"\n"
        ));
        let roles = &cfg.orchestrations[1].roles;
        assert_eq!(roles.len(), 4);
        assert_eq!(roles[3].name, "auditor");
        assert!(roles[3].clear, "a brand-new role takes the field defaults");

        let err = toml::from_str::<ProjectConfig>(&format!(
            "{BASE}[[orchestrations]]\nname = \"plus\"\nextends = \"mixed\"\n\n\
             [[orchestrations.roles]]\nname = \"typoed-codre\"\n"
        ))
        .expect_err("a role that inherits nothing must state its command");
        assert!(
            err.to_string().contains("typoed-codre") && err.to_string().contains("`command`"),
            "the error must name the role, because the likely cause is a misspelled patch \
             target: {err}"
        );
    }

    /// `command` stays required on an ordinary (non-extending) orchestration —
    /// making it `Option` at the parse layer must not quietly relax that.
    #[test]
    fn a_role_in_a_plain_orchestration_still_requires_a_command() {
        let err = toml::from_str::<ProjectConfig>(
            "[[orchestrations]]\nname = \"solo\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\nstart = true\n",
        )
        .expect_err("no parent means nothing to inherit from");
        assert!(err.to_string().contains("`command`"), "{err}");
    }

    #[test]
    fn extends_chains_resolve_through_the_middle_link() {
        let cfg = parse(&format!(
            "{BASE}[[orchestrations]]\nname = \"gpt\"\nextends = \"mixed\"\n\n\
             [[orchestrations.roles]]\nname = \"coder\"\ncommand = \"opencode\"\n\n\
             [[orchestrations]]\nname = \"gpt-mini\"\nextends = \"gpt\"\n\n\
             [[orchestrations.roles]]\nname = \"release\"\ncommand = \"oc-mini\"\n"
        ));
        let grandchild = &cfg.orchestrations[2];
        assert_eq!(
            grandchild.roles[0].command, "claude",
            "from the grandparent"
        );
        assert_eq!(grandchild.roles[1].command, "opencode", "from the parent");
        assert_eq!(grandchild.roles[2].command, "oc-mini", "its own");
    }

    /// A parent DEFINED BELOW its child still resolves — resolution is by name,
    /// not by position, so the file can be ordered for reading.
    #[test]
    fn extends_resolves_a_parent_defined_later_in_the_file() {
        let cfg = parse(&format!(
            "[[orchestrations]]\nname = \"gpt\"\nextends = \"mixed\"\n\n\
             [[orchestrations.roles]]\nname = \"coder\"\ncommand = \"opencode\"\n\n{BASE}"
        ));
        assert_eq!(cfg.orchestrations[0].roles.len(), 3);
        assert_eq!(cfg.orchestrations[0].roles[1].command, "opencode");
    }

    #[test]
    fn extends_naming_an_undefined_parent_is_a_parse_error_listing_what_exists() {
        let err = toml::from_str::<ProjectConfig>(&format!(
            "{BASE}[[orchestrations]]\nname = \"gpt\"\nextends = \"mixd\"\n"
        ))
        .expect_err("a typo'd parent must not resolve to an empty orchestration");
        let msg = err.to_string();
        assert!(
            msg.contains("'gpt'") && msg.contains("mixd") && msg.contains("mixed"),
            "the error must name the child, the missing parent AND what IS defined — otherwise \
             the symptom is 'must have at least 2 roles' in a file that plainly has six: {msg}"
        );
    }

    /// An unnamed block's name is `""` at resolution time, so an empty `extends`
    /// would quietly adopt it as a parent — contradicting the rule that a block
    /// with no `name` cannot be one.
    #[test]
    fn an_empty_extends_is_refused_rather_than_matching_an_unnamed_block() {
        let err = toml::from_str::<ProjectConfig>(
            "[[orchestrations]]\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
             [[orchestrations]]\nname = \"child\"\nextends = \"\"\n",
        )
        .expect_err("an empty extends must not resolve to the unnamed block above it");
        assert!(
            err.to_string().contains("empty `extends`") && err.to_string().contains("child"),
            "{err}"
        );
    }

    /// Duplicate orchestration names are only a validation WARNING, so a file can
    /// legally carry two blocks with one name. Inheriting from "whichever came
    /// first" would then silently decide which agents a variant launches.
    #[test]
    fn extends_naming_a_duplicated_orchestration_is_refused_as_ambiguous() {
        let err = toml::from_str::<ProjectConfig>(&format!(
            "{BASE}[[orchestrations]]\nname = \"mixed\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"other\"\nstart = true\n\n\
             [[orchestrations]]\nname = \"child\"\nextends = \"mixed\"\n\n\
             [[orchestrations.roles]]\nname = \"coder\"\ncommand = \"opencode\"\n"
        ))
        .expect_err("an ambiguous parent must not resolve to the first namesake");
        let msg = err.to_string();
        assert!(
            msg.contains("'child'") && msg.contains("more than one") && msg.contains("mixed"),
            "the error must name the child and say WHY the parent is unusable, since the file \
             looks perfectly well-formed: {msg}"
        );
    }

    /// The same duplication must not make two entries look like the default.
    #[test]
    fn a_duplicated_name_does_not_spread_the_default_across_namesakes() {
        let cfg = parse(&format!(
            "{}{}",
            orch_toml("twin", true),
            orch_toml("twin", false)
        ));
        let chosen = default_orchestration(&cfg, Path::new("/tmp/x")).expect("a candidate");
        assert_eq!(chosen.index, 0, "the DECLARING block is the chosen one");
        assert_eq!(
            chosen.others,
            vec!["twin"],
            "its namesake is another candidate, not the same one"
        );
    }

    #[test]
    fn an_extends_cycle_is_refused_rather_than_recursed_into() {
        for toml in [
            "[[orchestrations]]\nname = \"a\"\nextends = \"a\"\n",
            "[[orchestrations]]\nname = \"a\"\nextends = \"b\"\n\n\
             [[orchestrations]]\nname = \"b\"\nextends = \"c\"\n\n\
             [[orchestrations]]\nname = \"c\"\nextends = \"a\"\n",
        ] {
            let err = toml::from_str::<ProjectConfig>(toml).expect_err("a cycle must be refused");
            assert!(err.to_string().contains("cycle"), "{err}");
        }
    }

    /// Everything that parsed before this layer existed must still parse the
    /// same way — the mechanism is opt-in per block.
    #[test]
    fn a_config_with_no_extends_is_unchanged_by_the_resolver() {
        let cfg = parse(BASE);
        assert_eq!(cfg.orchestrations.len(), 1);
        assert_eq!(cfg.orchestrations[0].roles.len(), 3);
        assert_eq!(cfg.orchestrations[0].roles[0].command, "claude");
        assert!(cfg.orchestrations[0].roles[0].start);
        assert!(!cfg.orchestrations[0].roles[2].clear);
        assert!(
            cfg.orchestrations[0].roles[1].clear,
            "`clear` still defaults to true when nobody says otherwise"
        );
    }

    #[test]
    fn default_flag_defaults_to_false_when_absent() {
        let cfg = parse(&orch_toml("plain", false));
        assert!(
            !cfg.orchestrations[0].default,
            "every config written before the flag existed must keep parsing unchanged"
        );
    }

    /// Issue #3013: a project config that still declares entries for the
    /// removed agent cards loads as if they were not there, whatever they
    /// hold, and the rest of the file is read.
    #[test]
    fn a_config_that_still_declares_agent_cards_loads() {
        let dir = crate::test_temp::tempdir().unwrap();
        let rest = r#"
[[orchestrations]]
name = "team"
[[orchestrations.roles]]
name = "lead"
command = "claude"
start = true
"#;
        let load = |cards: &str| {
            std::fs::write(
                dir.path().join(".dot-agent-deck.toml"),
                format!("{cards}{rest}"),
            )
            .unwrap();
            load_project_config(dir.path())
                .unwrap_or_else(|e| panic!("refused: {e}\n{cards}"))
                .expect("the file is there")
        };
        let without = load("");
        assert_eq!(without.orchestrations.len(), 1);
        for cards in [
            "[catalog]\nremove = [\"merge\"]\n[[catalog.fields]]\nname = \"risk\"\ndescription = \"d\"\ntype = \"text\"\n[[catalog.actions]]\nname = \"ship\"\ndescription = \"d\"\nprompt = \"Ship it.\"\n",
            "catalog = \"not a table\"\n",
            "[agent_cards]\nenabled = true\n",
        ] {
            assert_eq!(
                format!("{:?}", load(cards)),
                format!("{without:?}"),
                "{cards}"
            );
        }
    }

    #[test]
    fn parse_full_orchestration_config() {
        let toml = r#"
[[orchestrations]]
name = "code-review"

[[orchestrations.roles]]
name = "orchestrator"
command = "claude"
start = true
prompt_template = "You coordinate the team."

[[orchestrations.roles]]
name = "coder"
command = "claude --model sonnet"
description = "Implements code changes"
prompt_template = "Always run cargo test before finishing."
clear = false
"#;
        let config: ProjectConfig = toml::from_str(toml).unwrap();
        assert_eq!(config.orchestrations.len(), 1);
        let orch = &config.orchestrations[0];
        assert_eq!(orch.name, "code-review");
        assert_eq!(orch.roles.len(), 2);
        assert_eq!(orch.roles[0].name, "orchestrator");
        assert_eq!(orch.roles[0].command, "claude");
        assert!(orch.roles[0].start);
        assert_eq!(
            orch.roles[0].prompt_template.as_deref(),
            Some("You coordinate the team.")
        );
        assert!(orch.roles[0].description.is_none());
        assert!(orch.roles[0].clear); // default true
        assert_eq!(orch.roles[1].name, "coder");
        assert!(!orch.roles[1].start);
        assert_eq!(
            orch.roles[1].description.as_deref(),
            Some("Implements code changes")
        );
        assert!(!orch.roles[1].clear); // explicitly false
    }

    #[test]
    fn legacy_modes_block_is_ignored_alongside_orchestrations() {
        let toml = r#"
[[modes]]
name = "dev"

[[modes.panes]]
command = "echo hi"

[[orchestrations]]
name = "review"

[[orchestrations.roles]]
name = "writer"
command = "claude"
start = true

[[orchestrations.roles]]
name = "reviewer"
command = "claude"
"#;
        let config: ProjectConfig = toml::from_str(toml).unwrap();
        assert!(
            config.legacy_modes_declared,
            "a leftover [[modes]] block must be recorded so the TUI and validate can warn"
        );
        assert_eq!(
            config.orchestrations.len(),
            1,
            "issue #1199: the ignored [[modes]] block must not cost the file its orchestrations"
        );
        assert_eq!(config.orchestrations[0].name, "review");
    }

    #[test]
    fn orchestration_clear_defaults_to_true() {
        let toml = r#"
[[orchestrations]]
name = "test"

[[orchestrations.roles]]
name = "a"
command = "claude"
start = true
"#;
        let config: ProjectConfig = toml::from_str(toml).unwrap();
        assert!(config.orchestrations[0].roles[0].clear);
    }

    #[test]
    fn orchestration_description_defaults_to_none() {
        let toml = r#"
[[orchestrations]]
name = "test"

[[orchestrations.roles]]
name = "a"
command = "claude"
start = true
"#;
        let config: ProjectConfig = toml::from_str(toml).unwrap();
        assert!(config.orchestrations[0].roles[0].description.is_none());
    }

    #[test]
    fn orchestration_prompt_template_defaults_to_none() {
        let toml = r#"
[[orchestrations]]
name = "test"

[[orchestrations.roles]]
name = "a"
command = "claude"
start = true
"#;
        let config: ProjectConfig = toml::from_str(toml).unwrap();
        assert!(config.orchestrations[0].roles[0].prompt_template.is_none());
    }

    // ------------------------------------------------------------
    // PRD #111: synthesize_from_bucket_metadata
    // ------------------------------------------------------------

    #[test]
    fn synthesize_uses_provided_orchestration_name() {
        let slots = vec![SynthesisRoleSlot {
            role_index: 0,
            role_name: "orchestrator".into(),
            is_start_role: true,
        }];
        let cfg = OrchestrationConfig::synthesize_from_bucket_metadata("code-review", &slots);
        assert_eq!(cfg.name, "code-review");
    }

    #[test]
    fn synthesize_role_count_matches_max_index_plus_one() {
        // role_index 2 → roles.len() must be 3 so the open-tab length
        // check passes even when role 1 is a dead slot.
        let slots = vec![
            SynthesisRoleSlot {
                role_index: 0,
                role_name: "orchestrator".into(),
                is_start_role: true,
            },
            SynthesisRoleSlot {
                role_index: 2,
                role_name: "reviewer".into(),
                is_start_role: false,
            },
        ];
        let cfg = OrchestrationConfig::synthesize_from_bucket_metadata("review", &slots);
        assert_eq!(cfg.roles.len(), 3);
        assert_eq!(cfg.roles[0].name, "orchestrator");
        // Missing slot at index 1 → placeholder name.
        assert_eq!(cfg.roles[1].name, "role-1");
        assert_eq!(cfg.roles[2].name, "reviewer");
    }

    #[test]
    fn synthesize_marks_start_role_from_metadata() {
        let slots = vec![
            SynthesisRoleSlot {
                role_index: 0,
                role_name: "worker".into(),
                is_start_role: false,
            },
            SynthesisRoleSlot {
                role_index: 1,
                role_name: "orchestrator".into(),
                is_start_role: true,
            },
        ];
        let cfg = OrchestrationConfig::synthesize_from_bucket_metadata("o", &slots);
        assert!(!cfg.roles[0].start);
        assert!(cfg.roles[1].start);
        // `roles.iter().position(|r| r.start)` should resolve to 1.
        assert_eq!(cfg.roles.iter().position(|r| r.start), Some(1));
    }

    #[test]
    fn synthesize_leaves_display_fields_at_defaults() {
        let slots = vec![SynthesisRoleSlot {
            role_index: 0,
            role_name: "orchestrator".into(),
            is_start_role: true,
        }];
        let cfg = OrchestrationConfig::synthesize_from_bucket_metadata("o", &slots);
        let role = &cfg.roles[0];
        assert_eq!(role.command, "");
        assert!(role.description.is_none());
        assert!(role.prompt_template.is_none());
        // `clear` default mirrors the toml loader's default (true).
        assert!(role.clear);
    }

    #[test]
    fn synthesize_handles_empty_role_name_via_placeholder() {
        // Older daemons predating the inline role_name field may emit an
        // empty role_name; synthesize must still produce a usable label.
        let slots = vec![SynthesisRoleSlot {
            role_index: 0,
            role_name: String::new(),
            is_start_role: true,
        }];
        let cfg = OrchestrationConfig::synthesize_from_bucket_metadata("o", &slots);
        assert_eq!(cfg.roles[0].name, "role-0");
        assert!(cfg.roles[0].start);
    }

    #[test]
    fn synthesize_empty_slots_yields_empty_roles() {
        let cfg = OrchestrationConfig::synthesize_from_bucket_metadata("o", &[]);
        assert!(cfg.roles.is_empty());
        assert_eq!(cfg.name, "o");
    }

    // Defense in depth: a pathological role_index that slips past
    // the wire-boundary validators must NOT size a giant placeholder vec
    // (`usize::MAX + 1` panics in debug; a billion-element vec OOMs). The clamp
    // bounds role_count and the bounds-checked slot loop skips the over-cap
    // index without panicking.
    #[test]
    fn synthesize_clamps_pathological_role_index() {
        let slots = vec![SynthesisRoleSlot {
            role_index: usize::MAX,
            role_name: "rogue".into(),
            is_start_role: false,
        }];
        let cfg = OrchestrationConfig::synthesize_from_bucket_metadata("o", &slots);
        assert!(
            cfg.roles.len() <= crate::agent_pty::ORCHESTRATION_ROLE_INDEX_MAX + 1,
            "role_count must be clamped, got {}",
            cfg.roles.len()
        );
    }

    #[test]
    fn synthesize_first_wins_on_duplicate_role_index() {
        // PRD #111 reviewer S2: synthesis must agree with the
        // hydration loop's first-wins tie-break for duplicate
        // role_index. The daemon is not supposed to emit duplicates,
        // but if it does, the synthesised config's role.name and
        // role.start must come from the same slot whose pane survives
        // the hydration de-dup (`src/ui.rs::hydration`) — otherwise the
        // tab label and the live pane come from different bucket
        // entries.
        let slots = vec![
            SynthesisRoleSlot {
                role_index: 0,
                role_name: "first".into(),
                is_start_role: true,
            },
            SynthesisRoleSlot {
                role_index: 0,
                role_name: "second".into(),
                is_start_role: false,
            },
        ];
        let cfg = OrchestrationConfig::synthesize_from_bucket_metadata("o", &slots);
        assert_eq!(cfg.roles.len(), 1);
        assert_eq!(
            cfg.roles[0].name, "first",
            "first slot must win the role_name tie-break"
        );
        assert!(
            cfg.roles[0].start,
            "first slot must win the is_start_role tie-break"
        );
    }

    #[test]
    fn orchestration_role_start_defaults_to_false() {
        let toml = r#"
[[orchestrations]]
name = "test"

[[orchestrations.roles]]
name = "worker"
command = "claude"
"#;
        let config: ProjectConfig = toml::from_str(toml).unwrap();
        assert!(!config.orchestrations[0].roles[0].start);
    }

    /// Issue #1199: a config that declares only workspace modes still loads —
    /// warn and continue, never a parse error — and simply has nothing to open.
    #[test]
    fn legacy_modes_only_config_still_parses() {
        let toml = r#"
[[modes]]
name = "dev"

[[modes.panes]]
command = "echo hi"
"#;
        let config: ProjectConfig = toml::from_str(toml).unwrap();
        assert!(config.legacy_modes_declared);
        assert!(config.orchestrations.is_empty());
    }

    /// Issue #1199: the tolerance is for ANY `[[modes]]` shape, including ones the
    /// removed `ModeConfig` would have rejected — an invalid rule regex, a rule
    /// missing its required `pattern`, zero reactive panes, unknown keys. A block
    /// that used to be a validate error must not become a parse error now.
    #[test]
    fn legacy_modes_block_of_any_shape_is_tolerated() {
        let toml = r#"
[[modes]]
name = "broken"
reactive_panes = 0
not_a_real_key = [1, 2, 3]

[[modes.rules]]
pattern = 'kubectl\s+(unclosed'

[[modes.rules]]
watch = true

[[orchestrations]]
name = "kept"

[[orchestrations.roles]]
name = "a"
command = "claude"
start = true
"#;
        let config: ProjectConfig =
            toml::from_str(toml).expect("a legacy [[modes]] block must parse");
        assert!(config.legacy_modes_declared);
        assert_eq!(config.orchestrations.len(), 1);
        assert_eq!(config.orchestrations[0].name, "kept");
    }

    #[test]
    fn orchestrations_only_config_works() {
        let toml = r#"
[[orchestrations]]
name = "test"

[[orchestrations.roles]]
name = "a"
command = "claude"
start = true

[[orchestrations.roles]]
name = "b"
command = "claude"
"#;
        let config: ProjectConfig = toml::from_str(toml).unwrap();
        assert!(!config.legacy_modes_declared);
        assert_eq!(config.orchestrations.len(), 1);
    }

    // ---- Issue #308: the config-declared agent type -------------------------
    //
    // Pure-data tests over the parse + resolve path. The launch-shape and badge
    // consequences of what these resolve to belong to the PTY-registry tier
    // (`codex/spawn/009`–`012`); what is pinned here is the resolution contract
    // every one of those seams reads.

    fn role_of(toml_src: &str) -> OrchestrationRoleConfig {
        let config: ProjectConfig = toml::from_str(toml_src).expect("role config parses");
        config
            .orchestrations
            .into_iter()
            .next()
            .expect("one orchestration")
            .roles
            .into_iter()
            .next()
            .expect("one role")
    }

    fn role_with(agent_line: &str) -> OrchestrationRoleConfig {
        role_of(&format!(
            r#"
[[orchestrations]]
name = "declared"

[[orchestrations.roles]]
name = "worker"
command = "devbox run codex-big"
{agent_line}
"#
        ))
    }

    /// A declared name the registry knows resolves to that agent — for a role
    /// command (`devbox run codex-big`) that derives nothing at all, which is
    /// the entire reason the key exists.
    #[test]
    fn declared_role_agent_resolves_through_the_registry() {
        let role = role_with(r#"agent = "codex""#);
        assert_eq!(role.agent.as_deref(), Some("codex"));
        assert_eq!(role.declared_agent_type(), Some(AgentType::Codex));
        assert_eq!(
            role.resolved_agent_type(),
            Some(AgentType::Codex),
            "a launcher command derives nothing, so the declaration is the only answer"
        );
    }

    /// The compatibility case, and the one every config written before this key
    /// existed takes: no `agent` line at all behaves exactly as before —
    /// derivation from the command, and nothing else.
    #[test]
    fn a_role_without_the_key_is_unchanged() {
        let absent = role_with("");
        assert_eq!(absent.agent, None);
        assert_eq!(absent.declared_agent_type(), None);
        assert_eq!(
            absent.resolved_agent_type(),
            AgentType::from_command(Some("devbox run codex-big")),
            "with nothing declared the answer must be the derivation, verbatim"
        );

        let inferable = role_of(
            r#"
[[orchestrations]]
name = "plain"

[[orchestrations.roles]]
name = "worker"
command = "claude --model haiku"
"#,
        );
        assert_eq!(inferable.declared_agent_type(), None);
        assert_eq!(
            inferable.resolved_agent_type(),
            Some(AgentType::ClaudeCode),
            "an undeclared but inferable command still derives its type"
        );
    }

    /// An unrecognized name is a DECLARATION that resolves to the neutral
    /// `AgentType::None` — never a fallback to guessing from the command. Same
    /// rule `wrap --agent <typo>` applies, and the reason it matters is the
    /// second half: the declaration stands even when the command would have
    /// derived something, so a typo produces a visibly agent-less pane instead
    /// of a plausible wrong one.
    #[test]
    fn an_unrecognized_declared_name_never_guesses() {
        let role = role_with(r#"agent = "nonsense""#);
        assert_eq!(role.declared_agent_type(), Some(AgentType::None));
        assert_eq!(role.resolved_agent_type(), Some(AgentType::None));

        let over_inferable = role_of(
            r#"
[[orchestrations]]
name = "typo"

[[orchestrations.roles]]
name = "worker"
command = "claude --model haiku"
agent = "codx"
"#,
        );
        assert_eq!(
            over_inferable.resolved_agent_type(),
            Some(AgentType::None),
            "a declaration outranks derivation even when it resolves to nothing — \
             silently overruling the user with a guess is what this must not do"
        );
    }

    /// Whitespace handling. An empty or blank value reads as UNSET (fall back to
    /// the command) rather than as an explicit "no agent", so `agent = ""` can
    /// never strip the wrapper off an otherwise perfectly inferable command; a
    /// value with stray spaces around a real name still resolves.
    #[test]
    fn blank_declarations_are_unset_and_padded_ones_still_resolve() {
        for blank in ["", "   ", "\t"] {
            let role = role_with(&format!(r#"agent = "{blank}""#));
            assert_eq!(
                role.declared_agent_type(),
                None,
                "a blank agent value must read as unset, not as an explicit no-agent"
            );
        }
        assert_eq!(
            role_with(r#"agent = "  codex  ""#).declared_agent_type(),
            Some(AgentType::Codex)
        );
    }

    /// Matching is by detection basename and is case-SENSITIVE, because this
    /// resolves through the same `agent_registry::resolve_declared_agent` that
    /// backs `wrap --agent`. Pinned so the two surfaces cannot be "fixed" apart.
    #[test]
    fn declared_names_resolve_exactly_as_wrap_agent_does() {
        for name in [
            "codex", "claude", "opencode", "pi", "Codex", "CLAUDE", "nope",
        ] {
            assert_eq!(
                role_with(&format!(r#"agent = "{name}""#)).declared_agent_type(),
                Some(crate::agent_registry::resolve_declared_agent(name)),
                "`agent = \"{name}\"` must resolve identically to `wrap --agent {name}`"
            );
        }
    }

    /// Issue #308 follow-up: a `.dot-agent-deck.toml` that merely FAILS TO
    /// PARSE must not be able to paint the terminal `dot-agent-deck validate`
    /// prints into. `toml` renders the offending source line verbatim, so this
    /// goes through the real loader rather than a hand-built error — the raw
    /// ESC has to survive `toml`'s own rendering to be worth escaping.
    #[test]
    fn a_parse_error_cannot_smuggle_escapes_out_of_the_config() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join(CONFIG_FILE_NAME),
            "[[modes]]\nname = \"ok\"\nbogus = \u{1b}[31mPWNED\u{1b}[0m\n",
        )
        .expect("write config");

        let err = load_project_config(dir.path()).expect_err("the config does not parse");
        let rendered = err.to_string();

        assert!(
            !rendered.contains('\u{1b}'),
            "no ESC reaches the terminal; got {rendered:?}"
        );
        assert!(
            rendered.contains("\\u{1b}[31mPWNED"),
            "it is shown as text, so the evidence survives; got {rendered:?}"
        );
        assert!(
            rendered.contains("TOML parse error"),
            "and it is still a toml diagnostic; got {rendered:?}"
        );
    }

    /// Issue #308 follow-up: the other half of the same seam — an ORDINARY
    /// syntax error must stay exactly as readable as it was. The gutter frame
    /// is the whole value of a `toml` error, so its own newlines survive.
    #[test]
    fn an_ordinary_syntax_error_keeps_its_multi_line_frame() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join(CONFIG_FILE_NAME),
            "[[modes]]\nname = \"ok\"\nbogus\n",
        )
        .expect("write config");

        let rendered = load_project_config(dir.path())
            .expect_err("the config does not parse")
            .to_string();

        assert!(
            rendered.lines().count() >= 4,
            "the frame keeps its line structure; got {rendered:?}"
        );
        assert!(
            !rendered.contains("\\n"),
            "the newlines are real, not escaped away; got {rendered:?}"
        );
        assert!(
            rendered.contains("3 | bogus"),
            "the offending line is still quoted under its gutter; got {rendered:?}"
        );
    }

    // --- Issue #2616: `[fleet_view]` ---

    /// A `[fleet_view]` table's `guidance` is read, multi-line text intact.
    #[test]
    fn fleet_view_guidance_is_read_from_its_table() {
        let config = parse(
            "worker_response_timeout_minutes = 30\n\n[fleet_view]\nguidance = \"\"\"\nShow each issue's shape.\nLeave out bot issues.\n\"\"\"\n",
        );
        assert_eq!(
            config.fleet_view.guidance.as_deref(),
            Some("Show each issue's shape.\nLeave out bot issues.\n")
        );
        assert!(config.fleet_view.problems.is_empty());
        assert_eq!(config.worker_response_timeout_minutes, 30);
    }

    /// No table, an empty table, or blank guidance all mean nothing to add.
    #[test]
    fn fleet_view_guidance_absent_or_blank_is_none() {
        for toml in [
            "",
            "[fleet_view]\n",
            "[fleet_view]\nguidance = \"  \\n \"\n",
        ] {
            let config = parse(toml);
            assert_eq!(config.fleet_view, FleetViewConfig::default(), "{toml:?}");
        }
    }

    /// `[fleet_view]` after the orchestrations is its own table and leaves
    /// them intact: a table header ends the one before it.
    #[test]
    fn fleet_view_after_the_orchestrations_leaves_them_intact() {
        let config = parse(&format!(
            "{}[fleet_view]\nguidance = \"g\"\n",
            orch_toml("team", true)
        ));
        assert_eq!(config.orchestrations.len(), 1);
        assert_eq!(config.orchestrations[0].roles.len(), 2);
        assert_eq!(config.fleet_view.guidance.as_deref(), Some("g"));
    }

    /// The TOML ordering hazard: a top-level key written BELOW `[fleet_view]`
    /// belongs to that table, so it silently stops applying. The parse keeps
    /// working (a dispatcher's guidance must never break delegation) and the
    /// table names the swallowed key, which `validate` reports.
    #[test]
    fn fleet_view_names_a_top_level_key_it_swallowed() {
        let config = parse("[fleet_view]\nguidance = \"g\"\nworker_response_timeout_minutes = 5\n");
        assert_eq!(
            config.worker_response_timeout_minutes, DEFAULT_WORKER_RESPONSE_TIMEOUT_MINUTES,
            "the key belongs to [fleet_view], not to the file"
        );
        assert_eq!(config.fleet_view.guidance.as_deref(), Some("g"));
        assert_eq!(config.fleet_view.problems.len(), 1);
        assert!(
            config.fleet_view.problems[0].contains("worker_response_timeout_minutes")
                && config.fleet_view.problems[0].contains("above the first table header"),
            "{:?}",
            config.fleet_view.problems
        );
        let issues = crate::config_validation::validate_config(&config);
        assert!(
            issues.iter().any(|i| i.scope == "[fleet_view]"
                && i.message.contains("worker_response_timeout_minutes")),
            "{issues:?}"
        );
    }

    /// A wrong shape is reported, not a parse error: the rest of the file
    /// still loads.
    #[test]
    fn fleet_view_of_the_wrong_shape_is_reported_not_fatal() {
        let config = parse(&format!(
            "[fleet_view]\nguidance = 5\n\n{}",
            orch_toml("team", true)
        ));
        assert_eq!(config.fleet_view.guidance, None);
        assert_eq!(config.fleet_view.problems.len(), 1);
        assert!(config.fleet_view.problems[0].contains("`guidance` must be text"));
        assert_eq!(config.orchestrations.len(), 1);

        let config = parse("fleet_view = \"not a table\"\n");
        assert_eq!(config.fleet_view.guidance, None);
        assert!(config.fleet_view.problems[0].contains("must be a table"));
    }
}
