//! PRD #819 M7 — rule 12: a regression tripwire over the desktop crate's
//! production sources.
//!
//! # What this is, and what it is NOT
//!
//! **This is a regression tripwire. It is not enforcement, and it is not a
//! security boundary.** Say that plainly wherever it is described, because the
//! PRD's first draft called it enforcement and the security audit was right to
//! object.
//!
//! `desktop/src-tauri/Cargo.toml` carries `dot-agent-deck = { path = "../.." }`,
//! so **every** `pub` item in the root crate is callable from the desktop crate.
//! That is why `load_project_config` was reachable from the desktop's
//! `lib.rs` at all. Removing today's calls does not remove the reachability, so
//! after PRD #819 nothing but this rule stands between the invariant — *the
//! client resolves no project against a filesystem* — and the next feature
//! reintroducing a client-side project read.
//!
//! What a source rule can catch is what a source rule can see. It **cannot**
//! catch:
//!
//! * a **root-crate wrapper with an innocuous name** — a new `pub fn` in an
//!   already-allowlisted module that calls `load_project_config` internally.
//!   This is the shape most likely to happen by accident, it is pinned by
//!   [`tests::a_root_crate_wrapper_with_an_innocuous_name_is_not_caught`], and
//!   it is the honest headline of this residual;
//! * a **macro** that expands to a forbidden path (syn does not expand macros);
//! * an **already-imported module gaining a new method** that reads project
//!   state — the import is allowlisted, so the call is invisible here;
//! * a **trait method** brought in by an allowlisted `use`;
//! * anything reached through `std::fs` by a path this rule has no literal for.
//!
//! Only removing the desktop's dependency on the full root crate gives
//! compiler-enforced reachability, and that is issue #176 M1.1 — out of scope
//! for PRD #819 and named in its Out of Scope for this reason.
//!
//! # What it does catch
//!
//! Rust is **parsed**, not substring-matched, so a comment or a string literal
//! that merely names a forbidden symbol is not a violation and a sweep that
//! produces noise does not get disabled. Four findings, each a
//! [`FindingKind`]:
//!
//! 1. `root-module` — a `use dot_agent_deck::<m>::…` or a qualified
//!    `dot_agent_deck::<m>::…` path where `<m>` is not on
//!    [`ALLOWED_ROOT_MODULES`]. This is the **positive** half: the rule states
//!    the boundary the production desktop is allowed to reach across, rather
//!    than blacklisting today's four names and going stale the moment a fifth
//!    appears.
//! 2. `forbidden-symbol` — any path segment naming one of
//!    [`FORBIDDEN_SYMBOLS`], wherever it appears: an import, an alias
//!    (`use … as pc` still names `project_config` in the path), a grouped or
//!    multi-line import, or a fully qualified call with no import at all.
//! 3. `project-state-literal` — a string literal carrying one of
//!    [`PROJECT_STATE_LITERALS`]. A client that names the project's own state
//!    files is a client that knows where they are.
//! 4. `cwd-fallback` — `std::env::current_dir`, the fallback
//!    `desktop_project_cwd()` used to guess a project from the process's own
//!    working directory. That guess is the exact defect PRD #819 exists to
//!    remove: on a remote daemon it resolves against the wrong filesystem and
//!    is silently wrong.
//!
//! **Measured, not assumed.** `docs/develop/e2e-lanes.md`'s note ("`--workspace`
//! on all three aliases, and the fast-tier exceptions") is that linkage-check's
//! assertions are runtime-only — the compile half is already covered by
//! `cargo clippy --workspace --all-targets`, so a rule gutted to `Vec::new()`
//! stays green. Appending an aliased import, an aliased call, a `format!`-wrapped
//! `.dot-agent-deck.toml` and a `std::env::current_dir()` to
//! `desktop/src-tauri/src/terminal.rs` and running `cargo xtask linkage-check`
//! reported **all five** finding shapes at their own line numbers; reverting the
//! file returned the check to green.
//!
//! Scope is **production code only**. Items under a `#[cfg(test)]` are skipped:
//! the desktop crate's test modules legitimately build project fixtures, and a
//! rule that failed on them would be worked around rather than obeyed.
//!
//! # The allowlist, and why a stale entry is a failure
//!
//! This rule landed *before* PRD #819 M6 (the desktop launch flow), so it went
//! up against a tree that still violated it. Those violations were enumerated
//! in [`PENDING_M6`] rather than the rule being weakened to let them through —
//! the difference matters, because a weakened rule catches nothing new either.
//!
//! An allowlist entry that matches **no** finding is itself a failure, and that
//! forcing function has now fired: **M6 landed, [`PENDING_M6`] is empty**, and
//! the check went red on ten stale entries until they were deleted along with
//! the reads they excused. The allowlist mechanism stays because the property is
//! what makes an allowlist safe to have at all — an excuse cannot quietly
//! outlive what it excused.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use proc_macro2::{TokenStream, TokenTree};
use syn::visit::Visit;

/// Repo-relative root of the sources this rule covers.
const DESKTOP_SRC: &str = "desktop/src-tauri/src";

/// The rule sentence, quoted in every failure so the reader is not left to
/// infer what was violated from a symbol name.
pub const DESKTOP_BOUNDARY_RULE: &str = "client-side project resolution in the desktop crate — the client resolves no project \
     against a filesystem (PRD #819). This is a regression TRIPWIRE, not enforcement and not a \
     security boundary: the desktop path-depends on the whole root crate, so a wrapper with an \
     innocuous name bypasses it. Ask the daemon (list-projects / resolve-project / \
     prepare-orchestration) instead of reading the project here";

/// The **positive** boundary: root-crate modules the production desktop may
/// reach across.
///
/// Derived from what `desktop/src-tauri/src/` imports today, minus the two this
/// PRD is removing. Adding a module here is a deliberate widening of the
/// boundary and should be argued in the PR that does it — which is the point of
/// stating the allowed set rather than the forbidden one.
const ALLOWED_ROOT_MODULES: &[&str] = &[
    // PRD #2374, argued rather than added quietly. The desktop names the
    // agent cards' WIRE types here — `AgentCardList`, `AgentCardEntry` and
    // `CardActionResult` — which it passes to the webview as the daemon sent
    // them (CLAUDE.md rule 18: the desktop computes nothing about a card). A
    // desktop-side copy of those shapes would be a second definition to keep
    // in step with the daemon's. The module also holds the daemon's card
    // store, which reads the USER config's `[catalog]` (never a project's) and
    // which the desktop does not call. Checked against this rule's lines: it
    // resolves no project, names no FORBIDDEN_SYMBOL or project-state literal,
    // and contains no `std::env::current_dir` — all zero for it.
    "agent_cards",
    // PRD #1886 part B, argued rather than added quietly, on `agent_cards`'
    // terms above. The desktop names the WIRE type `AgentPermissionState` (the
    // deck's one-time "Let agents stop the deck?" question and its stored
    // answer), which it passes to the webview as the daemon sent it, and the
    // question's words (`TITLE`, `KEEP_LABEL`, `ALLOW_LABEL`) its test pins
    // the webview's copy to, so both clients say the same thing (CLAUDE.md
    // rule 22). The module also holds the daemon's answer store, which reads
    // and writes `answers.json` under the DAEMON's state root (never a
    // project's) and which the desktop does not call. Checked against this
    // rule's lines: it resolves no project, names no FORBIDDEN_SYMBOL or
    // project-state literal, and contains no `std::env::current_dir` — all
    // zero for it.
    "agent_permissions",
    "agent_pty",
    "agent_registry",
    // PRD #211, argued rather than added quietly, on the star reminder's
    // terms (`star_prompt` below). The desktop's Antigravity experimental
    // notice names the words the TUI's notice shows (`TITLE`, `BODY`, the
    // three choices, `issues_display`, `open_issues_message`) and the
    // new-issue page Open issues opens, so both clients say the same thing in
    // the same words (CLAUDE.md rule 22). The notice's state is
    // `config::AntigravityNoticeState`, already allowlisted with `config`: by
    // default a per-user file in the user's config directory, resolved from no
    // project (`DOT_AGENT_DECK_ANTIGRAVITY_NOTICE` can point it elsewhere).
    // Checked against this rule's lines: the module holds constants and
    // `format!` calls; it reads no file, resolves no project, names no
    // FORBIDDEN_SYMBOL or project-state literal, and contains no
    // `std::env::current_dir` — all zero for it.
    "antigravity_notice",
    // PRD #1223 M7, argued rather than added quietly. The desktop names ONE
    // item here, `AuthoringKind` — the closed wire enum `StartAgent`'s
    // `authoring_kind` carries — because `DaemonClient::start_authoring_agent`
    // takes it, and because decoding the webview's kind straight into it is
    // what makes an unknown kind a decode error rather than a plain start with
    // no seed. A desktop-side copy of the enum would be a second list to keep
    // in step with the daemon's.
    //
    // The module's seed text and `compose_*_seed` functions are NOT something
    // the desktop calls: the daemon composes and delivers the seed (PRD #1223's
    // "the seeds move to the daemon"), so a desktop call to them would be the
    // drift #1043 describes even though it crosses none of this rule's lines.
    // Checked against those lines: the module resolves no project, reads no
    // file at all, names no FORBIDDEN_SYMBOL or project-state literal, and
    // contains no `std::env::current_dir` — all zero for it.
    "authoring_seeds",
    // PRD #2662 M9d, argued rather than added quietly. Add a deck's first step
    // turns Start the agent off for a command that carries an option letting
    // the cluster setup agent run commands without asking, before the daemon
    // is asked, in the daemon's own words (`in_start`, `refusal`), so both read
    // the command with one implementation. They can still answer differently
    // for Devin, whose mode the daemon also reads from its own environment,
    // which the app's need not match; the daemon's refusal is the one that
    // holds. Checked against this rule's lines: the module reads a command
    // string, an environment it is handed and one variable of its process's
    // environment, reads no file, resolves no project, names no
    // FORBIDDEN_SYMBOL or project-state literal, and contains no
    // `std::env::current_dir` — all zero for it.
    "blanket_approval",
    "build_id",
    // Issue #2399 (PR #2491 scope extension, PRD #2374 decision 2026-11-24),
    // argued rather than added quietly, on `agent_cards`' terms above. The
    // desktop's Card actions editor names the editor's WIRE types here —
    // `CatalogActionEdit`, `CatalogActionInput` and `EditableCardCatalog` —
    // which it passes between the webview and the daemon as they are (the
    // daemon validates and writes; CLAUDE.md rule 18). A desktop-side copy of
    // those shapes would be a second definition to keep in step with the
    // daemon's. The module also holds the catalog reader and the editor's
    // writer, which act on the USER config the daemon reads (never a
    // project's), and the desktop's production code calls neither. Checked
    // against this rule's lines: it resolves no project, names no
    // FORBIDDEN_SYMBOL or project-state literal, and contains no
    // `std::env::current_dir` — all zero for it.
    "card_catalog",
    // PRD #2662 M9b, argued rather than added quietly. The desktop opens a
    // deck in a Kubernetes cluster through this module's supervised
    // `kubectl port-forward` and pinned TLS link, as the second kind of
    // `TunnelLease`, and lists the decks from its registry
    // (`cluster-decks.toml`, the USER config `remote add --kubernetes`
    // writes). A desktop-side copy would be a second link to keep in step
    // with the one the TUI's `connect` and the deck's listener use. Checked
    // against this rule's lines: the module resolves no project, reads no
    // project state file (its files are that registry, and the deck's own
    // link certificates, which only the daemon's listener reads), names no
    // FORBIDDEN_SYMBOL or project-state literal, and contains no
    // `std::env::current_dir` — all zero for it.
    "cluster_link",
    // PRD #2662 M9d, argued rather than added quietly. Set it up by hand runs
    // on this computer, as the TUI's does: the desktop reads the shared form,
    // tools, install and readiness (`cluster_setup`) and the check's report
    // (`cluster_deck_cli`'s `Report` and `check::run`) so both clients check
    // and install through one implementation in the same words (CLAUDE.md
    // rules 18 and 22). They run `kubectl` and `helm` with the user's
    // kubeconfig and write the deck's values file and `cluster-decks.toml`
    // entry in the USER config, never a project's. Checked against this
    // rule's lines: neither module resolves a project, names a
    // FORBIDDEN_SYMBOL or project-state literal, or contains
    // `std::env::current_dir` — all zero for both.
    "cluster_deck_cli",
    "cluster_setup",
    "config",
    "daemon_attach",
    "daemon_client",
    "daemon_protocol",
    // Issue #1490, argued rather than added quietly. `daemon_start` is the ONE
    // start procedure and the ONE "why is this deck not connected" decision
    // every client calls (PRD #1487's D1, applied to starting), so the
    // desktop's Start daemon has to reach it — a desktop-side copy of the
    // probe, the Start-versus-Reconnect rule or the failure classification is
    // the second copy of a policy the module exists to keep single. The
    // desktop names `DisconnectedReason`, `StartOutcome` and its problem
    // types, and `start_local` / `start_remote` with their probes. It starts a
    // daemon, it does not resolve a project: a local deck is probed at its
    // socket and started through `daemon_attach`'s lazy-spawn (already
    // allowlisted), a remote one over ssh through `remote_daemon`'s
    // `SshDaemonPort` (allowlisted below). Checked
    // against this rule's lines: the module resolves no project, reads no
    // project state file, names no FORBIDDEN_SYMBOL or project-state literal,
    // and contains no `std::env::current_dir` — all zero for it.
    "daemon_start",
    "daemon_stop",
    // PRD #1487 M5, argued rather than added quietly. `daemon_upgrade` is the
    // ONE upgrade procedure every client calls (the PRD's D1: no client
    // carries its own upgrade policy), so the desktop's Upgrade and Replace
    // daemon have to reach it — a desktop-side copy of the procedure, the
    // newer-only offer rule or the outcome type is exactly the third copy of a
    // policy about stopping somebody's agents that the PRD exists to prevent.
    // The desktop names its result and progress types, `upgrade_offer`, the
    // `RestartDecider` seam it answers through a dialog, and the production
    // installers and daemon ports. Checked against this rule's lines: the
    // module resolves no project, reads no project state file, names no
    // FORBIDDEN_SYMBOL or project-state literal, and contains no
    // `std::env::current_dir` — all zero for it. (It calls
    // `std::env::current_exe` once, in `NoInstall`, to name the client's own
    // binary; that is not a project read.)
    "daemon_upgrade",
    // Issue #1600, argued with `daemon_upgrade` above. `daemon_upgrade_batch`
    // is the ONE Upgrade all batch every client calls — which decks it
    // upgrades, that one fails without stopping the rest, and the words each
    // deck's result is shown in — so the desktop's Upgrade all has to reach
    // it rather than carry a fourth copy. The desktop names its plan, report
    // and event types, `RemoteBatchDeck` (one deck-list row reached over ssh,
    // as `daemon_upgrade`'s installers are), `check_all` and `run_plan`.
    // Checked against this rule's lines: the module resolves no project,
    // reads no project state file (it reads only the deck list, through
    // `remote`), names no FORBIDDEN_SYMBOL or project-state literal, and
    // contains no `std::env::current_dir` — all zero for it.
    "daemon_upgrade_batch",
    // Issue #1350, argued rather than added quietly. `deck_list` reads and
    // edits `remotes.toml`, the user's list of WHICH daemons to connect to —
    // the CLI's `connect` registry, which the desktop now shares as its deck
    // list. That list is the client's by definition: it names the daemons, so
    // no daemon can be asked for it, and a daemon holding it would have to be
    // reached before the client knew where it was. It is not a project either:
    // the file is a per-user config file resolved from the user's config
    // directory (or `DOT_AGENT_DECK_REMOTES`), never from a project directory.
    //
    // CLAUDE.md rule 18 and #1350 put the format in ONE library in the root
    // crate so the two clients cannot drift; a desktop-side copy of it would be
    // the second list this rule's neighbours exist to prevent. Checked against
    // this rule's lines: the module resolves no project, reads no project state
    // file, names no FORBIDDEN_SYMBOL or project-state literal, and contains no
    // `std::env::current_dir` — all zero for it.
    "deck_list",
    // Issue #1965, argued rather than added quietly. The desktop names
    // `EndedRole`, the wire record of an orchestration role whose agent exited
    // (`ListAgents`' `ended_roles` and the `role_ended` broadcast), and its
    // `reason` / `headline`, the words both clients show for it (CLAUDE.md rule
    // 22). A desktop-side copy would be a second definition of the record and
    // a second list of its words, the drift `tests/fixtures/ended-role.json`
    // exists to catch. Checked against this rule's lines: the module is a serde
    // type, its words and a sanitiser; it reads no file, resolves no project,
    // names no FORBIDDEN_SYMBOL or project-state literal, and contains no
    // `std::env::current_dir` — all zero for it.
    "ended_role",
    "event",
    // Issue #1198, argued rather than added quietly. The desktop names two
    // things here: the six `show_desktop_*` wrappers, one per surface the
    // app hides behind the `experimental` flag (CLAUDE.md rule 9 puts every
    // gate behind a wrapper in this module, so a desktop-side copy of the
    // flag read would be the second list the rule exists to prevent), and
    // `init_from_process_env`, which resolves the flag for this process.
    //
    // That entry point is the one the desktop may call, and it crosses none
    // of this rule's lines: it reads `DOT_AGENT_DECK_EXPERIMENTAL` and the
    // file `DOT_AGENT_DECK_FEATURES_CONFIG` names outright, takes no project
    // directory, walks nowhere and never calls `std::env::current_dir`.
    //
    // The module ITSELF is not that clean, and saying so is the point of
    // arguing the entry: `init_and_watch` — the TUI's and the daemon's entry
    // point — resolves the flag against a project directory its caller walked
    // to, and a desktop call to it would be the client-side project read PRD
    // #819 removed. The first commit that wired the desktop did exactly that
    // (with a `current_dir` walk, which the `cwd-fallback` finding caught).
    // With this entry allowlisted, a desktop call to `init_and_watch` is the
    // "root-crate wrapper with an innocuous name" residual this file's header
    // already admits: nothing here would catch it.
    "features",
    // PRD #2557 (review of 2026-11-28, round 6, B1/S1), argued rather than
    // added quietly. The desktop runs the daemon's own `validate_view` on each
    // listed view before the webview sees it, and holds the listing's other
    // fields to the catalog's bounds (`MAX_*`, `valid_id`), so a buggy, older
    // or hostile daemon cannot hand the webview what the daemon itself would
    // refuse — and the desktop keeps no second copy of the catalog's rules.
    // Checked against this rule's lines: the module is the catalog, its
    // validator and its text policy; it reads no file, resolves no project,
    // names no FORBIDDEN_SYMBOL or project-state literal, and contains no
    // `std::env::current_dir` — all zero for it.
    "fleet_view",
    // PRD #2557, argued rather than added quietly. The desktop's Fleet view
    // reads the shapes the shared client answers `list-fleet-views`,
    // `request-fleet-view` and `fleet-control` with (`FleetViewList`,
    // `FleetDispatcher`, `FleetCheckedRef`, …) and calls `doorbell_dispatcher`
    // to tell a fleet-view doorbell from a card's, so it never keeps a second
    // definition of the daemon's wire or of its doorbell marker. The module
    // also holds the daemon's in-memory store and verbs, which the desktop
    // does not call. Checked against this rule's lines: it resolves no
    // project, reads no file, names no FORBIDDEN_SYMBOL or project-state
    // literal, and contains no `std::env::current_dir` — all zero for it.
    "fleet_view_store",
    // Issue #2616, argued rather than added quietly. The desktop's PR browser
    // checks a fleet view's commit address with `is_github_owner` and
    // `is_github_repo_name`, the grammar the deck checks references with, so
    // the two clients and the daemon agree on which owner and repository
    // names are GitHub's. A desktop-side copy would be a second grammar to
    // keep in step. The module was split out of `github_refs` for exactly
    // this rule, as `pull_request_info` was out of `pull_request`:
    // `github_refs` parses card fields and stays off this list. Checked
    // against this rule's lines: three `&str -> bool` predicates, no I/O, no
    // project, no FORBIDDEN_SYMBOL or project-state literal, and no
    // `std::env::current_dir` — all zero for it.
    "github_names",
    // PRD #1666 part 3 (Q15-2), argued rather than added quietly. This rule
    // allows a MODULE, so the entry admits every `pub` item in
    // `inbox_display`, not only the one the desktop names today:
    // `input_rejected`, the words both clients show when the daemon refuses
    // a pane's typed input (CLAUDE.md rule 22). A desktop-side copy would be
    // a second list of those words, the drift the shared
    // `tests/fixtures/inbox-display.json` exists to catch. Checked against
    // this rule's lines: the module is display words and their mapping,
    // reads no file, resolves no project, names no FORBIDDEN_SYMBOL or
    // project-state literal, and contains no `std::env::current_dir` — all
    // zero for it. A second item the desktop starts calling from it needs the
    // same argument made here for that item, since nothing in this rule
    // would stop it.
    "inbox_display",
    // PRD #1790 stage 2, argued rather than added quietly. The desktop names
    // the interrupted work WIRE types here — `InterruptedList`,
    // `InterruptedShow`, `ReclaimOutcome` and `DismissOutcome` — which the
    // shared `DaemonClient` returns and the desktop passes to the webview as
    // the daemon sent them (CLAUDE.md rule 18: the daemon derives the list,
    // the desktop computes nothing about it). A desktop-side copy of those
    // shapes would be a second definition to keep in step with the daemon's.
    // The module also holds the daemon's pure derivation from its own work
    // journal (the daemon's state directory, never a project's), which the
    // desktop does not call. Checked against this rule's lines: it resolves no
    // project, opens no file, names no FORBIDDEN_SYMBOL or project-state
    // literal, and contains no `std::env::current_dir` — all zero for it.
    "interrupted_work",
    // PRD #1790 PR C, argued rather than added quietly. The desktop's
    // production code names ONE item here, `display_reason`: the bound and
    // scrub the TUI's card applies to the record's `restore_warning` before
    // showing it, so a buggy, older or hostile daemon's reason reaches both
    // clients as the same one clean line (CLAUDE.md rule 22) and the desktop
    // keeps no second copy of the bound. The module's other items — the
    // launch shim's mark, the hook's evidence and the daemon's per-launch
    // decision — are not something the desktop calls. Checked against this
    // rule's lines: it resolves no project, reads no project state file (only
    // the deck's own environment variables, in the hook's and the shim's
    // halves), names no FORBIDDEN_SYMBOL or project-state literal, and
    // contains no `std::env::current_dir` — all zero for it.
    "launch_mark",
    // Issue #1635, argued rather than added quietly, with `self_upgrade`
    // below. The desktop names ONE item here, `capture_login_shell_path`: a
    // GUI app's own `PATH` usually lacks the user's shell setup, so finding the
    // `dot-agent-deck` CLI installed beside the app, and the `brew`, `gh` and
    // `pkexec` an upgrade uses, needs the login shell's `PATH`. It is the same
    // capture the daemon runs at start; a desktop-side copy would be a second
    // copy of the `-ilc` sentinel parsing. It runs the user's `$SHELL`, which
    // reads the user's own dotfiles and no project's. Checked against this
    // rule's lines: it resolves no project, reads no project state file, names
    // no FORBIDDEN_SYMBOL or project-state literal, and contains no
    // `std::env::current_dir` — all zero for it.
    "login_shell",
    "platform",
    // PRD #1401, argued rather than added quietly. The desktop names
    // `PullRequestInfo` here — the type `SessionSnapshot.pull_request` carries,
    // which `dto::DesktopAgent` copies through to the webview as is — so the
    // pull request badge has one shape on both clients. The module is the
    // value's shape and nothing else, split out of `pull_request` for exactly
    // this rule: `pull_request` is the daemon's resolver, which runs `git` and
    // `gh` against each session's working directory, and stays off this list.
    // Checked against this rule's lines: three serde types, no function, no
    // I/O, no project, no FORBIDDEN_SYMBOL or project-state literal, and no
    // `std::env::current_dir` — all zero for it.
    "pull_request_info",
    // PRD #1497, argued rather than added quietly. Reading mode names ONE item
    // here, `NOTIFICATION_TYPE_METADATA_KEY`: it tells a Claude-shaped
    // permission prompt from the other `WaitingForInput` notifications on the
    // agent's status stream, so a permission prompt is announced and an idle
    // reminder is not. A desktop-side copy of the key's spelling would be a
    // second copy to keep in step with the hook that writes it. Checked
    // against this rule's lines: the module holds metadata keys, reason types
    // and the rule for lifting a block; it resolves no project, reads no file
    // at all, names no FORBIDDEN_SYMBOL or project-state literal, and contains
    // no `std::env::current_dir` — all zero for it.
    "quota_block",
    // PRD #1542, argued rather than added quietly. The desktop names the
    // pending-question model the daemon carries on the snapshot
    // (`PendingQuestion` and its parts, read to project it for the webview;
    // PRD #2875 removed the answer types it also named). These are wire
    // types: a desktop-side copy would be a second
    // definition of the contract to keep in step with the daemon's (CLAUDE.md
    // rule 18). The module's producer helpers (`claude_permission_request` and
    // the rest) build questions from hook payloads and are the daemon's and the
    // hook's to call, not the desktop's. Checked against this rule's lines: the
    // module resolves no project, reads no file, names no FORBIDDEN_SYMBOL or
    // project-state literal, and contains no `std::env::current_dir` — all
    // zero for it.
    "question",
    // PRD #741 M6, argued rather than added quietly. The desktop's settings
    // schema is built from this module's validating ssh-argument newtypes
    // (`Hostname`, `SshUser`, `KeyPath`, `HostAlias`, `RemoteSocketPath`), and
    // it has to be: `desktop_settings_secrets`'s ALLOWED_FIELD_TYPES refuses
    // `String`, so an endpoint field can only be a type whose `Deserialize`
    // bounds and charset-checks it. Two required gates therefore point at each
    // other, and this entry is what lets the schema satisfy both.
    //
    // It crosses none of the four things this rule looks for: the module
    // resolves no project, reads no project state file, names no
    // FORBIDDEN_SYMBOL, and contains no `std::env::current_dir` — and the
    // `cwd-fallback` finding still applies to anything the desktop crate itself
    // writes, since this rule scans `desktop/src-tauri/src` and not `src/`.
    // What it does contain beyond the newtypes is the `ssh -N -L` transport,
    // which is the endpoint's own connection and the thing PRD #741 exists to
    // give the desktop.
    "remote_tunnel",
    // PRD #741 M10, argued rather than added quietly. `Test connection` asks
    // ssh two questions before it opens a tunnel, and both answers are parsed
    // by code that already exists:
    //
    // - `remote::classify_ssh_error_with_remedy` turns ssh's stderr into the
    //   named states the panel renders — host key unverified, auth refused,
    //   host unreachable — and `remote::SshError` is the type
    //   `remote_tunnel::TunnelError::Ssh` already carries, so the alternative
    //   was a second classifier that could disagree with the tunnel's about the
    //   same stderr.
    // - `remote_doctor::parse_ssh_g` reads `ssh -G`'s resolved configuration,
    //   which is how the panel discloses the `LocalForward`/`RemoteForward`/
    //   `DynamicForward` directives a user's own ssh config makes the tunnel
    //   inherit (`remote_tunnel`'s audit A3). Re-parsing that output here would
    //   be a second copy of ssh's option grammar.
    //
    // Both are pure: they take text and return a value. Neither resolves a
    // project, reads a project state file, names a FORBIDDEN_SYMBOL, or
    // contains `std::env::current_dir` — checked, both are zero for it.
    "remote",
    // PRD #1487 M5, argued with `daemon_upgrade` above: `SshDaemonPort`, the
    // remote half of the upgrade, reaches a remote machine's daemon by running
    // that machine's freshly installed binary over the deck list's own ssh
    // route. It reads no local file at all; checked against this rule's lines,
    // all zero for it.
    "remote_daemon",
    "remote_doctor",
    // Issue #2663, argued rather than added quietly. `remote_test` holds the
    // ONE copy of a deck test's verdicts, which the desktop's Test connection
    // and `dot-agent-deck remote test` both report (CLAUDE.md rule 22): the
    // `EndpointTestState` wire enum, the sentence for each state, the typed
    // ssh-failure classification and the daemon-socket discovery over ssh. A
    // desktop-side copy is the second copy of the verdicts the move ended.
    // The module's `run` and `record_discovered_socket` write a discovered
    // socket into the deck list (`remotes.toml`, the per-user file
    // `deck_list` already edits for the desktop), never a project's state,
    // and the desktop's production code calls neither. Checked against this
    // rule's lines: the module resolves no project, names no FORBIDDEN_SYMBOL
    // or project-state literal, and contains no `std::env::current_dir` — all
    // zero for it.
    "remote_test",
    // Issue #1635, argued rather than added quietly. `self_upgrade` is the ONE
    // implementation of upgrading this machine's own copies — install
    // detection, the plan and every sentence a client shows about it,
    // verification and execution — so the TUI, `dot-agent-deck upgrade` and
    // the desktop's upgrade dialog say the same thing in the same words
    // (CLAUDE.md rule 22). A desktop-side copy would be the second copy of a
    // policy about replacing executables, which is exactly what the module
    // exists to prevent. It reads the running executable's path, the release
    // checksum manifests and the files it stages under the deck's state
    // directory; it resolves no project. Checked against this rule's lines: it
    // reads no project state file, names no FORBIDDEN_SYMBOL or project-state
    // literal, and contains no `std::env::current_dir` — all zero for it.
    "self_upgrade",
    // PRD #2174, argued rather than added quietly. The desktop's star
    // reminder names the words the TUI's prompt shows (`TITLE`, `BODY`, the
    // three choices, `star_message`) and the repository page Star opens, so
    // both clients say the same thing in the same words (CLAUDE.md rule 22);
    // a desktop-side copy would be a second list of them. The reminder's
    // state is `config::StarPromptState`, already allowlisted: a per-user
    // file in the user's config directory, never a project's. Checked against
    // this rule's lines: the module holds constants and one `format!`; it
    // reads no file, resolves no project, names no FORBIDDEN_SYMBOL or
    // project-state literal, and contains no `std::env::current_dir` — all
    // zero for it.
    "star_prompt",
    "state",
    // PRD #1666, argued rather than added quietly. The desktop names ONE item
    // here, `truncate_on_char_boundary`, the byte bound it puts on a host
    // metrics disk role (PRD #1258); it lived in `prompt_delivery`, which PRD
    // #1666 deleted with the typed delivery it served, and it moved here.
    // Checked against this rule's lines: string functions only — no I/O, no
    // project, no FORBIDDEN_SYMBOL or project-state literal, and no
    // `std::env::current_dir` — all zero for it.
    "submitted_prompt",
    // PRD #2662, argued rather than added quietly, on `agent_cards`' terms.
    // The desktop's Substrate settings name the WIRE types the daemon answers
    // with — `settings::SubstrateSettingsView` and `check::SubstrateTestReport`
    // with its `PieceId`/`PieceState` — and the words both clients show for
    // them (`ONLY_IN_A_CLUSTER`, `piece_mark`, the two verdict sentences), so the
    // TUI and the desktop say the same thing (CLAUDE.md rule 22) without a
    // second copy to keep in step. The module also holds the daemon's settings
    // store and its connection check, which read the USER config's
    // `substrate.toml` and the deck's own files (never a project's); the
    // desktop's production code calls neither, and asks the daemon instead.
    // Checked against this rule's lines: it resolves no project, names no
    // FORBIDDEN_SYMBOL or project-state literal, and contains no
    // `std::env::current_dir` — all zero for it.
    "substrate",
    // Issue #2936, argued rather than added quietly. `trust_diff` is the ONE
    // comparison of an orchestration's text with the text that was approved,
    // which the TUI's review and `trust approve` show too, so the clients say
    // the same thing changed in the same words (CLAUDE.md rule 22); a
    // desktop-side copy would be a second comparison of what a user approves.
    // The desktop hands it the view the deck answered with. Checked against
    // this rule's lines: it takes text and returns a value; it resolves no
    // project, reads no file, and contains no FORBIDDEN_SYMBOL, project-state
    // literal or `std::env::current_dir`.
    "trust_diff",
    // PRD #1401, argued rather than added quietly. The desktop's Open in
    // browser hands the page to `system_browser::open_with_platform_opener`,
    // the same watched launch the TUI's `o` uses, so a platform opener that
    // exits non-zero is a failure in both clients rather than a success in
    // one of them (CLAUDE.md rule 22). Checked against this rule's lines: the
    // module validates a URL and spawns a browser or the platform opener on
    // it; it resolves no project, reads no file outside its tests, names no
    // FORBIDDEN_SYMBOL or project-state literal, and contains no
    // `std::env::current_dir` — all zero for it.
    "system_browser",
    // Issue #2620, argued rather than added quietly. The desktop sends a
    // Fleet press, a Fleet message and a card action with the typed verbs
    // and reads their answers, so it names the WIRE types here —
    // `TypedPressRequest`, `PressSource`, `TypedPressResult` and the outcome
    // words — and the shared readings of a typed card answer
    // (`sends_no_text`, `typed_card_result`, `typed_batch_sends_no_text`),
    // which `card act` uses too, so both clients fall back to the card verb
    // on the same answers. A desktop-side copy would be a second definition
    // of the daemon's wire. The module also holds the daemon's in-memory
    // queue of presses and its admission policy, which the desktop does not
    // call. Checked against this rule's lines: it resolves no project, reads
    // no file, names no FORBIDDEN_SYMBOL or project-state literal, and
    // contains no `std::env::current_dir` — all zero for it.
    "typed_delivery",
    // PRD #741 M7, argued rather than added quietly.
    // `untrusted_text::strip_control_and_bidi` is the policy the connection
    // footer applies to a settings-supplied endpoint label: `dto::safe_message`
    // covers general category `Cc` only, so the bidi formatting codepoints
    // (category `Cf`) walk through it, and a U+202E on the line whose job is
    // naming the deck is the one place a mis-rendered endpoint has a direct
    // security consequence.
    //
    // Calling the module rather than restating its character set is the whole
    // point: that module's own header records that the bug class came from two
    // copies of the policy drifting apart, and `desktop/src/lib/displayText.ts`
    // is already the second copy this repo maintains deliberately. A pure
    // `&str -> String`: no project, no filesystem, no FORBIDDEN_SYMBOL, no
    // `current_dir`.
    "untrusted_text",
    // PRD #2905, argued rather than added quietly, on the star reminder's
    // terms (`star_prompt` above). The desktop's What's new dialog names the
    // entries embedded in the build (`EntriesFile`, `Entry`, `ReleaseNotes`,
    // `Since`, `entries::parse`, `parse_version`), the one seen-state record
    // both clients share (`WhatsNewState`), and Ask your agent's seed and
    // folder (`ask_seed_for_notes`, `ask_dir`), so both show the same items,
    // keep one dismissal and ask the same question in the same words
    // (CLAUDE.md rule 22). A desktop-side copy of any of them would be a
    // second list to keep in step. None of it asks a daemon, and it need not:
    // the entries are the build's own and the record is the machine's.
    //
    // What the module reads, checked: its state file `whats-new-state.json`
    // in the user's config directory (or the file
    // `DOT_AGENT_DECK_WHATS_NEW_STATE` names), the star reminder's per-user
    // state through `config` (already allowlisted), and whether
    // `desktop.toml` and the TUI's `session.toml` exist in that same config
    // directory — per-user files, never a project's. `ask_dir` creates one
    // empty folder beside that state file, `whats-new-agent`, for the agent to
    // start in, and refuses a relative path rather than creating it wherever
    // the client runs. Under the `e2e` feature only, it reads an entries file
    // a test names. Checked against this rule's lines: it resolves no project,
    // names no FORBIDDEN_SYMBOL or project-state literal, and contains no
    // `std::env::current_dir` — all zero for it.
    "whats_new",
    // PRD #2974, on `whats_new`'s terms: the desktop's startup notice shows
    // the blocks this module parses from the text embedded in the build, and
    // records Don't show again in the one file both clients share, so the two
    // cannot disagree (CLAUDE.md rule 22). What it reads: that record,
    // `startup-notice-state.json` in the user's config directory (or the file
    // `DOT_AGENT_DECK_STARTUP_NOTICE_STATE` names), and, under the `e2e`
    // feature only, a notice file a test names. No project, no
    // FORBIDDEN_SYMBOL, no `current_dir`.
    "startup_notice",
];

/// Symbols that are a client-side project read wherever they appear, including
/// through an allowlisted module or a re-export.
///
/// The module names are here as well as absent from [`ALLOWED_ROOT_MODULES`]:
/// the module check catches `dot_agent_deck::project_config::…`, and this
/// catches a re-export such as a hypothetical `dot_agent_deck::config::
/// load_project_config`, which the module check would wave through.
const FORBIDDEN_SYMBOLS: &[&str] = &[
    "project_config",
    "orchestrator_context",
    "load_project_config",
    "prepare_orchestrator_prompt",
];

/// Project-state path literals. A client that spells these knows where the
/// project's own files live, which is the knowledge PRD #819 moves daemon-side.
const PROJECT_STATE_LITERALS: &[&str] = &[".dot-agent-deck.toml", "orchestrator-context.md"];

/// The current-directory guess. `desktop_project_cwd()` fell back to it, and on
/// a remote daemon it resolves against the wrong filesystem silently.
const CWD_FALLBACK: &str = "current_dir";

/// What kind of boundary crossing a [`Finding`] is. Stable strings — they are
/// half of an allowlist entry's identity, so renaming one invalidates
/// [`PENDING_M6`] loudly rather than silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FindingKind {
    RootModule,
    ForbiddenSymbol,
    ProjectStateLiteral,
    CwdFallback,
}

impl FindingKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RootModule => "root-module",
            Self::ForbiddenSymbol => "forbidden-symbol",
            Self::ProjectStateLiteral => "project-state-literal",
            Self::CwdFallback => "cwd-fallback",
        }
    }
}

/// One boundary crossing.
///
/// `file` + `kind` + `detail` is the identity an allowlist entry matches, and it
/// deliberately excludes `line`: a line number drifts with every edit above it,
/// and an allowlist that goes stale on unrelated edits gets bulk-refreshed
/// instead of read.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    pub file: String,
    pub kind: FindingKind,
    pub detail: String,
    pub line: Option<usize>,
}

impl Finding {
    fn render(&self) -> String {
        match self.line {
            Some(line) => format!(
                "{}:{}: {} `{}` — {DESKTOP_BOUNDARY_RULE}",
                self.file,
                line,
                self.kind.as_str(),
                self.detail
            ),
            None => format!(
                "{}: {} `{}` — {DESKTOP_BOUNDARY_RULE}",
                self.file,
                self.kind.as_str(),
                self.detail
            ),
        }
    }
}

/// The violations PRD #819 M6 removed. **Empty, and that is the milestone.**
///
/// Each entry was `(repo-relative file, kind, detail)`. Ten of them excused the
/// desktop's own copy of project resolution — `dot_agent_deck::project_config`
/// and `dot_agent_deck::orchestrator_context` imports, the `load_project_config`
/// and `prepare_orchestrator_prompt` calls behind them, the
/// `.dot-agent-deck.toml` and `orchestrator-context.md` literals they spelled,
/// and `desktop_project_cwd()`'s `std::env::current_dir` guess. M6 replaced the
/// pair with the daemon's `prepare-workflow` verb (since #1045
/// `prepare-orchestration`) and deleted the function, so every one of them
/// matched nothing and the forcing function below took the check red until they
/// went with it — which is exactly what it is for.
///
/// **Keep it empty.** A new entry is a new client-side project read being
/// excused rather than fixed, and the excuse outlives whoever wrote it. If a
/// finding here is a false positive, that is a bug in the rule and belongs in
/// [`ALLOWED_ROOT_MODULES`] or in the scan, argued in the PR that widens it.
const PENDING_M6: &[(&str, &str, &str)] = &[];

/// Run the rule over the checkout at `root`. Returns rendered failures, already
/// carrying the rule sentence; an empty vector is a pass.
pub fn run(root: &Path) -> Vec<String> {
    let dir = root.join(DESKTOP_SRC);
    if !dir.is_dir() {
        return vec![format!(
            "{DESKTOP_SRC} is missing — rule 12 covers nothing. If the desktop crate moved, move \
             this rule with it; do not leave it pointing at a path that no longer exists"
        )];
    }

    let mut findings = Vec::new();
    let mut failures = Vec::new();
    for file in rust_sources(&dir) {
        let display = file
            .strip_prefix(root)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) => {
                failures.push(format!("failed to read {display}: {e}"));
                continue;
            }
        };
        match violations(&display, &text) {
            Ok(found) => findings.extend(found),
            Err(e) => failures.push(format!(
                "failed to parse {display} as Rust: {e} — rule 12 cannot see a file it cannot \
                 parse, so this is a failure rather than a skip"
            )),
        }
    }

    failures.extend(apply_allowlist(findings, PENDING_M6));
    failures
}

/// Subtract the allowlist from `findings`, and report entries that matched
/// nothing.
///
/// Split out from [`run`] so the forcing function — a stale entry is a failure —
/// is testable against synthetic findings rather than only against whatever the
/// checkout happens to contain.
pub fn apply_allowlist(findings: Vec<Finding>, allowlist: &[(&str, &str, &str)]) -> Vec<String> {
    let mut matched = vec![false; allowlist.len()];
    let mut failures = Vec::new();

    for finding in findings {
        let hit = allowlist.iter().position(|(file, kind, detail)| {
            *file == finding.file && *kind == finding.kind.as_str() && *detail == finding.detail
        });
        match hit {
            Some(idx) => matched[idx] = true,
            None => failures.push(finding.render()),
        }
    }

    for (idx, entry) in allowlist.iter().enumerate() {
        if !matched[idx] {
            failures.push(format!(
                "stale allowlist entry ({}, {}, {}) matches nothing — the violation it excused is \
                 gone, so delete the entry. An allowlist that outlives what it excused is a rule \
                 nobody can read",
                entry.0, entry.1, entry.2
            ));
        }
    }

    failures
}

/// Every boundary crossing in one production Rust source. `Err` when the file
/// does not parse — the caller treats that as a failure, never a skip.
pub fn violations(display: &str, text: &str) -> Result<Vec<Finding>, syn::Error> {
    let file = syn::parse_file(text)?;
    let mut scan = Scan {
        file: display.to_string(),
        // Comments blanked so a `// … load_project_config …` note does not
        // supply a line number for a violation found elsewhere. String contents
        // are kept: a project-state literal's line IS inside a string.
        located_in: crate::strip_rust_comments(text),
        findings: BTreeSet::new(),
    };
    scan.visit_file(&file);
    Ok(scan.findings.into_iter().collect())
}

struct Scan {
    file: String,
    located_in: String,
    findings: BTreeSet<Finding>,
}

impl Scan {
    fn record(&mut self, kind: FindingKind, detail: impl Into<String>, needle: &str) {
        let detail = detail.into();
        let line = self
            .located_in
            .lines()
            .position(|l| l.contains(needle))
            .map(|idx| idx + 1);
        self.findings.insert(Finding {
            file: self.file.clone(),
            kind,
            detail,
            line,
        });
    }

    /// Check one already-flattened path (a `::`-joined segment list).
    fn check_path_segments(&mut self, segments: &[String]) {
        for (idx, segment) in segments.iter().enumerate() {
            if FORBIDDEN_SYMBOLS.contains(&segment.as_str()) {
                self.record(FindingKind::ForbiddenSymbol, segment.clone(), segment);
            }
            if segment == "dot_agent_deck"
                && let Some(module) = segments.get(idx + 1)
                && !ALLOWED_ROOT_MODULES.contains(&module.as_str())
            {
                self.record(
                    FindingKind::RootModule,
                    format!("dot_agent_deck::{module}"),
                    module,
                );
            }
        }
        if segments.len() >= 2
            && segments[segments.len() - 1] == CWD_FALLBACK
            && segments[segments.len() - 2] == "env"
        {
            self.record(
                FindingKind::CwdFallback,
                "std::env::current_dir",
                CWD_FALLBACK,
            );
        }
    }

    /// Scan a macro's raw token stream.
    ///
    /// syn parses `format!("… .dot-agent-deck.toml")` as an opaque
    /// [`TokenStream`], so neither [`Visit::visit_lit_str`] nor
    /// [`Visit::visit_path`] ever sees inside one — and the desktop's project
    /// prose lives almost entirely inside `format!`. Measured: without this,
    /// rule 12 found **zero** of `lib.rs`'s project-state literals.
    ///
    /// This walks the tokens rather than expanding the macro. String literals
    /// are checked as literals; runs of `ident (:: ident)*` are reassembled and
    /// checked as paths. What it therefore still cannot see is a macro that
    /// *generates* a forbidden path out of tokens that are not one — `concat_
    /// idents!`, a `macro_rules!` arm pasting a name together — which joins the
    /// residual in the module docs.
    fn scan_tokens(&mut self, tokens: TokenStream) {
        let mut run: Vec<String> = Vec::new();
        let mut colons = 0usize;
        for tree in tokens {
            match tree {
                TokenTree::Ident(ident) => {
                    if !run.is_empty() && colons != 2 {
                        self.check_path_segments(&run);
                        run.clear();
                    }
                    run.push(ident.to_string());
                    colons = 0;
                }
                TokenTree::Punct(punct) if punct.as_char() == ':' => colons += 1,
                TokenTree::Literal(literal) => {
                    self.flush_run(&mut run, &mut colons);
                    if let syn::Lit::Str(text) = syn::Lit::new(literal) {
                        self.check_literal(&text.value());
                    }
                }
                TokenTree::Group(group) => {
                    self.flush_run(&mut run, &mut colons);
                    self.scan_tokens(group.stream());
                }
                _ => self.flush_run(&mut run, &mut colons),
            }
        }
        self.flush_run(&mut run, &mut colons);
    }

    fn flush_run(&mut self, run: &mut Vec<String>, colons: &mut usize) {
        if !run.is_empty() {
            self.check_path_segments(run);
            run.clear();
        }
        *colons = 0;
    }

    fn check_literal(&mut self, value: &str) {
        for literal in PROJECT_STATE_LITERALS {
            if value.contains(literal) {
                self.record(FindingKind::ProjectStateLiteral, *literal, literal);
            }
        }
    }

    /// Flatten a `use` tree into every full path it names, so a grouped,
    /// nested, multi-line or aliased import is checked exactly like a plain one.
    /// The ALIAS is deliberately not recorded — `use … as pc` still names
    /// `project_config` in its path, and that is what is checked.
    fn walk_use_tree(&mut self, tree: &syn::UseTree, prefix: &mut Vec<String>) {
        match tree {
            syn::UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                self.walk_use_tree(&p.tree, prefix);
                prefix.pop();
            }
            syn::UseTree::Name(n) => {
                prefix.push(n.ident.to_string());
                self.check_path_segments(prefix);
                prefix.pop();
            }
            syn::UseTree::Rename(r) => {
                prefix.push(r.ident.to_string());
                self.check_path_segments(prefix);
                prefix.pop();
            }
            syn::UseTree::Glob(_) => {
                self.check_path_segments(prefix);
            }
            syn::UseTree::Group(g) => {
                for item in &g.items {
                    self.walk_use_tree(item, prefix);
                }
            }
        }
    }
}

impl<'ast> Visit<'ast> for Scan {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if item_attrs(item).is_some_and(cfg_selects_test_only) {
            return;
        }
        syn::visit::visit_item(self, item);
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        if impl_item_attrs(item).is_some_and(cfg_selects_test_only) {
            return;
        }
        syn::visit::visit_impl_item(self, item);
    }

    fn visit_item_use(&mut self, node: &'ast syn::ItemUse) {
        let mut prefix = Vec::new();
        self.walk_use_tree(&node.tree, &mut prefix);
    }

    fn visit_path(&mut self, node: &'ast syn::Path) {
        let segments: Vec<String> = node.segments.iter().map(|s| s.ident.to_string()).collect();
        self.check_path_segments(&segments);
        syn::visit::visit_path(self, node);
    }

    fn visit_lit_str(&mut self, node: &'ast syn::LitStr) {
        self.check_literal(&node.value());
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        let segments: Vec<String> = node
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        self.check_path_segments(&segments);
        self.scan_tokens(node.tokens.clone());
    }

    /// Attributes are not scanned. `///` doc comments reach syn as
    /// `#[doc = "…"]`, so without this a doc comment explaining the rule would
    /// trip it — the noise-that-gets-a-sweep-disabled failure mode, arriving
    /// through the one comment form syn does keep.
    fn visit_attribute(&mut self, _node: &'ast syn::Attribute) {}
}

pub(crate) fn item_attrs(item: &syn::Item) -> Option<&[syn::Attribute]> {
    Some(match item {
        syn::Item::Const(i) => &i.attrs,
        syn::Item::Enum(i) => &i.attrs,
        syn::Item::ExternCrate(i) => &i.attrs,
        syn::Item::Fn(i) => &i.attrs,
        syn::Item::ForeignMod(i) => &i.attrs,
        syn::Item::Impl(i) => &i.attrs,
        syn::Item::Macro(i) => &i.attrs,
        syn::Item::Mod(i) => &i.attrs,
        syn::Item::Static(i) => &i.attrs,
        syn::Item::Struct(i) => &i.attrs,
        syn::Item::Trait(i) => &i.attrs,
        syn::Item::TraitAlias(i) => &i.attrs,
        syn::Item::Type(i) => &i.attrs,
        syn::Item::Union(i) => &i.attrs,
        syn::Item::Use(i) => &i.attrs,
        _ => return None,
    })
}

pub(crate) fn impl_item_attrs(item: &syn::ImplItem) -> Option<&[syn::Attribute]> {
    Some(match item {
        syn::ImplItem::Const(i) => &i.attrs,
        syn::ImplItem::Fn(i) => &i.attrs,
        syn::ImplItem::Type(i) => &i.attrs,
        syn::ImplItem::Macro(i) => &i.attrs,
        _ => return None,
    })
}

/// Whether these attributes put the item behind a test-only `cfg`.
///
/// `#[cfg(test)]` and `#[cfg(all(test, unix))]` are test-only. `#[cfg(not(test))]`
/// is **production** and is deliberately NOT skipped. A rule that skipped a
/// production block because it merely mentioned `test` would be a hole shaped
/// exactly like the one it exists to close.
///
/// The predicate is walked as a tree rather than flattened to a token string.
/// The string form was the hole: `list.tokens.to_string()` splits
/// `feature = "supports-test-mode"` into `["feature", "supports", "test",
/// "mode"]`, so a hyphenated feature name containing `test` classified a
/// PRODUCTION block as test-only and silently dropped it from the scan — the
/// exact fail-open direction this module's docs promise to avoid. Only a bare
/// `test` **path** counts now; a string literal's contents never do.
pub(crate) fn cfg_selects_test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("cfg") {
            return false;
        }
        let syn::Meta::List(list) = &attr.meta else {
            return false;
        };
        list.parse_args::<syn::Meta>()
            .is_ok_and(|meta| cfg_meta_is_test_only(&meta))
    })
}

/// Is this one cfg predicate satisfiable **only** under `cfg(test)`?
///
/// Conservative in one direction on purpose: anything not provably test-only
/// answers `false` and therefore gets scanned.
fn cfg_meta_is_test_only(meta: &syn::Meta) -> bool {
    use syn::punctuated::Punctuated;
    use syn::{Meta, Token};

    match meta {
        // A bare `test` flag. `unix`, `windows`, `debug_assertions` … are not.
        Meta::Path(path) => path.is_ident("test"),
        Meta::List(list) => {
            let Ok(terms) = list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            else {
                return false;
            };
            if list.path.is_ident("all") {
                // `all(..)` holds only where every term holds, so one test-only
                // term is enough to make the whole conjunction test-only.
                terms.iter().any(cfg_meta_is_test_only)
            } else if list.path.is_ident("any") {
                // `any(..)` is test-only only if it has no non-test way to hold.
                !terms.is_empty() && terms.iter().all(cfg_meta_is_test_only)
            } else {
                // `not(..)`, and any predicate we do not model, are production.
                false
            }
        }
        // `feature = "…"`, `target_os = "…"` — the value is a string, never a
        // cfg flag. This arm is what closes the substring hole.
        Meta::NameValue(_) => false,
    }
}

fn rust_sources(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `docs/develop/e2e-lanes.md`'s note: linkage-check's assertions are
    /// RUNTIME-only — the compile half is already covered by `cargo clippy --workspace --all-targets`, so a
    /// rule gutted to `Vec::new()` stays green without these.
    fn kinds(display: &str, src: &str) -> Vec<(String, String)> {
        violations(display, src)
            .expect("fixture parses")
            .into_iter()
            .map(|f| (f.kind.as_str().to_string(), f.detail))
            .collect()
    }

    fn caught(src: &str, kind: &str, detail: &str) -> bool {
        kinds("fixture.rs", src)
            .iter()
            .any(|(k, d)| k == kind && d == detail)
    }

    #[test]
    fn an_alias_import_still_names_the_module_it_aliases() {
        assert!(caught(
            "use dot_agent_deck::project_config as pc;\nfn f() { let _ = pc::load_project_config; }\n",
            "forbidden-symbol",
            "project_config",
        ));
    }

    #[test]
    fn grouped_and_multi_line_imports_are_flattened_before_checking() {
        let src = "\
use dot_agent_deck::{
    event::AgentType,
    project_config::{
        OrchestrationConfig,
        load_project_config,
    },
};
";
        assert!(caught(src, "forbidden-symbol", "project_config"));
        assert!(caught(src, "forbidden-symbol", "load_project_config"));
        // The sibling in the same group is legitimate and must not be dragged in.
        assert!(!caught(src, "root-module", "dot_agent_deck::event"));
    }

    #[test]
    fn a_fully_qualified_call_needs_no_import_to_be_caught() {
        let src = "\
fn seed(config: &C, cwd: &str) -> Option<String> {
    dot_agent_deck::orchestrator_context::prepare_orchestrator_prompt(config, cwd, None)
}
";
        assert!(caught(src, "forbidden-symbol", "orchestrator_context"));
        assert!(caught(
            src,
            "forbidden-symbol",
            "prepare_orchestrator_prompt"
        ));
    }

    #[test]
    fn a_comment_and_a_string_literal_naming_a_symbol_are_not_violations() {
        // The whole reason this rule parses Rust: a substring scan flags both of
        // these, drowns the output, and gets switched off.
        let src = "\
// This deliberately does NOT call load_project_config; ask the daemon instead.
/// See `dot_agent_deck::project_config` for what the daemon reads on our behalf.
fn f() {
    let note = \"load_project_config is the daemon's job\";
    let _ = note;
}
";
        assert_eq!(
            kinds("fixture.rs", src),
            Vec::<(String, String)>::new(),
            "prose about the rule is not a violation of it"
        );
    }

    #[test]
    fn a_doc_comment_quoting_a_project_state_filename_is_not_a_violation() {
        // `///` reaches syn as `#[doc = "…"]`, i.e. as a string literal. Without
        // the attribute skip, documenting the rule would trip it.
        let src = "\
/// The daemon reads `.dot-agent-deck.toml`; this crate never does.
fn f() {}
";
        assert_eq!(kinds("fixture.rs", src), Vec::<(String, String)>::new());
    }

    #[test]
    fn a_project_state_literal_in_real_code_is_a_violation() {
        let src = "\
fn probe(dir: &std::path::Path) -> bool {
    dir.join(\".dot-agent-deck.toml\").is_file()
}
";
        assert!(caught(src, "project-state-literal", ".dot-agent-deck.toml"));
    }

    #[test]
    fn the_current_directory_fallback_is_a_violation() {
        let src = "\
fn guess() -> Option<std::path::PathBuf> {
    std::env::current_dir().ok()
}
";
        assert!(caught(src, "cwd-fallback", "std::env::current_dir"));
    }

    #[test]
    fn the_positive_boundary_rejects_a_root_module_nobody_allowlisted() {
        assert!(caught(
            "use dot_agent_deck::scheduler::Schedule;\n",
            "root-module",
            "dot_agent_deck::scheduler",
        ));
        // …and passes the ones the production desktop legitimately uses.
        let allowed = "\
use dot_agent_deck::daemon_client::DaemonClient;
use dot_agent_deck::event::AgentType;
use dot_agent_deck::platform::ipc::IpcStream;
";
        assert_eq!(kinds("fixture.rs", allowed), Vec::<(String, String)>::new());
    }

    #[test]
    fn cfg_test_modules_are_out_of_scope_and_cfg_not_test_blocks_are_not() {
        let test_only = "\
#[cfg(test)]
mod tests {
    use dot_agent_deck::project_config::load_project_config;
    #[test]
    fn fixture() {
        let _ = load_project_config(std::path::Path::new(\".dot-agent-deck.toml\"));
    }
}
";
        assert_eq!(
            kinds("fixture.rs", test_only),
            Vec::<(String, String)>::new(),
            "test modules legitimately construct project fixtures"
        );

        // `#[cfg(all(test, unix))]` is still test-only.
        let narrowed = "\
#[cfg(all(test, unix))]
mod tests {
    use dot_agent_deck::project_config::load_project_config;
}
";
        assert_eq!(
            kinds("fixture.rs", narrowed),
            Vec::<(String, String)>::new()
        );

        // `#[cfg(not(test))]` is PRODUCTION and must be scanned. Skipping it
        // would be a hole shaped exactly like the one this rule closes.
        let production = "\
#[cfg(not(test))]
fn resolve() {
    let _ = dot_agent_deck::project_config::load_project_config;
}
";
        assert!(caught(
            production,
            "forbidden-symbol",
            "load_project_config"
        ));
    }

    /// A cfg predicate whose STRING LITERAL happens to contain `test` is
    /// production and must be scanned.
    ///
    /// This is the substring hole the token-string implementation had:
    /// `list.tokens.to_string()` on `feature = "supports-test-mode"` split into
    /// `["feature", "supports", "test", "mode"]`, so the block classified as
    /// `cfg(test)`-only and was dropped from the scan. Fail-OPEN, and in a rule
    /// whose whole job is to notice client-side project resolution. Both cases
    /// below fail against that implementation and pass against the tree walk.
    #[test]
    fn a_feature_name_containing_test_is_production_not_a_test_cfg() {
        let hyphenated = "\
#[cfg(feature = \"supports-test-mode\")]
fn resolve() {
    let _ = dot_agent_deck::project_config::load_project_config;
}
";
        assert!(
            caught(hyphenated, "forbidden-symbol", "load_project_config"),
            "a feature flag whose NAME contains `test` does not make the block test-only"
        );

        // `any(test, ..)` holds outside tests too, so it is production as well.
        let disjunction = "\
#[cfg(any(test, feature = \"desktop\"))]
fn resolve() {
    let _ = dot_agent_deck::project_config::load_project_config;
}
";
        assert!(
            caught(disjunction, "forbidden-symbol", "load_project_config"),
            "`any(test, feature = ..)` is satisfiable without `test`, so it is production"
        );
    }

    #[test]
    fn a_root_crate_wrapper_with_an_innocuous_name_is_not_caught() {
        // THE RESIDUAL, pinned rather than implied. `refresh_workspace_hints`
        // is imagined as a new `pub fn` in the root crate's already-allowlisted
        // `config` module whose body calls `load_project_config`. Nothing in the
        // desktop's source says so, so nothing here can see it.
        //
        // This is why the module docs call this a tripwire and not enforcement,
        // and why only issue #176 M1.1 — removing the desktop's dependency on
        // the whole root crate — makes the invariant compiler-checked.
        let src = "\
use dot_agent_deck::config::refresh_workspace_hints;

fn project(cwd: &str) -> Option<String> {
    refresh_workspace_hints(cwd)
}
";
        assert_eq!(
            kinds("fixture.rs", src),
            Vec::<(String, String)>::new(),
            "if this ever starts failing, the residual narrowed and the module docs must say so"
        );
    }

    #[test]
    fn a_file_that_does_not_parse_is_an_error_not_a_silent_pass() {
        assert!(violations("broken.rs", "fn f( {").is_err());
    }

    #[test]
    fn findings_carry_the_line_they_were_found_on() {
        let src = "\
fn a() {}

fn b() -> Option<std::path::PathBuf> {
    std::env::current_dir().ok()
}
";
        let found = violations("fixture.rs", src).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].line, Some(4));
    }

    #[test]
    fn an_allowlisted_violation_passes_and_an_unlisted_one_does_not() {
        let findings = vec![
            Finding {
                file: "a.rs".into(),
                kind: FindingKind::ForbiddenSymbol,
                detail: "load_project_config".into(),
                line: Some(3),
            },
            Finding {
                file: "b.rs".into(),
                kind: FindingKind::ForbiddenSymbol,
                detail: "load_project_config".into(),
                line: Some(9),
            },
        ];
        let failures = apply_allowlist(
            findings,
            &[("a.rs", "forbidden-symbol", "load_project_config")],
        );
        assert_eq!(failures.len(), 1);
        assert!(failures[0].starts_with("b.rs:9:"));
        // The allowlist is per-file: excusing `a.rs` does not excuse `b.rs`.
        assert!(!failures[0].contains("stale allowlist entry"));
    }

    #[test]
    fn a_stale_allowlist_entry_is_itself_a_failure() {
        // The M6 forcing function: when the last client-side project read goes,
        // this check goes red until the entry that excused it goes too.
        let failures = apply_allowlist(
            Vec::new(),
            &[("gone.rs", "forbidden-symbol", "load_project_config")],
        );
        assert_eq!(failures.len(), 1);
        assert!(
            failures[0].contains("stale allowlist entry"),
            "got {}",
            failures[0]
        );
    }

    #[test]
    fn every_forbidden_module_name_is_absent_from_the_positive_allowlist() {
        // The two halves must not contradict each other: a module both
        // allowlisted and forbidden would pass or fail depending on which check
        // ran first, which is not a boundary anyone can read.
        for symbol in FORBIDDEN_SYMBOLS {
            assert!(
                !ALLOWED_ROOT_MODULES.contains(symbol),
                "`{symbol}` is on both lists"
            );
        }
    }
}
