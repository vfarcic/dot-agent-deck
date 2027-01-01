//! PRD #40 — Customizable keybindings: the pure-data config layer.
//!
//! This module is intentionally free of any TUI / event-loop wiring (that is
//! Round 3). It owns:
//!
//! - the [`Action`] set (every remappable command) and its sections,
//! - key-notation parsing (`"Alt+Shift+t"`, `"Ctrl+n"`, `"Enter"`, `""`, …),
//! - [`Binding`] + [`matches_binding`] for testing a crossterm `KeyEvent`,
//! - [`KeybindingConfig`] with a `Default` that reproduces *exactly* today's
//!   hardcoded bindings (mirrored from `src/ui.rs`), plus TOML merge,
//!   conflict detection, unknown-action handling, and a file-loading
//!   entrypoint following the existing `DashboardConfig` conventions.
//!
//! Locked design (see `.dot-agent-deck/keybindings-impl.md`): defaults are
//! byte-for-byte unchanged, the config resolves client-side, and `Ctrl+C`
//! stays a non-overridable quit safety net (enforced in Round 3, not here).

use std::collections::HashMap;
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::Deserialize;

use crate::config::config_dir;

/// The two config sections: `[global]` and `[dashboard]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Global,
    Dashboard,
}

impl Section {
    /// TOML table name for this section.
    pub fn as_str(self) -> &'static str {
        match self {
            Section::Global => "global",
            Section::Dashboard => "dashboard",
        }
    }
}

/// Every remappable command. The variant order here is the canonical
/// "definition order" used for conflict resolution (first-defined wins).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    // [global]
    //
    // NOTE: quit is intentionally NOT an action here. There is no key that
    // directly quits — Ctrl+C (hardcoded + non-overridable in the event loop)
    // opens the Detach/Stop/Cancel modal. Modeling quit as a remappable action
    // would falsely imply a rebindable quit key, so it is omitted; a
    // `quit = "…"` line in a user config is treated as an unknown action and
    // ignored with the usual warning.
    Dashboard,
    NewPane,
    ClosePane,
    /// PRD #336: toggle the orchestration sidebar/pane-column split between
    /// the default 34/66 ratio and a narrower-sidebar 25/75. Global across
    /// orchestration tabs, though only pressable from one.
    ToggleOrchestrationSplit,
    /// PRD #313: zoom the focused role pane to the whole frame, hiding the
    /// orchestration sidebar. Per-tab and claimed only on an Orchestration tab
    /// in command mode (see `scope_zoom`) — the default binding is a plain
    /// `z`, so off that one combination the character belongs to the agent.
    ToggleZoom,
    Jump1,
    Jump2,
    Jump3,
    Jump4,
    Jump5,
    Jump6,
    Jump7,
    Jump8,
    Jump9,
    // [dashboard]
    MoveDown,
    MoveUp,
    MoveLeft,
    MoveRight,
    Filter,
    Rename,
    Help,
    FocusPane,
    ClearFilter,
    ApprovePermission,
    DenyPermission,
    GenerateConfig,
    OpenScheduledTasks,
    /// PRD #1401: open the selected card's pull request in the system browser.
    OpenPullRequest,
    /// Issue #1635: open the upgrade dialog the footer's update badge names.
    OpenUpgrade,
    /// Issue #1600: open the Upgrade all daemons dialog, which checks every
    /// remote deck on the deck list and upgrades the older ones.
    UpgradeAllDaemons,
    ScrollPaneUp,
    ScrollPaneDown,
    /// PRD #1258 M3: open the overlay showing the attached deck's host — disk
    /// per watched role, load per core, memory and the sample's age.
    HostMetrics,
    /// PRD #2662 M5a: open the list of hosts the selected Substrate agent's
    /// network refused, with its allows.
    BlockedHosts,
    /// PRD #1666 §6.4: open the picker of the selected card's deck messages
    /// that wait on the user's Retry or Cancel.
    InboxAttention,
    /// PRD #1666 part 2 (G-fix7d): open the list of every agent the restart
    /// notice names.
    RestartNotice,
    /// PRD #1666 part 2 (G-fix7d): dismiss the restart notice.
    DismissRestartNotice,
    /// PRD #385 M5: open keyboard copy mode on the focused pane.
    CopyMode,
    /// PRD #1790 stage 2: open the list of the work a deck restart left
    /// behind ("Interrupted work").
    InterruptedWork,
    /// PRD #1790 stage 2: hide the footer row that counts the interrupted
    /// work, until the TUI attaches to another daemon process.
    HideInterruptedWork,
    /// PRD #1790 decision D4: send the selected card's agent the saved task
    /// the deck held when it started the agent over after a restart.
    SendSavedTask,
    /// PRD #2662: open the Substrate connection form — the attached deck's
    /// Substrate settings and the connection check.
    SubstrateConnection,
    /// PRD #2662 M9d: open **Add a deck**, which starts the agent that adds
    /// a deck on another machine or in a Kubernetes cluster, or sets one up
    /// in a cluster by hand.
    AddDeck,
    /// PRD #2662 M9e: Remove deck, on a deck in a cluster.
    RemoveDeck,
    ReviewApproval,
    /// PRD #2662 M9h: start the selected agent again, which did not start.
    StartAgain,
    /// PRD #2905: open the What's new list, at any time.
    WhatsNew,
    /// PRD #2905: dismiss the What's new hint without opening the list.
    DismissWhatsNew,
}

/// Static description of one action: which section it lives in, its config
/// key name, its default key notation, and a human label (for the Round 3
/// help overlay / hints bar).
pub struct ActionSpec {
    pub action: Action,
    pub section: Section,
    pub name: &'static str,
    pub default: &'static str,
    pub description: &'static str,
}

/// The single source of truth for the action set. Order matters: it is the
/// canonical definition order for conflict resolution and for help/hints
/// generation in Round 3.
///
/// The `default` notations mirror the authoritative hardcoded checks in
/// `src/ui.rs` as of this branch:
/// - global Ctrl+ shortcuts: `Ctrl+d` (dashboard/command mode), `Ctrl+n`
///   (new pane), `Ctrl+w` (close pane), `Ctrl+l` (toggle orchestration split), `Ctrl+z` (PRD #313: zoom the focused pane);
///   `1`..`9` jump to a card. `Ctrl+z` is claimed ONLY in command mode, so in a
///   pane it still reaches the agent as `0x1a` job control — the same
///   command-mode-only narrowing `Ctrl+l` and `Ctrl+w` already use. (Quit is
///   deliberately absent — `Ctrl+C` is a hardcoded, non-overridable modal
///   trigger, not a remappable action.)
/// - dashboard Normal-mode keys: `j`/`k`/`h`/`l`, `/`, `r`, `?`, `Enter`,
///   `Esc`, `y`, `n`.
pub const ACTIONS: &[ActionSpec] = &[
    // [global]
    ActionSpec {
        action: Action::Dashboard,
        section: Section::Global,
        name: "dashboard",
        default: "Ctrl+d",
        description: "Dashboard (command mode)",
    },
    ActionSpec {
        action: Action::NewPane,
        section: Section::Global,
        name: "new_pane",
        default: "Ctrl+n",
        description: "New agent",
    },
    ActionSpec {
        action: Action::ClosePane,
        section: Section::Global,
        name: "close_pane",
        default: "Ctrl+w",
        description: "Close agent",
    },
    ActionSpec {
        action: Action::ToggleOrchestrationSplit,
        section: Section::Global,
        name: "toggle_orchestration_split",
        default: "Ctrl+l",
        description: "Toggle orchestration split",
    },
    ActionSpec {
        action: Action::ToggleZoom,
        section: Section::Global,
        name: "toggle_zoom",
        default: "Ctrl+z",
        description: "Zoom focused pane",
    },
    ActionSpec {
        action: Action::Jump1,
        section: Section::Global,
        name: "jump_1",
        default: "1",
        description: "Jump to card 1",
    },
    ActionSpec {
        action: Action::Jump2,
        section: Section::Global,
        name: "jump_2",
        default: "2",
        description: "Jump to card 2",
    },
    ActionSpec {
        action: Action::Jump3,
        section: Section::Global,
        name: "jump_3",
        default: "3",
        description: "Jump to card 3",
    },
    ActionSpec {
        action: Action::Jump4,
        section: Section::Global,
        name: "jump_4",
        default: "4",
        description: "Jump to card 4",
    },
    ActionSpec {
        action: Action::Jump5,
        section: Section::Global,
        name: "jump_5",
        default: "5",
        description: "Jump to card 5",
    },
    ActionSpec {
        action: Action::Jump6,
        section: Section::Global,
        name: "jump_6",
        default: "6",
        description: "Jump to card 6",
    },
    ActionSpec {
        action: Action::Jump7,
        section: Section::Global,
        name: "jump_7",
        default: "7",
        description: "Jump to card 7",
    },
    ActionSpec {
        action: Action::Jump8,
        section: Section::Global,
        name: "jump_8",
        default: "8",
        description: "Jump to card 8",
    },
    ActionSpec {
        action: Action::Jump9,
        section: Section::Global,
        name: "jump_9",
        default: "9",
        description: "Jump to card 9",
    },
    // [dashboard]
    ActionSpec {
        action: Action::MoveDown,
        section: Section::Dashboard,
        name: "move_down",
        default: "j",
        description: "Move down",
    },
    ActionSpec {
        action: Action::MoveUp,
        section: Section::Dashboard,
        name: "move_up",
        default: "k",
        description: "Move up",
    },
    ActionSpec {
        action: Action::MoveLeft,
        section: Section::Dashboard,
        name: "move_left",
        default: "h",
        description: "Move left / previous tab",
    },
    ActionSpec {
        action: Action::MoveRight,
        section: Section::Dashboard,
        name: "move_right",
        default: "l",
        description: "Move right / next tab",
    },
    ActionSpec {
        action: Action::Filter,
        section: Section::Dashboard,
        name: "filter",
        default: "/",
        description: "Filter",
    },
    ActionSpec {
        action: Action::Rename,
        section: Section::Dashboard,
        name: "rename",
        default: "r",
        description: "Rename",
    },
    ActionSpec {
        action: Action::Help,
        section: Section::Dashboard,
        name: "help",
        default: "?",
        description: "Help",
    },
    ActionSpec {
        action: Action::FocusPane,
        section: Section::Dashboard,
        name: "focus_pane",
        default: "Enter",
        description: "Focus pane",
    },
    ActionSpec {
        action: Action::ClearFilter,
        section: Section::Dashboard,
        name: "clear_filter",
        default: "Esc",
        description: "Clear filter",
    },
    ActionSpec {
        action: Action::ApprovePermission,
        section: Section::Dashboard,
        name: "approve_permission",
        default: "y",
        description: "Approve permission",
    },
    ActionSpec {
        action: Action::DenyPermission,
        section: Section::Dashboard,
        name: "deny_permission",
        default: "n",
        description: "Deny permission",
    },
    ActionSpec {
        action: Action::GenerateConfig,
        section: Section::Dashboard,
        name: "generate_config",
        default: "g",
        description: "Generate config",
    },
    // PRD #127 finding #4: open the "Schedules" manager dialog. Default
    // `s`; the dashboard handler also keeps the legacy uppercase `S` as a
    // non-configurable alias (mirroring the Down/Up aliases for j/k), so both
    // cases open it by default while the action itself stays remappable.
    ActionSpec {
        action: Action::OpenScheduledTasks,
        section: Section::Dashboard,
        name: "open_scheduled_tasks",
        default: "s",
        description: "Schedules manager",
    },
    // PRD #1401: open the selected card's pull request in the system browser.
    // Default `o`; a card without a pull request opens nothing.
    ActionSpec {
        action: Action::OpenPullRequest,
        section: Section::Dashboard,
        name: "open_pull_request",
        default: "o",
        description: "Open pull request",
    },
    // Issue #1635: open the upgrade dialog the footer's update badge names.
    // Default `u`, free in command mode; the badge and the help overlay read
    // the active binding, so a rebind shows there too.
    ActionSpec {
        action: Action::OpenUpgrade,
        section: Section::Dashboard,
        name: "open_upgrade",
        default: "u",
        description: "Upgrade",
    },
    // Issue #1600: upgrade every remote deck's daemon at once. Default `U`,
    // the capital of the upgrade key and free in command mode.
    ActionSpec {
        action: Action::UpgradeAllDaemons,
        section: Section::Dashboard,
        name: "upgrade_all_daemons",
        default: "U",
        description: "Upgrade all daemons",
    },
    // PRD #341 M5: the keyboard equivalent of the mouse wheel over the focused
    // agent pane. Command mode is the safe resting state, so reading back
    // through a pane must not require entering the mode where a stray keypress
    // reaches the agent. Registered actions rather than hardcoded `PageUp` /
    // `PageDown` matches, so both are remappable like every other key.
    ActionSpec {
        action: Action::ScrollPaneUp,
        section: Section::Dashboard,
        name: "scroll_pane_up",
        default: "PageUp",
        description: "Scroll focused pane back",
    },
    ActionSpec {
        action: Action::ScrollPaneDown,
        section: Section::Dashboard,
        name: "scroll_pane_down",
        default: "PageDown",
        description: "Scroll focused pane forward",
    },
    // PRD #1258 M3: the host-of-this-deck overlay. Last in canonical order, so
    // an existing binding a user already put on `m` keeps it and this action is
    // the one reported unbound.
    ActionSpec {
        action: Action::HostMetrics,
        section: Section::Dashboard,
        name: "host_metrics",
        default: "m",
        description: "Host of this deck",
    },
    // PRD #1666 §6.4: the selected card's deck messages waiting on Retry or
    // Cancel. Last in canonical order, for the reason `host_metrics` is.
    ActionSpec {
        action: Action::InboxAttention,
        section: Section::Dashboard,
        name: "inbox_attention",
        default: "i",
        description: "Deck messages: Retry or Cancel",
    },
    // PRD #1666 part 2 (G-fix7d): the restart notice's two keys, which do
    // something only while the footer shows the notice. Last in canonical
    // order, for the reason `host_metrics` is; `a` and `c` are free in
    // command mode.
    ActionSpec {
        action: Action::RestartNotice,
        section: Section::Dashboard,
        name: "restart_notice",
        default: "a",
        description: "Agents a deck restart stopped",
    },
    ActionSpec {
        action: Action::DismissRestartNotice,
        section: Section::Dashboard,
        name: "dismiss_restart_notice",
        default: "c",
        description: "Dismiss the restart notice",
    },
    // PRD #385 M5: keyboard copy mode on the focused pane, `v` as in tmux and
    // vi (decision 7), free in command mode. Last in canonical order, for the
    // reason `host_metrics` is. Copy mode's own keys are fixed, like a
    // dialog's.
    ActionSpec {
        action: Action::CopyMode,
        section: Section::Dashboard,
        name: "copy_mode",
        default: "v",
        description: "Copy mode (select and copy with the keyboard)",
    },
    // PRD #1790 stage 2: the interrupted work list and the footer row that
    // counts it. `i` is the deck-messages picker's, so the list takes `I`,
    // and hiding the row `X` beside it; both are free in command mode. Last in
    // canonical order, for the reason `host_metrics` is.
    ActionSpec {
        action: Action::InterruptedWork,
        section: Section::Dashboard,
        name: "interrupted_work",
        default: "I",
        description: "Interrupted work",
    },
    ActionSpec {
        action: Action::HideInterruptedWork,
        section: Section::Dashboard,
        name: "hide_interrupted_work",
        default: "X",
        description: "Hide the interrupted work footer",
    },
    // PRD #1790 decision D4: Send saved task on a card the deck started over
    // after a restart. `T` is free in command mode. Last in canonical order,
    // for the reason `host_metrics` is.
    ActionSpec {
        action: Action::SendSavedTask,
        section: Section::Dashboard,
        name: "send_saved_task",
        default: "T",
        description: "Send saved task",
    },
    // PRD #2662: the Substrate connection form. `,` is free in command mode.
    // Last in canonical order, for the reason `host_metrics` is.
    ActionSpec {
        action: Action::SubstrateConnection,
        section: Section::Dashboard,
        name: "substrate_connection",
        default: ",",
        description: "Substrate connection",
    },
    // PRD #2662 M5a: the selected Substrate agent's blocked hosts. `b` is
    // free in command mode. Last in canonical order, for the reason
    // `host_metrics` is.
    ActionSpec {
        action: Action::BlockedHosts,
        section: Section::Dashboard,
        name: "blocked_hosts",
        default: "b",
        description: "Blocked hosts",
    },
    // PRD #2662 M9d: Add a deck. `A` is free in command mode. Last in
    // canonical order, for the reason `host_metrics` is.
    ActionSpec {
        action: Action::AddDeck,
        section: Section::Dashboard,
        name: "add_deck",
        default: "A",
        description: "Add a deck",
    },
    // PRD #2662 M9e: Remove deck, on a deck in a cluster. `D` is free in
    // command mode. Last in canonical order, for the reason `add_deck` is.
    ActionSpec {
        action: Action::RemoveDeck,
        section: Section::Dashboard,
        name: "remove_deck",
        default: "D",
        description: "Remove deck",
    },
    // PRD #2662 M9f: the start from a repository that waits for a person, as
    // the footer's marker opens it. `p` is free in command mode. Last in
    // canonical order, for the reason `host_metrics` is.
    ActionSpec {
        action: Action::ReviewApproval,
        section: Section::Dashboard,
        name: "review_approval",
        default: "p",
        description: "Review the waiting approval",
    },
    // PRD #2662 M9h: Start again, on a card whose agent did not start. `t` is
    // free in command mode. Last in canonical order, for the reason
    // `host_metrics` is.
    ActionSpec {
        action: Action::StartAgain,
        section: Section::Dashboard,
        name: "start_again",
        default: "t",
        description: "Start again",
    },
    // PRD #2905: the What's new list and its hint after an upgrade. `W` opens
    // the list at any time and `H` hides (dismisses) the hint while the footer
    // shows it; both are free in command mode. `x` was the first choice, but
    // users and tests already remap other actions onto it. Last in canonical
    // order, for the reason `host_metrics` is.
    ActionSpec {
        action: Action::WhatsNew,
        section: Section::Dashboard,
        name: "whats_new",
        default: "W",
        description: "What's new",
    },
    ActionSpec {
        action: Action::DismissWhatsNew,
        section: Section::Dashboard,
        name: "dismiss_whats_new",
        default: "H",
        description: "Dismiss the What's new hint",
    },
];

impl Action {
    /// Look up the static spec for this action.
    pub fn spec(self) -> &'static ActionSpec {
        ACTIONS
            .iter()
            .find(|s| s.action == self)
            .expect("every Action variant has an ACTIONS entry")
    }

    /// Section this action belongs to.
    pub fn section(self) -> Section {
        self.spec().section
    }

    /// Config key name (e.g. `"new_pane"`).
    pub fn config_name(self) -> &'static str {
        self.spec().name
    }

    /// Default key notation (e.g. `"Ctrl+n"`).
    pub fn default_notation(self) -> &'static str {
        self.spec().default
    }

    /// Human-readable label for help / hints (Round 3).
    pub fn description(self) -> &'static str {
        self.spec().description
    }

    /// Find an action by `(section, name)`. Returns `None` for unknown names.
    pub fn from_section_name(section: Section, name: &str) -> Option<Action> {
        ACTIONS
            .iter()
            .find(|s| s.section == section && s.name == name)
            .map(|s| s.action)
    }
}

/// Actions that existed once and were removed, as `(section, name, what to do
/// instead)`. A config that still sets one keeps loading — the line is ignored
/// like any unknown action — but its warning says the action is gone and why,
/// rather than reading like a typo the user should go and correct.
const REMOVED_ACTIONS: &[(Section, &str, &str)] = &[
    (
        Section::Global,
        "toggle_layout",
        // PRD #312.
        "the stacked/tiled layout toggle was removed: the focused agent always fills \
         the pane column (zoom it with toggle_zoom, Ctrl+z by default); delete this line",
    ),
    (
        Section::Global,
        "toggle_orchestration_lock",
        // Issue #445.
        "the orchestration typing lock was removed: every agent pane on an orchestration \
         tab takes what you type; delete this line",
    ),
];

/// The note for an action name that [`REMOVED_ACTIONS`] lists, if it does.
fn removed_action_note(section: Section, name: &str) -> Option<&'static str> {
    REMOVED_ACTIONS
        .iter()
        .find(|(s, n, _)| *s == section && *n == name)
        .map(|(_, _, note)| *note)
}

/// The actions whose default `Ctrl+<letter>` chord also answers to the plain
/// letter **in command mode** (PRD #1258): `d` (dashboard / back to the pane),
/// `n` (new agent, unless the selected card is waiting for a permission answer,
/// when `n` denies it as before), `w` (close, with its confirmation) and `z`
/// (zoom). In a pane every letter still goes to the agent, and the chords keep
/// working everywhere they did.
///
/// Left out on purpose: the split toggle (`Ctrl+L`), because `l` is already
/// the next-tab key, and `Ctrl+C`, which is the quit trigger and not an
/// action.
///
/// The rule ([`KeybindingConfig::plain_alias`]): an action has its alias only
/// while it is still on its default chord — a remapped action gets none — and
/// only while no other action is bound to that letter. Deny permission's `n`
/// is the one binding that shares a letter instead of taking it.
pub const PLAIN_LETTER_ALIASES: [Action; 4] = [
    Action::Dashboard,
    Action::NewPane,
    Action::ClosePane,
    Action::ToggleZoom,
];

/// The mirror of [`PLAIN_LETTER_ALIASES`] (PR #1672): the actions whose default
/// plain letter also answers to `Ctrl+<letter>` **in command mode** — `m`
/// (host metrics), `s` (Schedules), `g` (generate config), `u` (upgrade) and
/// `r` (rename). Command mode only, never global: in a pane `Ctrl+R`, `Ctrl+U`,
/// `Ctrl+S`, `Ctrl+G` and `Ctrl+M` still reach the program byte for byte
/// (reverse search, kill line, an agent's editor).
///
/// Left out on purpose: navigation (`j k h l`), the digits, `?`, `/`, `y`,
/// `n`, `Enter` and `Esc`, which have no command a `Ctrl` form would name.
/// `o` (open the pull request, PRD #1401) is a plain letter with no `Ctrl`
/// form either.
///
/// `Ctrl+M` is the same byte as `Enter` in a terminal that does not
/// disambiguate escape codes, so there it arrives as `Enter` and focuses the
/// pane, as `Enter` always has; only a terminal that reports it as `Ctrl+M`
/// (kitty's keyboard protocol, which the TUI asks for) reaches this alias.
///
/// Same rule as the plain letters ([`KeybindingConfig::command_mode_alias`]):
/// only while the action is on its default letter, and only while no other
/// action is bound to the `Ctrl` chord.
pub const CTRL_LETTER_ALIASES: [Action; 5] = [
    Action::HostMetrics,
    Action::OpenScheduledTasks,
    Action::GenerateConfig,
    Action::OpenUpgrade,
    Action::Rename,
];

/// A single parsed key binding.
///
/// `chord == None` means the action is **unbound** (config value `""`): it is
/// a distinct, matchable-as-never state — [`matches_binding`] returns `false`
/// for every key event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    chord: Option<(KeyCode, KeyModifiers)>,
}

impl Binding {
    /// A bound key chord.
    pub fn bound(code: KeyCode, mods: KeyModifiers) -> Self {
        Binding {
            chord: Some((code, mods)),
        }
    }

    /// The explicitly-unbound state (config value `""`).
    pub fn unbound() -> Self {
        Binding { chord: None }
    }

    /// `true` if this binding is unbound (matches no key).
    pub fn is_unbound(&self) -> bool {
        self.chord.is_none()
    }

    /// The parsed `(KeyCode, KeyModifiers)`, or `None` if unbound.
    pub fn chord(&self) -> Option<(KeyCode, KeyModifiers)> {
        self.chord
    }

    /// Render this binding back to its key-notation string (e.g. `"Ctrl+t"`,
    /// `"Alt+Shift+l"`, `"F1"`). An unbound binding renders to the empty
    /// string. Used to drive the help overlay / hints bar from the active
    /// config so they always show the user's real keys.
    pub fn notation(&self) -> String {
        match self.chord {
            None => String::new(),
            Some((code, mods)) => render_chord(code, mods),
        }
    }
}

/// Parse a key-notation string into a [`Binding`].
///
/// - `""` (or all-whitespace) → unbound.
/// - Modifiers `Alt+` / `Ctrl+` (or `Control+`) / `Shift+`, case-insensitive,
///   in any order, may combine: `"Alt+Shift+t"`.
/// - Special keys (case-insensitive): `Enter`, `Esc`/`Escape`, `Tab`,
///   `Space`, `Up`, `Down`, `Left`, `Right`, `Backspace`, `Delete`, `Home`,
///   `End`, `PageUp`, `PageDown`, `Insert`, and `F1`..`F12`.
/// - A single printable character: `j`, `/`, `?`, `1`, …
/// - Anything else (junk) → `Err`.
pub fn parse_binding(notation: &str) -> Result<Binding, String> {
    let trimmed = notation.trim();
    if trimmed.is_empty() {
        return Ok(Binding::unbound());
    }

    let parts: Vec<&str> = trimmed.split('+').collect();
    // The final segment is the key; everything before it is a modifier.
    let (key_part, modifier_parts) = parts
        .split_last()
        .expect("split never yields an empty vec on a non-empty string");

    let mut mods = KeyModifiers::NONE;
    for m in modifier_parts {
        match m.to_ascii_lowercase().as_str() {
            "alt" => mods |= KeyModifiers::ALT,
            "ctrl" | "control" => mods |= KeyModifiers::CONTROL,
            "shift" => mods |= KeyModifiers::SHIFT,
            other => return Err(format!("unknown modifier '{other}' in '{notation}'")),
        }
    }

    let mut code = parse_key_code(key_part)
        .ok_or_else(|| format!("unknown key '{key_part}' in '{notation}'"))?;

    // Greptile P1: an uppercase letter combined with a Ctrl/Alt modifier is a
    // silently-dead binding. A terminal delivers e.g. `Ctrl+T` as
    // `Char('t')+CONTROL` (lowercase — no Shift is involved), but the notation
    // `"Ctrl+T"` would parse to `Char('T')+CONTROL` and never match. Fold the
    // base letter to lowercase whenever a Ctrl/Alt modifier is present so the
    // chord matches what the terminal sends; an intentional uppercase chord is
    // expressed with an explicit `Shift+`. (A *bare* uppercase letter with no
    // Ctrl/Alt — e.g. `"D"` — is left as-is: it correctly represents the
    // Shift+d key the terminal delivers as `Char('D')`, and stays equivalent
    // to `"Shift+d"` via `normalize_chord`.)
    if let KeyCode::Char(c) = code
        && c.is_ascii_uppercase()
        && mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        code = KeyCode::Char(c.to_ascii_lowercase());
    }

    Ok(Binding::bound(code, mods))
}

/// Parse the key portion (no modifiers) of a notation string.
fn parse_key_code(key: &str) -> Option<KeyCode> {
    // Named keys are case-insensitive.
    match key.to_ascii_lowercase().as_str() {
        "enter" => return Some(KeyCode::Enter),
        "esc" | "escape" => return Some(KeyCode::Esc),
        "tab" => return Some(KeyCode::Tab),
        "space" => return Some(KeyCode::Char(' ')),
        "up" => return Some(KeyCode::Up),
        "down" => return Some(KeyCode::Down),
        "left" => return Some(KeyCode::Left),
        "right" => return Some(KeyCode::Right),
        "backspace" => return Some(KeyCode::Backspace),
        "delete" | "del" => return Some(KeyCode::Delete),
        "home" => return Some(KeyCode::Home),
        "end" => return Some(KeyCode::End),
        "pageup" => return Some(KeyCode::PageUp),
        "pagedown" => return Some(KeyCode::PageDown),
        "insert" => return Some(KeyCode::Insert),
        _ => {}
    }

    // Function keys: F1..F12 (case-insensitive prefix).
    if let Some(rest) = key.strip_prefix('F').or_else(|| key.strip_prefix('f'))
        && let Ok(n) = rest.parse::<u8>()
        && (1..=12).contains(&n)
    {
        return Some(KeyCode::F(n));
    }

    // A single printable character (counted by Unicode scalar value).
    let mut chars = key.chars();
    if let Some(c) = chars.next()
        && chars.next().is_none()
    {
        return Some(KeyCode::Char(c));
    }

    None
}

/// `true` iff `key` matches `binding` and only that binding. An unbound
/// binding matches nothing.
///
/// Both sides are normalized first (see [`normalize_chord`]) so that a
/// shifted letter is compared case-folded: e.g. a binding parsed from
/// `"Alt+Shift+l"` (`Char('l')` + ALT|SHIFT) matches the crossterm event a
/// terminal actually delivers for that chord (`Char('L')` + ALT, with Shift
/// folded into the capital). Without this, legacy terminals — which encode
/// Shift into the character rather than the modifier bitset — would never
/// match a `Shift+<letter>` binding.
pub fn matches_binding(key: &KeyEvent, binding: &Binding) -> bool {
    match binding.chord {
        None => false,
        Some((code, mods)) => {
            normalize_chord(key.code, key.modifiers) == normalize_chord(code, mods)
        }
    }
}

/// Canonicalize a `(KeyCode, KeyModifiers)` for comparison: for an ASCII
/// alphabetic character, fold a `SHIFT` modifier into the uppercase form and
/// drop the `SHIFT` bit. This reconciles the two ways a shifted letter can
/// arrive — `(Char('l'), SHIFT)` (enhanced/kitty protocol or an explicit
/// notation) vs `(Char('L'), NONE)` (legacy terminals) — into one form.
fn normalize_chord(code: KeyCode, mods: KeyModifiers) -> (KeyCode, KeyModifiers) {
    if let KeyCode::Char(c) = code
        && c.is_ascii_alphabetic()
    {
        let folded = if mods.contains(KeyModifiers::SHIFT) {
            c.to_ascii_uppercase()
        } else {
            c
        };
        return (KeyCode::Char(folded), mods - KeyModifiers::SHIFT);
    }
    (code, mods)
}

/// Raw TOML shape: `[global]` and `[dashboard]` tables of `name = "notation"`.
#[derive(Debug, Default, Deserialize)]
struct RawKeybindings {
    #[serde(default)]
    global: HashMap<String, String>,
    #[serde(default)]
    dashboard: HashMap<String, String>,
}

/// The resolved keybinding configuration: one [`Binding`] per [`Action`].
///
/// `Default` reproduces today's hardcoded bindings exactly. User config is
/// layered on via [`KeybindingConfig::from_toml_str`] / [`KeybindingConfig::load`].
#[derive(Debug, Clone)]
pub struct KeybindingConfig {
    bindings: HashMap<Action, Binding>,
}

impl Default for KeybindingConfig {
    fn default() -> Self {
        let mut bindings = HashMap::new();
        for spec in ACTIONS {
            let binding = parse_binding(spec.default).unwrap_or_else(|e| {
                panic!(
                    "built-in default '{}' for {:?} is invalid: {e}",
                    spec.default, spec.action
                )
            });
            bindings.insert(spec.action, binding);
        }
        KeybindingConfig { bindings }
    }
}

impl KeybindingConfig {
    /// The binding for an action. Always present (defaults cover every action).
    pub fn binding(&self, action: Action) -> Binding {
        self.bindings
            .get(&action)
            .copied()
            .unwrap_or_else(Binding::unbound)
    }

    /// The key-notation string for an action's active binding (`""` if
    /// unbound). Convenience for help / hints generation.
    pub fn notation(&self, action: Action) -> String {
        self.binding(action).notation()
    }

    /// Override a single action's binding in-memory (used by tests and by the
    /// merge logic).
    pub fn set(&mut self, action: Action, binding: Binding) {
        self.bindings.insert(action, binding);
    }

    /// `true` iff `key` triggers `action` under this config.
    pub fn matches(&self, action: Action, key: &KeyEvent) -> bool {
        matches_binding(key, &self.binding(action))
    }

    /// The other form of `action`'s default key that it also answers to in
    /// command mode, if it has one under this config: the plain letter of a
    /// default `Ctrl+<letter>` chord ([`PLAIN_LETTER_ALIASES`]), or the
    /// `Ctrl+<letter>` chord of a default plain letter
    /// ([`CTRL_LETTER_ALIASES`]). One rule for both directions: the action is
    /// still on its default key — a remapped action gets none, since the user
    /// chose its key — and no other action is bound to the alias.
    pub fn command_mode_alias(&self, action: Action) -> Option<Binding> {
        let (from, to) = if PLAIN_LETTER_ALIASES.contains(&action) {
            (KeyModifiers::CONTROL, KeyModifiers::NONE)
        } else if CTRL_LETTER_ALIASES.contains(&action) {
            (KeyModifiers::NONE, KeyModifiers::CONTROL)
        } else {
            return None;
        };
        let default = parse_binding(action.default_notation()).ok()?;
        if self.binding(action) != default {
            return None;
        }
        let (KeyCode::Char(letter), mods) = default.chord()? else {
            return None;
        };
        if mods != from {
            return None;
        }
        let alias = normalize_chord(KeyCode::Char(letter), to);
        let taken = ACTIONS.iter().any(|spec| {
            spec.action != action
                // `n` denies a pending permission and makes a new agent
                // otherwise, so deny's own binding of `n` shares the letter
                // rather than taking it.
                && !(action == Action::NewPane && spec.action == Action::DenyPermission)
                && self
                    .binding(spec.action)
                    .chord()
                    .is_some_and(|(code, mods)| normalize_chord(code, mods) == alias)
        });
        (!taken).then(|| Binding::bound(alias.0, alias.1))
    }

    /// The plain letter `action` also answers to in command mode, if it has
    /// one under this config. See [`PLAIN_LETTER_ALIASES`] for the rule.
    pub fn plain_alias(&self, action: Action) -> Option<char> {
        match self.command_mode_alias(action)?.chord()? {
            (KeyCode::Char(letter), KeyModifiers::NONE) => Some(letter),
            _ => None,
        }
    }

    /// The letter whose `Ctrl` chord `action` also answers to in command mode,
    /// if it has one under this config. See [`CTRL_LETTER_ALIASES`].
    pub fn ctrl_alias(&self, action: Action) -> Option<char> {
        match self.command_mode_alias(action)?.chord()? {
            (KeyCode::Char(letter), KeyModifiers::CONTROL) => Some(letter),
            _ => None,
        }
    }

    /// `true` iff `key` is `action`'s command-mode alias
    /// ([`Self::command_mode_alias`]), in either direction. Only command mode
    /// reads it.
    pub fn matches_command_mode_alias(&self, action: Action, key: &KeyEvent) -> bool {
        self.command_mode_alias(action)
            .is_some_and(|alias| matches_binding(key, &alias))
    }

    /// `true` iff `key` is `action`'s plain-letter alias ([`Self::plain_alias`]).
    /// Only command mode reads it; a key with any modifier never matches.
    pub fn matches_plain_alias(&self, action: Action, key: &KeyEvent) -> bool {
        self.plain_alias(action).is_some() && self.matches_command_mode_alias(action, key)
    }

    /// Find the (first, in canonical order) action triggered by `key`, if any.
    /// Round 3 uses this; conflict resolution guarantees at most one match.
    pub fn action_for(&self, key: &KeyEvent) -> Option<Action> {
        ACTIONS
            .iter()
            .map(|s| s.action)
            .find(|&a| self.matches(a, key))
    }

    /// Build a config from TOML text: start from defaults, apply overrides.
    ///
    /// Returns `Err` only when the TOML itself is syntactically invalid
    /// (caller falls back to defaults). When the TOML parses, per-entry
    /// problems are *not* fatal — they are collected as warning strings and
    /// the rest of the config is still applied:
    /// - unknown action name → ignored + warning,
    /// - unparseable notation → keep default + warning,
    /// - two actions on the same key → first-defined (canonical order) wins,
    ///   the later one is unbound + warning.
    ///
    /// The returned warnings let tests assert behavior without scraping
    /// stderr; [`KeybindingConfig::load`] prints them.
    pub fn from_toml_str(contents: &str) -> Result<(KeybindingConfig, Vec<String>), String> {
        // First parse into a generic table so an unknown top-level section
        // (a typo like `[globale]`, or `[Global]` with the wrong case) is
        // WARNED-AND-IGNORED rather than silently dropped — consistent with
        // how unknown action names are handled. We deliberately do NOT use
        // `#[serde(deny_unknown_fields)]`: that would turn one typo'd section
        // into a whole-config parse error (losing the user's valid bindings)
        // and would break forward-compat with configs using a future section.
        let table: toml::Table =
            toml::from_str(contents).map_err(|e| format!("invalid keybindings TOML: {e}"))?;
        let mut warnings = Vec::new();
        for key in table.keys() {
            if key != "global" && key != "dashboard" {
                warnings.push(format!(
                    "unknown keybinding section '[{}]' — ignored",
                    sanitize_for_terminal(key)
                ));
            }
        }
        // Deserialize the known sections; serde ignores the unknown ones (we
        // already warned), and `#[serde(default)]` covers any missing section.
        let raw: RawKeybindings = table
            .try_into()
            .map_err(|e| format!("invalid keybindings TOML: {e}"))?;
        let (config, entry_warnings) = Self::from_raw(raw);
        warnings.extend(entry_warnings);
        Ok((config, warnings))
    }

    fn from_raw(raw: RawKeybindings) -> (KeybindingConfig, Vec<String>) {
        let mut config = KeybindingConfig::default();
        let mut warnings = Vec::new();

        for (section, table) in [
            (Section::Global, &raw.global),
            (Section::Dashboard, &raw.dashboard),
        ] {
            for (name, notation) in table {
                let Some(action) = Action::from_section_name(section, name) else {
                    warnings.push(match removed_action_note(section, name) {
                        Some(note) => format!(
                            "keybinding action '[{}] {}' — ignored: {note}",
                            section.as_str(),
                            name
                        ),
                        None => format!(
                            "unknown keybinding action '[{}] {}' — ignored",
                            section.as_str(),
                            name
                        ),
                    });
                    continue;
                };
                match parse_binding(notation) {
                    Ok(binding) => config.set(action, binding),
                    Err(e) => warnings.push(format!(
                        "invalid binding for '[{}] {}' ({e}) — keeping default",
                        section.as_str(),
                        name
                    )),
                }
            }
        }

        Self::reserve_ctrl_c(&mut config, &mut warnings);
        Self::resolve_conflicts(&mut config, &mut warnings);
        (config, warnings)
    }

    /// Greptile P2: `Ctrl+C` is a hardcoded, non-overridable quit-modal
    /// trigger in the event loop (the `is_ctrl_c` guard excludes it from *all*
    /// config dispatch), so any action a user binds to it is guaranteed dead.
    /// Rather than silently accept such a binding, warn and leave the action
    /// unbound — so it can never masquerade as live and never claims `Ctrl+C`
    /// in conflict resolution. Keyed on the normalized chord, matching the
    /// event loop's guard. Not fatal: load still succeeds and the deck still
    /// launches (the warning is the only effect).
    fn reserve_ctrl_c(config: &mut KeybindingConfig, warnings: &mut Vec<String>) {
        let ctrl_c = normalize_chord(KeyCode::Char('c'), KeyModifiers::CONTROL);
        for spec in ACTIONS {
            let action = spec.action;
            let Some((code, mods)) = config.binding(action).chord() else {
                continue;
            };
            if normalize_chord(code, mods) == ctrl_c {
                warnings.push(format!(
                    "'{}' is bound to Ctrl+C, which is reserved as the non-overridable \
                     quit trigger and can never be dispatched from config — ignoring \
                     (the action is left unbound)",
                    action.config_name(),
                ));
                config.set(action, Binding::unbound());
            }
        }
    }

    /// First-defined (canonical [`ACTIONS`] order) wins: if two actions share
    /// the same chord, the earlier action keeps it and every later conflicting
    /// action is unbound with a warning.
    ///
    /// Dedup is keyed on the *normalized* chord (the same [`normalize_chord`]
    /// folding [`matches_binding`] applies), so two bindings that are distinct
    /// as written but collapse to the same key event — e.g. `"Shift+d"` and
    /// `"D"` — are detected as a conflict instead of both silently firing.
    fn resolve_conflicts(config: &mut KeybindingConfig, warnings: &mut Vec<String>) {
        let mut claimed: HashMap<(KeyCode, KeyModifiers), Action> = HashMap::new();
        for spec in ACTIONS {
            let action = spec.action;
            let Some((code, mods)) = config.binding(action).chord() else {
                continue;
            };
            let chord = normalize_chord(code, mods);
            if let Some(&winner) = claimed.get(&chord) {
                warnings.push(format!(
                    "keybinding conflict: '{}' and '{}' both bound to '{}' — '{}' wins, '{}' unbound",
                    winner.config_name(),
                    action.config_name(),
                    action.default_or_current(config),
                    winner.config_name(),
                    action.config_name(),
                ));
                config.set(action, Binding::unbound());
            } else {
                claimed.insert(chord, action);
            }
        }
    }

    /// File-loading entrypoint, mirroring `DashboardConfig::load`.
    ///
    /// Path resolution: `$DOT_AGENT_DECK_KEYBINDINGS` if set, else
    /// `~/.config/dot-agent-deck/keybindings.toml`. Missing file → all
    /// defaults. Malformed TOML → warn on stderr + all defaults. Valid TOML
    /// with per-entry problems → warnings on stderr + best-effort merge.
    pub fn load() -> Self {
        let path = keybindings_path();
        match std::fs::read_to_string(&path) {
            Ok(contents) => match Self::from_toml_str(&contents) {
                Ok((config, warnings)) => {
                    for w in &warnings {
                        // SECURITY: warnings embed attacker-controlled text
                        // (notation, action names, TOML-parser snippets) from a
                        // possibly-planted keybindings.toml, and they print to
                        // the live terminal *before* the alt-screen. Sanitize
                        // control/ESC bytes so a planted file can't inject
                        // terminal escape sequences.
                        eprintln!(
                            "keybindings ({}): {}",
                            path.display(),
                            sanitize_for_terminal(w)
                        );
                    }
                    config
                }
                Err(err) => {
                    eprintln!(
                        "Invalid keybindings at {}: {}",
                        path.display(),
                        sanitize_for_terminal(&err)
                    );
                    Self::default()
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                eprintln!(
                    "Failed to read keybindings at {}: {}",
                    path.display(),
                    sanitize_for_terminal(&err.to_string())
                );
                Self::default()
            }
        }
    }
}

/// Escape control characters (including ESC `0x1b`, CR, LF, etc.) in a string
/// destined for the live terminal, leaving printable and non-ASCII characters
/// intact. Used on every keybinding warning so a planted `keybindings.toml`
/// cannot smuggle terminal escape sequences through the pre-alt-screen stderr
/// output (the warning text echoes attacker-controlled notation / action names
/// / TOML-parser snippets verbatim).
fn sanitize_for_terminal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

impl Action {
    /// Best-effort notation string for an action's *current* binding, used
    /// only to make conflict warnings readable. Falls back to the default
    /// notation when the binding can't be rendered.
    fn default_or_current(self, config: &KeybindingConfig) -> String {
        match config.binding(self).chord() {
            Some((code, mods)) => render_chord(code, mods),
            None => self.default_notation().to_string(),
        }
    }
}

/// Render a `(KeyCode, KeyModifiers)` back to notation, for warning messages.
fn render_chord(code: KeyCode, mods: KeyModifiers) -> String {
    let mut s = String::new();
    if mods.contains(KeyModifiers::CONTROL) {
        s.push_str("Ctrl+");
    }
    if mods.contains(KeyModifiers::ALT) {
        s.push_str("Alt+");
    }
    if mods.contains(KeyModifiers::SHIFT) {
        s.push_str("Shift+");
    }
    let key = match code {
        KeyCode::Char(' ') => "Space".to_string(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "Enter".to_string(),
        KeyCode::Esc => "Esc".to_string(),
        KeyCode::Tab => "Tab".to_string(),
        KeyCode::Up => "Up".to_string(),
        KeyCode::Down => "Down".to_string(),
        KeyCode::Left => "Left".to_string(),
        KeyCode::Right => "Right".to_string(),
        KeyCode::Backspace => "Backspace".to_string(),
        KeyCode::Delete => "Delete".to_string(),
        KeyCode::Home => "Home".to_string(),
        KeyCode::End => "End".to_string(),
        KeyCode::PageUp => "PageUp".to_string(),
        KeyCode::PageDown => "PageDown".to_string(),
        KeyCode::Insert => "Insert".to_string(),
        KeyCode::F(n) => format!("F{n}"),
        other => format!("{other:?}"),
    };
    s.push_str(&key);
    s
}

/// Path of the keybindings config file. `$DOT_AGENT_DECK_KEYBINDINGS`
/// overrides (tests use this); otherwise
/// `~/.config/dot-agent-deck/keybindings.toml`, matching the `config.toml`
/// path convention in `DashboardConfig`.
fn keybindings_path() -> PathBuf {
    if let Ok(path) = std::env::var("DOT_AGENT_DECK_KEYBINDINGS") {
        return PathBuf::from(path);
    }
    config_dir().join("keybindings.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scenario: Read the labels exposed by the configured create, close, and
    /// schedule shortcuts. Each description must use the same agent and
    /// schedule terms that the TUI presents for those actions.
    #[test]
    fn action_descriptions_use_agent_and_schedule_words() {
        assert_eq!(Action::NewPane.description(), "New agent");
        assert_eq!(Action::ClosePane.description(), "Close agent");
        assert_eq!(
            Action::OpenScheduledTasks.description(),
            "Schedules manager"
        );
    }

    fn ev(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    // ---- notation parsing -------------------------------------------------

    #[test]
    fn parse_modifier_combo() {
        let b = parse_binding("Alt+Shift+t").unwrap();
        assert_eq!(
            b.chord(),
            Some((KeyCode::Char('t'), KeyModifiers::ALT | KeyModifiers::SHIFT))
        );
    }

    #[test]
    fn parse_ctrl_letter() {
        let b = parse_binding("Ctrl+n").unwrap();
        assert_eq!(b.chord(), Some((KeyCode::Char('n'), KeyModifiers::CONTROL)));
    }

    #[test]
    fn parse_control_alias() {
        assert_eq!(
            parse_binding("Control+d").unwrap().chord(),
            Some((KeyCode::Char('d'), KeyModifiers::CONTROL))
        );
    }

    #[test]
    fn uppercase_letter_with_modifier_folds_to_lowercase_base() {
        // Greptile P1: `Ctrl+T` must parse to the lowercase base letter, since
        // a terminal delivers Ctrl+T as Char('t')+CONTROL (no Shift). Without
        // the fold this would be a silently-dead binding.
        let b = parse_binding("Ctrl+T").unwrap();
        assert_eq!(b.chord(), Some((KeyCode::Char('t'), KeyModifiers::CONTROL)));
        // It matches the runtime event and is identical to the lowercase form.
        assert!(matches_binding(
            &ev(KeyCode::Char('t'), KeyModifiers::CONTROL),
            &b
        ));
        assert_eq!(b, parse_binding("Ctrl+t").unwrap());
        // Same for Alt.
        assert_eq!(
            parse_binding("Alt+W").unwrap().chord(),
            Some((KeyCode::Char('w'), KeyModifiers::ALT))
        );
    }

    #[test]
    fn base_letter_parsing_is_case_insensitive_under_modifiers() {
        // Ctrl+G / Ctrl+g / CTRL+g all denote the same chord.
        let canonical = parse_binding("Ctrl+g").unwrap();
        assert_eq!(parse_binding("Ctrl+G").unwrap(), canonical);
        assert_eq!(parse_binding("ctrl+G").unwrap(), canonical);
    }

    #[test]
    fn coherence_cases_after_uppercase_fold() {
        // (1) Ctrl+T and Ctrl+t both match the runtime Ctrl+t event.
        let ctrl_t_event = ev(KeyCode::Char('t'), KeyModifiers::CONTROL);
        assert!(matches_binding(
            &ctrl_t_event,
            &parse_binding("Ctrl+T").unwrap()
        ));
        assert!(matches_binding(
            &ctrl_t_event,
            &parse_binding("Ctrl+t").unwrap()
        ));

        // (2) Alt+Shift+l still matches the runtime Char('L')+ALT event
        // (what e2e remap_001 sends as \x1bL) — the fold must not regress it.
        assert!(matches_binding(
            &ev(KeyCode::Char('L'), KeyModifiers::ALT),
            &parse_binding("Alt+Shift+l").unwrap()
        ));

        // (3) Shift+d and a bare "D" still resolve equivalently: both fold to
        // the Char('D')+NONE the terminal delivers for the D key.
        let d_event = ev(KeyCode::Char('D'), KeyModifiers::NONE);
        assert!(matches_binding(
            &d_event,
            &parse_binding("Shift+d").unwrap()
        ));
        assert!(matches_binding(&d_event, &parse_binding("D").unwrap()));
        let (dc, dm) = parse_binding("D").unwrap().chord().unwrap();
        let (sc, sm) = parse_binding("Shift+d").unwrap().chord().unwrap();
        assert_eq!(normalize_chord(dc, dm), normalize_chord(sc, sm));
    }

    #[test]
    fn parse_named_keys() {
        assert_eq!(
            parse_binding("Enter").unwrap().chord(),
            Some((KeyCode::Enter, KeyModifiers::NONE))
        );
        assert_eq!(
            parse_binding("Esc").unwrap().chord(),
            Some((KeyCode::Esc, KeyModifiers::NONE))
        );
        assert_eq!(
            parse_binding("escape").unwrap().chord(),
            Some((KeyCode::Esc, KeyModifiers::NONE))
        );
        assert_eq!(
            parse_binding("Space").unwrap().chord(),
            Some((KeyCode::Char(' '), KeyModifiers::NONE))
        );
        assert_eq!(
            parse_binding("Up").unwrap().chord(),
            Some((KeyCode::Up, KeyModifiers::NONE))
        );
    }

    #[test]
    fn parse_function_key() {
        assert_eq!(
            parse_binding("F1").unwrap().chord(),
            Some((KeyCode::F(1), KeyModifiers::NONE))
        );
        assert_eq!(
            parse_binding("Alt+Shift+f12").unwrap().chord(),
            Some((KeyCode::F(12), KeyModifiers::ALT | KeyModifiers::SHIFT))
        );
    }

    #[test]
    fn parse_printable_punctuation() {
        assert_eq!(
            parse_binding("/").unwrap().chord(),
            Some((KeyCode::Char('/'), KeyModifiers::NONE))
        );
        assert_eq!(
            parse_binding("?").unwrap().chord(),
            Some((KeyCode::Char('?'), KeyModifiers::NONE))
        );
    }

    #[test]
    fn parse_empty_is_unbound() {
        let b = parse_binding("").unwrap();
        assert!(b.is_unbound());
        assert_eq!(b.chord(), None);
        // whitespace-only is also unbound
        assert!(parse_binding("   ").unwrap().is_unbound());
    }

    #[test]
    fn parse_junk_is_rejected() {
        assert!(parse_binding("Hyper+x").is_err()); // unknown modifier
        assert!(parse_binding("Banana").is_err()); // unknown multi-char key
        assert!(parse_binding("Ctrl+Nope").is_err()); // unknown key after modifier
        assert!(parse_binding("F13").is_err()); // out-of-range function key
    }

    // ---- matches_binding --------------------------------------------------

    #[test]
    fn matches_only_the_bound_chord() {
        let b = parse_binding("Ctrl+n").unwrap();
        assert!(matches_binding(
            &ev(KeyCode::Char('n'), KeyModifiers::CONTROL),
            &b
        ));
        // wrong modifier
        assert!(!matches_binding(
            &ev(KeyCode::Char('n'), KeyModifiers::NONE),
            &b
        ));
        // wrong key
        assert!(!matches_binding(
            &ev(KeyCode::Char('m'), KeyModifiers::CONTROL),
            &b
        ));
        // extra modifier
        assert!(!matches_binding(
            &ev(
                KeyCode::Char('n'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT
            ),
            &b
        ));
    }

    #[test]
    fn shift_letter_matches_legacy_capital_event() {
        // "Alt+Shift+l" parses to (Char('l'), ALT|SHIFT) but a legacy
        // terminal delivers Alt+Shift+l as (Char('L'), ALT) — Shift folded
        // into the capital. Normalization must make these match.
        let b = parse_binding("Alt+Shift+l").unwrap();
        assert!(matches_binding(
            &ev(KeyCode::Char('L'), KeyModifiers::ALT),
            &b
        ));
        // and the enhanced-protocol form (Char('l'), ALT|SHIFT) matches too
        assert!(matches_binding(
            &ev(KeyCode::Char('l'), KeyModifiers::ALT | KeyModifiers::SHIFT),
            &b
        ));
        // a different letter does not
        assert!(!matches_binding(
            &ev(KeyCode::Char('K'), KeyModifiers::ALT),
            &b
        ));
    }

    #[test]
    fn notation_round_trips() {
        assert_eq!(parse_binding("Ctrl+t").unwrap().notation(), "Ctrl+t");
        assert_eq!(
            parse_binding("Alt+Shift+l").unwrap().notation(),
            "Alt+Shift+l"
        );
        assert_eq!(parse_binding("F1").unwrap().notation(), "F1");
        assert_eq!(parse_binding("?").unwrap().notation(), "?");
        assert_eq!(parse_binding("").unwrap().notation(), "");
        let c = KeybindingConfig::default();
        assert_eq!(c.notation(Action::NewPane), "Ctrl+n");
        assert_eq!(c.notation(Action::Help), "?");
    }

    #[test]
    fn unbound_matches_nothing() {
        let b = parse_binding("").unwrap();
        assert!(!matches_binding(
            &ev(KeyCode::Char('n'), KeyModifiers::CONTROL),
            &b
        ));
        assert!(!matches_binding(
            &ev(KeyCode::Enter, KeyModifiers::NONE),
            &b
        ));
    }

    // ---- defaults mirror today's hardcoded bindings -----------------------

    #[test]
    fn defaults_match_current_hardcoded_keys() {
        let c = KeybindingConfig::default();
        assert!(c.matches(
            Action::Dashboard,
            &ev(KeyCode::Char('d'), KeyModifiers::CONTROL)
        ));
        assert!(c.matches(
            Action::NewPane,
            &ev(KeyCode::Char('n'), KeyModifiers::CONTROL)
        ));
        assert!(c.matches(
            Action::ClosePane,
            &ev(KeyCode::Char('w'), KeyModifiers::CONTROL)
        ));
        assert!(c.matches(Action::Jump1, &ev(KeyCode::Char('1'), KeyModifiers::NONE)));
        assert!(c.matches(Action::Jump9, &ev(KeyCode::Char('9'), KeyModifiers::NONE)));
        assert!(c.matches(
            Action::MoveDown,
            &ev(KeyCode::Char('j'), KeyModifiers::NONE)
        ));
        assert!(c.matches(Action::MoveUp, &ev(KeyCode::Char('k'), KeyModifiers::NONE)));
        assert!(c.matches(
            Action::MoveLeft,
            &ev(KeyCode::Char('h'), KeyModifiers::NONE)
        ));
        assert!(c.matches(
            Action::MoveRight,
            &ev(KeyCode::Char('l'), KeyModifiers::NONE)
        ));
        assert!(c.matches(Action::Filter, &ev(KeyCode::Char('/'), KeyModifiers::NONE)));
        assert!(c.matches(Action::Rename, &ev(KeyCode::Char('r'), KeyModifiers::NONE)));
        assert!(c.matches(Action::Help, &ev(KeyCode::Char('?'), KeyModifiers::NONE)));
        assert!(c.matches(Action::FocusPane, &ev(KeyCode::Enter, KeyModifiers::NONE)));
        assert!(c.matches(Action::ClearFilter, &ev(KeyCode::Esc, KeyModifiers::NONE)));
        assert!(c.matches(
            Action::ApprovePermission,
            &ev(KeyCode::Char('y'), KeyModifiers::NONE)
        ));
        assert!(c.matches(
            Action::DenyPermission,
            &ev(KeyCode::Char('n'), KeyModifiers::NONE)
        ));
    }

    // ---- merge precedence -------------------------------------------------

    #[test]
    fn merge_user_override_wins_unspecified_keep_default() {
        let toml = r#"
[global]
new_pane = "Alt+Shift+l"
"#;
        let (c, warnings) = KeybindingConfig::from_toml_str(toml).unwrap();
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        // overridden
        assert!(c.matches(
            Action::NewPane,
            &ev(KeyCode::Char('l'), KeyModifiers::ALT | KeyModifiers::SHIFT)
        ));
        // old default no longer triggers it
        assert!(!c.matches(
            Action::NewPane,
            &ev(KeyCode::Char('n'), KeyModifiers::CONTROL)
        ));
        // unspecified action keeps its default
        assert!(c.matches(
            Action::ClosePane,
            &ev(KeyCode::Char('w'), KeyModifiers::CONTROL)
        ));
    }

    /// PRD #312: a config written before the layout toggle was removed still
    /// loads, and its warning says the action is gone and what replaces it
    /// rather than reading like a typo. The rest of the file still applies.
    #[test]
    fn removed_toggle_layout_is_ignored_with_a_readable_warning() {
        let toml = r#"
[global]
toggle_layout = "Alt+Shift+l"
new_pane = "Alt+n"
"#;
        let (c, warnings) = KeybindingConfig::from_toml_str(toml).unwrap();
        assert_eq!(warnings.len(), 1, "warnings: {warnings:?}");
        let w = &warnings[0];
        assert!(w.contains("[global] toggle_layout"), "{w}");
        assert!(w.contains("removed"), "{w}");
        assert!(w.contains("toggle_zoom"), "{w}");
        // The zoom it points at is the default chord, which works from a pane
        // too, not the command-mode-only plain letter.
        assert!(w.contains("Ctrl+z by default"), "{w}");
        assert!(!w.contains("unknown"), "{w}");
        assert!(c.matches(Action::NewPane, &ev(KeyCode::Char('n'), KeyModifiers::ALT)));
        // Nothing claims Ctrl+t any more.
        assert_eq!(
            c.action_for(&ev(KeyCode::Char('t'), KeyModifiers::CONTROL)),
            None
        );
        // A removed name is only removed in its own section.
        let (_, warnings) =
            KeybindingConfig::from_toml_str("[dashboard]\ntoggle_layout = \"x\"\n").unwrap();
        assert_eq!(warnings.len(), 1, "warnings: {warnings:?}");
        assert!(warnings[0].contains("unknown"), "{warnings:?}");
    }

    /// Issue #445: a config that still remaps the removed orchestration typing
    /// lock keeps loading, its warning says the lock is gone, and `Ctrl+e` is
    /// claimed by nothing, so it reaches the pane.
    #[test]
    fn removed_toggle_orchestration_lock_is_ignored_with_a_readable_warning() {
        let (c, warnings) =
            KeybindingConfig::from_toml_str("[global]\ntoggle_orchestration_lock = \"Alt+e\"\n")
                .unwrap();
        assert_eq!(warnings.len(), 1, "warnings: {warnings:?}");
        let w = &warnings[0];
        assert!(w.contains("[global] toggle_orchestration_lock"), "{w}");
        assert!(w.contains("removed"), "{w}");
        assert!(!w.contains("unknown"), "{w}");
        assert_eq!(
            c.action_for(&ev(KeyCode::Char('e'), KeyModifiers::CONTROL)),
            None
        );
    }

    #[test]
    fn merge_dashboard_section() {
        let toml = r#"
[dashboard]
help = "F1"
"#;
        let (c, warnings) = KeybindingConfig::from_toml_str(toml).unwrap();
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert!(c.matches(Action::Help, &ev(KeyCode::F(1), KeyModifiers::NONE)));
        assert!(!c.matches(Action::Help, &ev(KeyCode::Char('?'), KeyModifiers::NONE)));
    }

    #[test]
    fn unbind_via_empty_string() {
        let toml = r#"
[global]
new_pane = ""
"#;
        let (c, warnings) = KeybindingConfig::from_toml_str(toml).unwrap();
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert!(c.binding(Action::NewPane).is_unbound());
        assert!(!c.matches(
            Action::NewPane,
            &ev(KeyCode::Char('n'), KeyModifiers::CONTROL)
        ));
    }

    // ---- conflict detection (first-defined wins) --------------------------

    #[test]
    fn conflict_first_defined_wins() {
        // Bind both new_pane and close_pane to the same chord. new_pane is
        // earlier in canonical ACTIONS order, so it wins; close_pane is
        // unbound and a warning is produced.
        let toml = r#"
[global]
new_pane = "Ctrl+x"
close_pane = "Ctrl+x"
"#;
        let (c, warnings) = KeybindingConfig::from_toml_str(toml).unwrap();
        assert!(c.matches(
            Action::NewPane,
            &ev(KeyCode::Char('x'), KeyModifiers::CONTROL)
        ));
        assert!(c.binding(Action::ClosePane).is_unbound());
        assert_eq!(warnings.len(), 1, "warnings: {warnings:?}");
        assert!(warnings[0].contains("conflict"));
    }

    #[test]
    fn generate_config_conflicts_when_another_action_takes_g() {
        // Greptile R5 / PRD #40: generate-config is now a first-class action
        // (default `g`), so binding another dashboard action to `g` is caught
        // by conflict detection instead of silently double-firing. clear_filter
        // is earlier in canonical ACTIONS order than generate_config, so it
        // wins `g`; generate_config is unbound with a warning.
        let toml = r#"
[dashboard]
clear_filter = "g"
"#;
        let (c, warnings) = KeybindingConfig::from_toml_str(toml).unwrap();
        assert!(c.matches(
            Action::ClearFilter,
            &ev(KeyCode::Char('g'), KeyModifiers::NONE)
        ));
        assert!(
            c.binding(Action::GenerateConfig).is_unbound(),
            "generate_config must lose its default 'g' to the earlier clear_filter binding"
        );
        assert_eq!(
            warnings.iter().filter(|w| w.contains("conflict")).count(),
            1,
            "expected exactly one conflict warning: {warnings:?}"
        );
        // Dispatch is unique: only one action fires for the `g` event.
        assert_eq!(
            c.action_for(&ev(KeyCode::Char('g'), KeyModifiers::NONE)),
            Some(Action::ClearFilter)
        );
    }

    #[test]
    fn generate_config_default_is_g() {
        let c = KeybindingConfig::default();
        assert!(c.matches(
            Action::GenerateConfig,
            &ev(KeyCode::Char('g'), KeyModifiers::NONE)
        ));
        assert_eq!(c.notation(Action::GenerateConfig), "g");
    }

    #[test]
    fn conflict_with_default_binding() {
        // Rebind move_up onto move_down's default ("j"). move_down is earlier,
        // so it keeps "j" and the user's move_up override is dropped.
        let toml = r#"
[dashboard]
move_up = "j"
"#;
        let (c, warnings) = KeybindingConfig::from_toml_str(toml).unwrap();
        assert!(c.matches(
            Action::MoveDown,
            &ev(KeyCode::Char('j'), KeyModifiers::NONE)
        ));
        assert!(c.binding(Action::MoveUp).is_unbound());
        assert_eq!(warnings.len(), 1, "warnings: {warnings:?}");
        assert!(warnings[0].contains("conflict"));
    }

    #[test]
    fn no_false_conflict_between_unbound_actions() {
        // Two actions unbound to "" must NOT be reported as conflicting.
        let toml = r#"
[global]
new_pane = ""
close_pane = ""
"#;
        let (c, warnings) = KeybindingConfig::from_toml_str(toml).unwrap();
        assert!(c.binding(Action::NewPane).is_unbound());
        assert!(c.binding(Action::ClosePane).is_unbound());
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    }

    #[test]
    fn binding_to_ctrl_c_is_warned_and_left_unbound() {
        // Greptile P2: Ctrl+C is the hardcoded non-overridable quit trigger,
        // so any action bound to it is dead. Such a config must still PARSE
        // (the deck must launch — e2e safety/001,002 rely on this) but the
        // action is left unbound with a warning, and Ctrl+C is never claimable
        // by config.
        let toml = r#"
[global]
new_pane = "Ctrl+C"
"#;
        let (c, warnings) = KeybindingConfig::from_toml_str(toml).unwrap();
        assert!(
            c.binding(Action::NewPane).is_unbound(),
            "an action bound to Ctrl+C must be left unbound"
        );
        assert!(
            !c.matches(
                Action::NewPane,
                &ev(KeyCode::Char('c'), KeyModifiers::CONTROL)
            ),
            "Ctrl+C must never be claimable by config"
        );
        assert_eq!(
            warnings
                .iter()
                .filter(|w| w.contains("Ctrl+C") && w.contains("new_pane"))
                .count(),
            1,
            "expected exactly one Ctrl+C reservation warning: {warnings:?}"
        );
        // No action matches a Ctrl+C event under the merged config.
        assert_eq!(
            c.action_for(&ev(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            None
        );
    }

    #[test]
    fn lowercase_ctrl_c_binding_also_reserved() {
        // The lowercase spelling resolves to the same reserved chord.
        let toml = r#"
[dashboard]
move_left = "Ctrl+c"
"#;
        let (c, warnings) = KeybindingConfig::from_toml_str(toml).unwrap();
        assert!(c.binding(Action::MoveLeft).is_unbound());
        assert!(warnings.iter().any(|w| w.contains("Ctrl+C")));
    }

    #[test]
    fn normalized_equivalent_bindings_conflict_and_dispatch_is_unique() {
        // "Shift+d" -> (Char('d'), SHIFT) and "D" -> (Char('D'), NONE) are
        // distinct as written but fold to the SAME normalized event the
        // terminal delivers. Conflict detection must catch this (it dedups on
        // the normalized chord, matching matches_binding) so they don't both
        // fire. dashboard is earlier in ACTIONS order, so it wins; new_pane is
        // unbound.
        let toml = r#"
[global]
dashboard = "Shift+d"
new_pane = "D"
"#;
        let (c, warnings) = KeybindingConfig::from_toml_str(toml).unwrap();
        assert!(c.matches(
            Action::Dashboard,
            &ev(KeyCode::Char('D'), KeyModifiers::NONE)
        ));
        assert!(
            c.binding(Action::NewPane).is_unbound(),
            "later normalized-equivalent binding must be unbound, not silently co-firing"
        );
        // PRD #2662 M9e: `remove_deck`'s default is `D` too, which adds its
        // own warning; this test is about the one naming `new_pane`.
        assert_eq!(
            warnings
                .iter()
                .filter(|w| w.contains("conflict") && w.contains("'new_pane'"))
                .count(),
            1,
            "exactly one conflict warning for new_pane expected: {warnings:?}"
        );

        // (b) dispatch yields AT MOST ONE action for the colliding event, in
        // both the capital-letter and Shift+letter encodings a terminal might
        // send.
        for event in [
            ev(KeyCode::Char('D'), KeyModifiers::NONE),
            ev(KeyCode::Char('d'), KeyModifiers::SHIFT),
        ] {
            let matched: Vec<Action> = ACTIONS
                .iter()
                .map(|s| s.action)
                .filter(|&a| c.matches(a, &event))
                .collect();
            assert_eq!(
                matched,
                vec![Action::Dashboard],
                "exactly one action may fire for {event:?}, got {matched:?}"
            );
            assert_eq!(c.action_for(&event), Some(Action::Dashboard));
        }
    }

    // ---- unknown action ignored -------------------------------------------

    #[test]
    fn unknown_action_ignored_with_warning() {
        let toml = r#"
[global]
teleport = "Ctrl+z"

[dashboard]
move_down = "k"
"#;
        let (c, warnings) = KeybindingConfig::from_toml_str(toml).unwrap();
        // the known override still applied
        assert!(c.matches(
            Action::MoveDown,
            &ev(KeyCode::Char('k'), KeyModifiers::NONE)
        ));
        // unknown produced exactly one warning
        let unknowns: Vec<_> = warnings.iter().filter(|w| w.contains("unknown")).collect();
        assert_eq!(unknowns.len(), 1, "warnings: {warnings:?}");
        assert!(unknowns[0].contains("teleport"));
    }

    #[test]
    fn unknown_section_warns_but_valid_sections_still_apply() {
        // Greptile R7: a typo'd top-level section ([globale]) must not silently
        // drop — it warns and is ignored, while a valid [dashboard] section is
        // still applied. Also covers wrong-case ([Global]).
        let toml = r#"
[globale]
new_pane = "Alt+p"

[Global]
close_pane = "Alt+x"

[dashboard]
move_down = "k"
"#;
        let (c, warnings) = KeybindingConfig::from_toml_str(toml).unwrap();
        // The valid [dashboard] binding still took effect.
        assert!(c.matches(
            Action::MoveDown,
            &ev(KeyCode::Char('k'), KeyModifiers::NONE)
        ));
        // new_pane / close_pane keep their defaults (the typo'd sections were
        // ignored, not applied).
        assert!(c.matches(
            Action::NewPane,
            &ev(KeyCode::Char('n'), KeyModifiers::CONTROL)
        ));
        assert!(c.matches(
            Action::ClosePane,
            &ev(KeyCode::Char('w'), KeyModifiers::CONTROL)
        ));
        // One warning per unknown section, each naming it.
        let section_warnings: Vec<_> = warnings.iter().filter(|w| w.contains("section")).collect();
        assert_eq!(section_warnings.len(), 2, "warnings: {warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("globale")));
        assert!(warnings.iter().any(|w| w.contains("Global")));
    }

    #[test]
    fn invalid_notation_keeps_default_with_warning() {
        let toml = r#"
[global]
new_pane = "Banana"
"#;
        let (c, warnings) = KeybindingConfig::from_toml_str(toml).unwrap();
        // default retained
        assert!(c.matches(
            Action::NewPane,
            &ev(KeyCode::Char('n'), KeyModifiers::CONTROL)
        ));
        assert_eq!(warnings.len(), 1, "warnings: {warnings:?}");
        assert!(warnings[0].contains("invalid"));
    }

    #[test]
    fn malformed_toml_is_err() {
        assert!(KeybindingConfig::from_toml_str("this is not = = toml [[[").is_err());
    }

    #[test]
    fn empty_toml_is_all_defaults() {
        let (c, warnings) = KeybindingConfig::from_toml_str("").unwrap();
        assert!(warnings.is_empty());
        assert!(c.matches(
            Action::NewPane,
            &ev(KeyCode::Char('n'), KeyModifiers::CONTROL)
        ));
    }

    #[test]
    fn action_for_returns_first_match() {
        let c = KeybindingConfig::default();
        assert_eq!(
            c.action_for(&ev(KeyCode::Char('n'), KeyModifiers::CONTROL)),
            Some(Action::NewPane)
        );
        // An UNBOUND chord resolves to nothing. This used to use `Ctrl+z`,
        // which PRD #313 claimed for `toggle_zoom`; `Ctrl+q` is the stand-in
        // because no `ActionSpec` names it. If a future PRD binds it, swap in
        // another free chord rather than deleting the case — the point is that
        // `action_for` reports `None` rather than a nearest match.
        assert_eq!(
            c.action_for(&ev(KeyCode::Char('q'), KeyModifiers::CONTROL)),
            None
        );
    }
}
