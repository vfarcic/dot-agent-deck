//! PRD #20 W1 — install Codex's native hooks into the active `CODEX_HOME`.
//!
//! Codex 0.144.4 ships a Claude-Code-compatible hooks engine, so its command
//! hooks POST the same stdin JSON shape Claude does and are ingested by the
//! existing [`crate::hook::handle_hook`] `"codex"` arm. This module writes the
//! hook DEFINITIONS — a `hooks.json` whose every command shells
//! `dot-agent-deck hook --agent codex` — into the Codex home the spawned `codex`
//! child reads, so a live interactive session's prompt / tool / turn events ride
//! the deck's existing raw-`AgentEvent` hook socket (no new wire, no
//! `PROTOCOL_VERSION` bump — CLAUDE.md rule 12).
//!
//! It is the Codex analog of [`crate::hooks_manage::auto_install`] (Claude):
//! **guarded, silent, and SAFE for the user's real `~/.codex`**. Deliberate
//! choices vs. Claude:
//!
//! - We write a SEPARATE `hooks.json` — Codex's highest-precedence,
//!   auto-discovered hook source (`$CODEX_HOME/hooks.json`) — rather than
//!   editing `config.toml`, so the user's real `~/.codex/config.toml` (auth
//!   references, model, project trust, skills, history) is never touched.
//! - We MERGE, never clobber: pre-existing user hooks are preserved; only prior
//!   deck-authored entries (identified by the EXACT command signature
//!   [`HOOK_COMMAND_SUFFIX`], not a loose `dot-agent-deck` substring) are
//!   refreshed, so re-installs never accumulate duplicates and a user hook that
//!   merely mentions `dot-agent-deck` is never deleted (finding #14).
//! - The write is ATOMIC (temp file in the same dir + `rename(2)`) and guarded
//!   by an in-process mutex, so a crash mid-write can't truncate the file and two
//!   panes launching Codex concurrently can't clobber each other (finding #1/M-2).
//! - We treat ONLY `NotFound` as an empty config. Unreadable, malformed, or
//!   structurally-incompatible existing content is NEVER silently discarded:
//!   malformed JSON is backed up to `hooks.json.bak` and the install errors;
//!   a structurally-incompatible shape errors WITHOUT touching the file
//!   (findings #1, L-2).
//!
//! Trust (PRD #20 §4.1, Greptile P1): Codex requires non-managed command hooks
//! to be trusted before they run. The deck used to launch `codex` with
//! `--dangerously-bypass-hook-trust`, which is INVOCATION-GLOBAL — it trusts
//! every enabled hook in the active `CODEX_HOME`, including the user's own
//! untrusted third-party hooks — and, being argv, could be forwarded by any
//! launcher to a Codex reading hooks the deck never inspected. **That flag is
//! gone.** Codex 0.144.4 does expose a *scoped, per-hook* trust store, and the
//! deck now writes exactly that instead:
//!
//! - [`list_hooks_in`] asks Codex itself (`codex app-server` → `hooks/list`) for
//!   each hook's `key`, `currentHash`, `sourcePath`, `command`, and `isManaged`.
//! - [`deck_owned_entries`] keeps ONLY entries whose `sourcePath` is the pinned
//!   home's own `hooks.json`, which are not `isManaged`, and whose command
//!   satisfies the caller's [`DeckCommandMatch`]. **This is the security
//!   predicate — the only production path to a trust write**, and for a trust write the
//!   setting is [`DeckCommandMatch::Exact`]: byte equality against the command
//!   this run generated for the durable path it validated, not merely "carries
//!   the deck signature" (issue #730). The signature setting remains: **no write
//!   consults it except the revocation**, where a wider predicate can only
//!   remove privilege, and the trust write never does. There is also one
//!   read-only use — [`warn_if_our_own_entry_was_unrecognisable`], which reaches
//!   for it to tell a benign zero from a broken one and writes nothing.
//! - [`trust_deck_hooks_in`] records `[hooks.state."<key>"] { trusted_hash }` in
//!   `<home>/config.toml` for exactly those keys — `trusted_hash` and nothing
//!   else, because the sibling `enabled` key is a USER knob and not part of
//!   trust at all (see [`upsert_trust_record`]). The same write removes the
//!   deck's OWN records left at positions its hook no longer occupies, under
//!   three conditions that must all hold (see
//!   [`sweep_stale_deck_trust_records`], issue #1027).
//!
//! The result is strictly narrower than the old bypass and launch-method
//! agnostic: trust lives in the home (not argv), so `codex`, `devbox run
//! codex-big`, and `./run_codex.sh` behave identically, a third-party hook in the
//! very same `hooks.json` stays untrusted, and any edit to a trusted definition
//! flips it to `modified` so Codex refuses it (fail-closed — events degrade to
//! the coarse stdout classifier, never silent over-trust). Residual: a launcher
//! that re-exports `CODEX_HOME` escapes the pin, but that re-homed Codex then has
//! neither our `hooks.json` nor our trust records — a functionality loss, not a
//! trust leak (see `docs/develop/agent-adapters.md`).
//!
//! The `config.toml` edit is FORMAT-PRESERVING (`toml_edit`): only the
//! `hooks.state."<key>"` tables are inserted/replaced, so the user's comments,
//! `model = …`, auth references, and their own trust records survive byte-intact.

use std::io::{self, BufRead as _, BufReader, ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::agent_hook_config::{InstallMode, KeptDeckEntry};

/// The fixed command signature that identifies a deck-authored Codex hook. Every
/// deck hook command is `<binary_path> hook --agent codex`, so a command ending
/// in this exact suffix is deck-owned. Matching the full verb (rather than the
/// `dot-agent-deck` substring) means a user hook that merely mentions
/// `dot-agent-deck` in an argument is never mistaken for a deck entry
/// (finding #14).
const HOOK_COMMAND_SUFFIX: &str = "hook --agent codex";

/// The interpreter every Codex hook command is quoted for: the session's own
/// shell, which on Windows is PowerShell, or `cmd.exe` where Codex finds none
/// (PRD #2829), and a POSIX shell elsewhere. See
/// `agent_hook_config::HookShell`.
const HOOK_SHELL: crate::agent_hook_config::HookShell =
    crate::agent_hook_config::HookShell::NativeOrPowerShell;

/// Serializes the read-modify-write of `hooks.json` across concurrent in-process
/// Codex spawns (two panes launching `codex` at once). Combined with the atomic
/// temp-file+rename publish, this closes the concurrent-clobber / partial-write
/// window on the user's real `~/.codex/hooks.json` (finding #1/M-2).
static INSTALL_LOCK: Mutex<()> = Mutex::new(());

/// Codex hook events we install a command handler for. Every name maps to an
/// [`crate::event::EventType`] via [`crate::hook`]'s `map_event_type`, and Codex
/// fires these at the engine level (shared by the interactive TUI and
/// `codex exec`). Covers the lifecycle (`SessionStart`/`Stop`), prompt
/// (`UserPromptSubmit`), tool (`Pre`/`PostToolUse`), permission, compaction, and
/// subagent boundaries — the same class Claude delivers.
const CODEX_HOOK_EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "Stop",
    "PreCompact",
    "PostCompact",
    "SubagentStart",
    "SubagentStop",
    // PRD #1631: fires when a turn is interrupted — after a keyboard "No" on
    // Codex's approval prompt [observed on 0.160.0] — so the deck can clear
    // the question that prompt raised. Adding it changes the installed hook
    // set; the install trusts it with the deck's other hooks
    // (`trust_deck_hooks_in`). Whether a Codex session already running when
    // the set changes asks the user to review it was not measured.
    "Interrupt",
];

/// Resolve the active Codex home the way Codex itself does: `$CODEX_HOME` when
/// set (and non-empty), else `.codex` in the folder Codex takes `~` to be
/// ([`crate::platform::paths::codex_agent_home`]): `$HOME` on Unix, the user's
/// profile folder on Windows. Returns `None` when neither is available so a
/// guarded caller never falls back to a throwaway/`/tmp` home — in production
/// this is the user's REAL `~/.codex`, preserving auth/skills/history (per the
/// PRD design).
///
/// Until PRD #2828 the second half read `$HOME` on Windows too, which is
/// normally unset there, and so installed nothing: where Codex keeps its home
/// on Windows was not known, and hooks written elsewhere would look installed
/// and deliver nothing. Codex's source settles it: it asks `dirs::home_dir`,
/// which is what the lookup above asks.
fn codex_home() -> Option<PathBuf> {
    // PRD #2829: a daemon on Windows has left the folder a relative one is
    // taken from.
    codex_home_from(|key| std::env::var_os(key)).map(crate::project_resolve::in_startup_folder)
}

/// [`codex_home`] in the environment `var` reads.
fn codex_home_from(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    var("CODEX_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(crate::platform::paths::codex_agent_home(var)?.join(".codex")))
}

/// Whether a command string is a deck-authored hook, by EXACT signature: it is
/// `<executable> ` followed by [`HOOK_COMMAND_SUFFIX`] (`… hook --agent codex`).
/// A user command that merely contains `dot-agent-deck` (e.g.
/// `audit-wrapper --watch dot-agent-deck`) is NOT deck-owned and is preserved
/// (finding #14).
///
/// This is the WIDE, binary-agnostic sense of ownership: any deck install's
/// command, not just this one's. It is the right predicate for uninstall —
/// whose job is to remove the deck's rules wholesale, whichever install wrote
/// them — and the wrong one for deciding what a re-install may overwrite,
/// including under a retired event (see [`command_is_replaceable`], issue
/// #730).
fn command_is_deck_owned(command: &str) -> bool {
    crate::agent_hook_config::command_executable(command, HOOK_COMMAND_SUFFIX).is_some()
}

/// The executable a deck-owned command names, unquoted, or `None` when the
/// command is not deck-owned at all.
fn deck_command_executable(command: &str) -> Option<String> {
    crate::agent_hook_config::command_executable(command, HOOK_COMMAND_SUFFIX)
        .map(|exe| crate::agent_hook_config::unquote_if_needed(exe).into_owned())
}

/// Whether `command` is a deck-owned command belonging to the SPECIFIC binary
/// currently installing, so a re-install should replace it rather than add a
/// second rule beside it. Symlinks are resolved, so a `dot-agent-deck` symlink
/// pointing at a renamed build collapses to one rule.
fn command_is_this_binary(command: &str, binary_path: &str) -> bool {
    deck_command_executable(command)
        .is_some_and(|exe| crate::agent_hook_config::executables_match(&exe, binary_path))
}

/// Whether `command` is a deck-owned command whose pin is POSITIVELY not usable
/// and which shares the installing binary's own basename — the "repair only when
/// the target is not one the deck would write" gate, mirroring
/// `hooks_manage::command_is_dead_deck`.
///
/// [`crate::platform::paths::pin_is_repairable`] is what "not usable" means, and
/// it is not the same as "missing": a bare or relative pin and a
/// `target/{debug,release}` path are both unusable-and-replaceable while naming
/// a file that may exist and run (issue #536's read side). A stat error on a
/// well-formed absolute pin is the one case that keeps the benefit of the doubt.
///
/// Issue #730: before this, `install_impl` stripped **every** deck-owned rule by
/// suffix and re-added its own, so a deck-owned entry naming a different but
/// still-valid install was repointed on each launch. PRD #381's Open Question 3
/// answers that case explicitly — leave it alone; the trigger is never "the
/// target is not what I would have written" — and Claude and OpenCode already
/// behaved that way. (#381 spelt the positive half of that trigger "the target
/// is missing", which was accurate for the `try_exists`-only gate it was written
/// against and is narrower than [`crate::platform::paths::pin_is_repairable`]
/// asks today; the paragraph above is the current reading.) This is what makes
/// Codex match.
fn command_is_dead_deck(command: &str, binary_path: &str) -> bool {
    deck_command_executable(command)
        .is_some_and(|exe| crate::agent_hook_config::pin_is_dead_sibling(&exe, binary_path))
}

/// Whether a re-install by `binary_path` may REPLACE `command`: it is either
/// this binary's own prior deck command, or a deck command naming a pin the deck
/// cannot use — missing, bare or relative, non-executable, or a build-artifact
/// path — under this binary's basename — or naming an install this copy
/// supersedes. The union of [`command_is_this_binary`],
/// [`command_is_dead_deck`] and [`command_is_superseded_deck`], named once because
/// [`install_impl`] applies it in two places — the installed events and the
/// retired-event sweep — and the two must not drift apart (issue #730).
///
/// "Cannot use" is [`crate::platform::paths::pin_is_repairable`]'s question and
/// it is wider than "the OS says the file is gone": of its four true-cases, two
/// can fire for a pin that names a file which exists and runs — a bare or
/// relative pin (#536's own shape, resolved through the *agent's* `$PATH`, or
/// against its cwd, at hook-fire time) and a `target/{debug,release}` path. That
/// is deliberate and is the whole point of #536's read side, so do not describe
/// this as pruning only what is positively gone; it prunes what the deck would
/// refuse to write.
fn command_is_replaceable(command: &str, binary_path: &str) -> bool {
    command_is_this_binary(command, binary_path)
        || command_is_dead_deck(command, binary_path)
        || command_is_superseded_deck(command, binary_path)
}

/// Whether `command` is a deck command naming an install this copy supersedes
/// ([`crate::agent_hook_config::pin_is_superseded_sibling`]), whose rule under a
/// retired event the takeover would otherwise leave behind.
fn command_is_superseded_deck(command: &str, binary_path: &str) -> bool {
    deck_command_executable(command)
        .is_some_and(|exe| crate::agent_hook_config::pin_is_superseded_sibling(&exe, binary_path))
}

/// Whether an install by `binary_path` owns `command` under an event it
/// INSTALLS: any deck install sharing its basename, live or not
/// ([`crate::agent_hook_config::is_replaceable_deck_install`]) — one deck
/// entry per event (PRD #1487). Wider than [`command_is_replaceable`], which
/// still governs the retired-event sweep: there the deck has nothing to put in
/// the removed command's place, so a live sibling's rule is left alone.
fn command_is_deck_install(command: &str, binary_path: &str) -> bool {
    deck_command_executable(command)
        .is_some_and(|exe| crate::agent_hook_config::is_replaceable_deck_install(&exe, binary_path))
}

/// Refresh this install's command hook inside ONE event array **without moving
/// any rule or handler that is already there**, returning whether it found a
/// position to claim.
///
/// **Why position is a correctness property here and nowhere else in the deck**
/// (issue #1034). Codex addresses a trust grant by a FILE-POSITIONAL key —
/// `<sourcePath>:<event_snake>:<group_idx>:<handler_idx>`, where `group_idx` is
/// the rule's index in the event array and `handler_idx` the handler's index
/// inside that rule. `<CODEX_HOME>/hooks.json` is the **user's own** user-scope
/// hooks file (`source: "user"`); the deck shares it and does not own it. So
/// moving a rule the deck did not write re-keys the user's grant: the record
/// they trusted stops binding to their handler — left behind under the old key,
/// or overwritten outright when the deck's own rule lands on that very key (see
/// below) — and Codex refuses to run the handler until they re-review it
/// (`1 hook needs review before it can run`). The deck never touched their
/// rule — it relocated it, and the relocation is what broke the binding.
///
/// **Measured against real codex-cli 0.149.0**, driven through the shipped
/// `hooks install --agent codex` with the deck's rule at index 0 and a user's
/// `/usr/bin/env USER_HOOK=1` appended at index 1, both carrying the
/// `[hooks.state]` record Codex itself writes. Before a re-install the user's
/// entry reports `pre_tool_use:1:0 trustStatus: trusted`. After the old
/// strip-then-append it reports `pre_tool_use:0:0 trustStatus: modified` — it
/// was moved onto the deck's own stale `:0:0` record, whose hash does not match
/// it. Through this function, even with the deck's command CHANGED so it is a
/// real refresh rather than a no-op, the user stays at `:1:0 trusted`.
///
/// **And the user's record was not merely orphaned — it was OVERWRITTEN**,
/// which is worse than issue #1034 states and is the sharpest reason to fix
/// this at the position rather than by migrating records afterwards. The deck's
/// rule landed on `:1:0`, the key the user's handler had been occupying, and
/// [`upsert_trust_record`] updates whatever row is already at a key. Measured on
/// the same run: `[hooks.state]` afterwards holds the deck's hash at BOTH
/// `:0:0` and `:1:0`, and the user's hash is gone from the table entirely. So
/// re-trusting in `/hooks` is the way back: what is lost is the user's grant
/// itself, not a hash that could be recomputed from their definition.
///
/// (With only the user's record present — the deck's own hooks left untrusted —
/// the same move reads `untrusted` at `:0:0` rather than `modified`. Same
/// outcome for the user, different wording from Codex, so do not pin either
/// spelling as the symptom.)
///
/// So: **only removal shifts**. Appending at the end of the array moves nothing,
/// which is why the caller's fallback is safe; overwriting in place moves
/// nothing, which is what this does.
///
/// What it claims, and the order it looks in, is `strip_deck_commands`'s own
/// walk order — rules in order, and within a rule its nested `hooks` handlers in
/// order — so the FIRST replaceable command wins. That the claim is the *first*
/// match is load-bearing: every surplus match then sits after it, so nothing
/// done to those can move the claim or empty a rule ahead of it.
///
/// **Surplus handlers are removed only from the TAIL of a rule**, and that is
/// the correction Greptile's P1 on PR #1166 forced. Removing a handler that a
/// surviving one follows shifts that survivor's `handler_idx` — this very
/// defect one level down, and the first draft did it to a rule shaped
/// `[deck-claimed, deck-surplus, user]`, moving the user from `:0:2` to
/// `:0:1`. An interior surplus is therefore kept and REFRESHED instead, which
/// costs a second firing of the deck's own hook and buys the user's grant. It
/// is refreshed rather than merely left alone because a stale dead pin in place
/// is an exec failure on every event, where a duplicate is not.
///
/// Three deliberate conservatisms:
///
/// - **Only the `command` string is overwritten.** Every other key on the
///   handler object — `async`, `timeoutSec`, anything a user hand-added — and
///   the rule's own `matcher` are left exactly as they were. That is the
///   "never rewrite more of a third-party file than the deck put there" rule
///   this module already follows, and it also keeps Codex's `currentHash`
///   stable across a steady-state install: the hash is a SHA-256 over command +
///   `matcher` + `async`, so an unchanged command under preserved siblings
///   leaves the deck's own grant valid instead of churning it.
/// - **An interior rule emptied by the surplus sweep is kept, not dropped.**
///   Measured on 0.149.0 in both shapes this sweep can leave — `{"hooks": []}`
///   and a bare `{}` — placed at index 1: the handlers either side reported
///   `pre_tool_use:0:0` and `pre_tool_use:2:0`, with `warnings` and `errors`
///   both empty. So an emptied rule contributes no trust key of its own, draws
///   no complaint, and still consumes its `group_idx` — which is exactly what
///   makes keeping it preserve the indices of everything after it. A TRAILING
///   emptied rule is dropped (PRD #1487): nothing follows it to re-key.
/// - **The legacy flat rule shape (`{"command": …}`) claims nothing, but is
///   still swept.** This adapter's writer emits only the nested shape, so a
///   flat deck-owned rule here came from somewhere else, and how Codex indexes
///   a handler inside one has not been measured. A flat match reached before
///   any nested one therefore returns `false` and hands the whole array back to
///   the caller's strip-then-append path — the pre-#1034 behaviour, unchanged —
///   rather than guessing at a shape no probe covers. A flat match reached
///   *after* the claim is removed, which is safe for a measured reason rather
///   than a hopeful one: a rule carrying no `hooks` array contributes no
///   listed entry at all, so it holds no trust key and taking its `command`
///   out moves nothing. (It also never ran under Codex, so this is tidying
///   rather than a duplicate-fire fix.)
///
/// **What it claims is any install of the deck, not only this one** (PRD
/// #1487, [`command_is_deck_install`]): a different still-valid install's
/// handler is consolidated into the one this install keeps, rather than left
/// beside it as issue #730 had it. The logic is shared with the Claude
/// writer — `agent_hook_config::consolidate_deck_handlers_in_place`.
fn refresh_deck_rule_in_place(rules: &mut Vec<Value>, command: &str, binary_path: &str) -> bool {
    crate::agent_hook_config::consolidate_deck_handlers_in_place(rules, command, |cmd| {
        command_is_deck_install(cmd, binary_path)
    })
    .is_some()
}

/// Merge the deck's command hooks for `command` — the command built for
/// `binary_path` — into an existing `hooks.json` value (or `{}`), preserving any
/// user-authored hooks and refreshing (not duplicating) this binary's own prior
/// deck entries.
///
/// `binary_path` is passed alongside the already-built `command` because the two
/// answer different questions: `command` is what gets WRITTEN, `binary_path` is
/// what decides which existing deck commands may be overwritten.
///
/// **Preserving a user hook's POSITION is part of preserving it** (issue
/// #1034). Codex keys a trust grant by a rule's index in the event array, so
/// leaving a user's rule untouched while moving it still breaks their grant.
/// Under the events this installs, the refresh is therefore in place — see
/// [`refresh_deck_rule_in_place`], which carries the measurement. The one place
/// an index can still move is the retired-event sweep below, because removing a
/// rule is what that sweep IS.
///
/// Under [`InstallMode::Automatic`] a deck entry naming another live, durable
/// install is kept rather than replaced (PRD #1487 —
/// [`crate::agent_hook_config::auto_install_kept_entry`]), and an event with
/// no such entry gets the first kept install's command rather than this
/// binary's. Returns every binary the installed events now name — the first
/// kept install's first, then any other an event kept for itself — which is
/// what the trust write has to be about: events that already named different
/// live installs keep them, and each of those commands needs its own grant
/// (Qodo 4200693859).
fn install_impl(
    root: &mut Value,
    command: &str,
    binary_path: &str,
    mode: InstallMode,
) -> Vec<String> {
    use crate::agent_hook_config::strip_deck_commands;

    if !root.is_object() {
        *root = json!({});
    }
    let obj = root.as_object_mut().expect("root is an object");
    if !obj.get("hooks").is_some_and(Value::is_object) {
        obj.insert("hooks".into(), json!({}));
    }
    let hooks = obj
        .get_mut("hooks")
        .and_then(Value::as_object_mut)
        .expect("hooks is an object");

    // Clear THIS install's leftovers under an event it no longer installs, so a
    // re-install after `CODEX_HOOK_EVENTS` shrinks orphans none of its own rules.
    // Same predicate as the installed-event sweep below, deliberately: a deck
    // command under a retired event is NOT dead merely because this deck stopped
    // installing that event. What `CODEX_HOOK_EVENTS` describes is what this
    // deck writes, not what Codex runs — measured on 0.149.0, which accepts a
    // `SessionEnd` command hook and enumerates it as `eventName: "sessionEnd"`,
    // `enabled: true`, with no warning, while `SessionEnd` is not in the list
    // above. So a wide sweep here can delete a live hook belonging to a user or
    // to a newer sibling install, which is issue #730's own defect one door
    // along. (`Notification` and `TurnStart` were dropped as unknown in the same
    // probe, so the class is real but not every name is in it.)
    //
    // The consequence, stated rather than left to be discovered: a FOREIGN
    // install's retired-event hook is left in place by install — unless this
    // copy supersedes that install (issue #1637's takeover), which repointed its
    // installed events here and leaves nothing else to remove its retired ones
    // (`command_is_superseded_deck`) — with two
    // exceptions (PRD #1497 audit F4, `remediate_retired_deck_handlers`),
    // which apply only to a command naming a deck install (this binary, or an
    // executable sharing its basename; audit A1): a user's own executable
    // that merely ends in the deck's verb is never touched. One whose
    // executable has no safe spelling is removed, and one in the legacy
    // `DOT_AGENT_DECK_BIN` wrapper, or one whose executable needs quoting and
    // is not spelled as the current command for it, is rebuilt into the
    // current form in place. Codex runs `SessionEnd`, so leaving either would
    // leave it runnable.
    // `uninstall_from` still clears every deck-signature command wide.
    //
    // Trust, for those two: a removal leaves the removed handler's trust record
    // behind, and since Codex pins a grant to the hash of command, `matcher`
    // and `async`, that record authorises nothing but the removed command. A
    // handler that followed it in the same rule moves up one index and is held
    // for review, as any re-keyed grant is (issue #1034); an emptied rule is
    // kept unless it is the last, so no later rule moves. A rebuild moves
    // nothing, but changes the command and so its hash: the trust write grants
    // the rebuilt command only when it names a binary the install named (this
    // binary, or a sibling an automatic install kept), exactly as for any
    // command the install writes, and Codex otherwise holds it for review.
    //
    // An event key left empty is NOT dropped by this INSTALL sweep, though
    // `uninstall` drops it: nothing here is a reason to rewrite more of a
    // third-party file than the deck put there.
    let keys: Vec<String> = hooks.keys().cloned().collect();
    for key in keys {
        if CODEX_HOOK_EVENTS.contains(&key.as_str()) {
            continue;
        }
        if let Some(arr) = hooks.get_mut(&key).and_then(Value::as_array_mut) {
            strip_deck_commands(arr, |cmd| command_is_replaceable(cmd, binary_path));
            crate::agent_hook_config::remediate_retired_deck_handlers(
                arr,
                command_is_deck_owned,
                deck_command_executable,
                binary_path,
                HOOK_COMMAND_SUFFIX,
                HOOK_SHELL,
            );
        }
    }

    let kept = |rules: &[Value]| {
        crate::agent_hook_config::auto_install_kept_entry(
            rules,
            binary_path,
            HOOK_SHELL,
            |cmd| command_is_deck_install(cmd, binary_path),
            deck_command_executable,
            expected_hook_command,
        )
    };
    let keeper = match mode {
        InstallMode::Explicit => None,
        InstallMode::Automatic => CODEX_HOOK_EVENTS.iter().find_map(|event| {
            hooks
                .get(*event)
                .and_then(Value::as_array)
                .and_then(|rules| kept(rules))
        }),
    };
    let mut named = vec![KeptDeckEntry::named_binary(keeper.as_ref(), binary_path)];
    for &event in CODEX_HOOK_EVENTS {
        let arr = hooks.entry(event.to_string()).or_insert_with(|| json!([]));
        if !arr.is_array() {
            *arr = json!([]);
        }
        let arr = arr.as_array_mut().expect("hook event value is an array");
        let kept_here = match mode {
            InstallMode::Explicit => None,
            InstallMode::Automatic => kept(arr),
        };
        let named_here =
            KeptDeckEntry::named_binary(kept_here.as_ref().or(keeper.as_ref()), binary_path);
        if !named.contains(&named_here) {
            named.push(named_here);
        }
        let command = KeptDeckEntry::command_for(kept_here.as_ref(), keeper.as_ref(), command);
        let entry = json!({
            "hooks": [ { "type": "command", "command": command } ]
        });
        // Normalize down to ONE deck rule per event (PRD #1487): this
        // binary's own, plus every other install of the deck sharing its
        // basename, live or dead — a different still-valid install is
        // consolidated rather than kept alongside as issue #730 had it, because
        // a second rule fires every hook twice and is a new untrusted entry
        // Codex holds every start on.
        //
        // REFRESH IN PLACE FIRST (issue #1034). Codex's trust keys are
        // file-positional, so removing this install's rule and appending a
        // fresh one re-keyed every user rule that happened to sit after it and
        // silently untrusted the user's own hook. Overwriting the command where
        // it already sits moves nothing at all;
        // `refresh_deck_rule_in_place` has the measurement and the three
        // conservatisms. Only when it finds nothing of ours to claim does the
        // old path run — and then the strip removes nothing (there was no
        // replaceable command to remove) and the push lands at the END of the
        // array, which shifts no existing index either.
        //
        // The one shift this does NOT remove is the retired-event sweep above:
        // taking a deck rule out of an event the deck no longer installs is a
        // removal, and a removal cannot help but move what follows it. That
        // path fires only when `CODEX_HOOK_EVENTS` shrinks, and there is
        // nothing to overwrite it with, so it is left as it is rather than
        // papered over with a tombstone rule.
        if !refresh_deck_rule_in_place(arr, command, binary_path) {
            strip_deck_commands(arr, |cmd| command_is_deck_install(cmd, binary_path));
            arr.push(entry);
        }
    }
    named
}

/// Reject a structurally-incompatible existing `hooks.json` shape without
/// mutating it. Accepts a missing `hooks` key (created on install) and an empty
/// object, but rejects a non-object root, a non-object `hooks`, or any event
/// value that is not an array — so a merge never silently replaces user content
/// it doesn't understand (finding #1).
fn validate_structure(root: &Value) -> io::Result<()> {
    let incompatible = |what: &str| {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("existing hooks.json is structurally incompatible: {what}"),
        )
    };
    if !root.is_object() {
        return Err(incompatible("root is not a JSON object"));
    }
    let Some(hooks) = root.get("hooks") else {
        return Ok(()); // missing `hooks` is fine — install creates it
    };
    let Some(hooks) = hooks.as_object() else {
        return Err(incompatible("`hooks` is not a JSON object"));
    };
    for (event, value) in hooks {
        if !value.is_array() {
            return Err(incompatible(&format!(
                "hook event `{event}` is not an array"
            )));
        }
    }
    Ok(())
}

/// Testable core: merge the deck's hooks into `<codex_home>/hooks.json`, writing
/// the file atomically (creating the home dir if needed). `binary_path` is the
/// absolute `dot-agent-deck` path the hook command should invoke.
///
/// Safety contract (findings #1, #14, L-2, M-2): the read-modify-write is
/// serialized by [`INSTALL_LOCK`] and published atomically. Only a missing file
/// is treated as empty. Malformed JSON is backed up to `hooks.json.bak` and the
/// call errors (never discarded); a structurally-incompatible shape errors
/// WITHOUT touching the file; unreadable content propagates its error unwritten.
pub fn install_to(codex_home: &Path, binary_path: &str) -> std::io::Result<()> {
    install_to_reporting(codex_home, binary_path, InstallMode::Explicit).map(|_| ())
}

/// The automatic install's seam: [`install_to`] under
/// [`InstallMode::Automatic`], which keeps another live durable install's entry
/// rather than replacing it (PRD #1487). Returns whether the file changed and
/// every binary its entries now name, the first kept install's first.
pub(crate) fn auto_install_to(
    codex_home: &Path,
    binary_path: &str,
) -> std::io::Result<(bool, Vec<String>)> {
    install_to_reporting(codex_home, binary_path, InstallMode::Automatic)
}

/// [`install_to`], reporting whether it changed the definitions and the binary
/// they name. Equal merged definitions are not written at all (PRD #1487): the
/// file keeps its bytes, formatting, inode and mtime, so an unchanged install
/// is invisible to Codex and to anything watching the file.
fn install_to_reporting(
    codex_home: &Path,
    binary_path: &str,
    mode: InstallMode,
) -> std::io::Result<(bool, Vec<String>)> {
    let path = codex_home.join("hooks.json");
    // Before the config is read, so a refusal leaves it as it was (PRD #1497).
    crate::agent_hook_config::ensure_hook_path_is_safe_for(binary_path, HOOK_SHELL)?;
    // Before the directory, the backup and the temp file (PRD #1487).
    crate::config_write_guard::ensure_config_write_allowed(&path)?;
    std::fs::create_dir_all(codex_home)?;

    let _guard = INSTALL_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    // Across processes too: every wrapper starting a Codex pane runs this.
    let _config_lock = crate::agent_hook_config::lock_config(&path)?;

    let mut root = match std::fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => value,
            Err(parse_err) => {
                // Preserve the user's bytes (best-effort backup) and refuse to
                // overwrite — never discard content we couldn't parse. The copy
                // is created exclusively, not `std::fs::write`n: that followed a
                // symlink planted at this predictable `.bak` name (#731), and it
                // never replaces a `.bak` that is already there (#537).
                let backup = crate::agent_hook_config::backup_malformed(&path, &bytes);
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!(
                        "existing hooks.json is not valid JSON ({}): {parse_err}",
                        crate::agent_hook_config::preserved_phrase(&backup)
                    ),
                ));
            }
        },
        Err(e) if e.kind() == ErrorKind::NotFound => json!({}),
        // Unreadable (permissions, etc.): propagate rather than overwrite.
        Err(e) => return Err(e),
    };

    validate_structure(&root)?;

    // Through [`expected_hook_command`], not a parallel `build_command` call
    // (issue #730, auditor N-A). The trust write compares a listed entry against
    // that function's output byte-for-byte, so there must be ONE construction
    // site rather than two that happen to read the same two constants: the
    // invariant "install and trust cannot spell the command differently" is then
    // structural, the way S-2 made the trust half structural, instead of held by
    // duplication that a future edit to either site quietly breaks.
    let command = expected_hook_command(binary_path);
    let before = root.clone();
    let named = install_impl(&mut root, &command, binary_path, mode);
    if root == before {
        return Ok((false, named));
    }
    let contents = serde_json::to_string_pretty(&root)?;
    crate::agent_hook_config::write_atomic(codex_home, &path, contents.as_bytes())?;
    Ok((true, named))
}

/// Whether the active `CODEX_HOME`'s `hooks.json` declares any command hook NOT
/// authored by the deck. Returns:
/// - `Ok(false)` when the file is absent or contains only deck-owned command
///   hooks;
/// - `Ok(true)` when a non-deck command hook is present, or when no `CODEX_HOME`
///   resolves (conservative default);
/// - `Err` when the file exists but is unreadable/malformed.
///
/// **DIAGNOSTIC ONLY (PRD #20 §4.1.4).** This used to be a *precondition* for
/// injecting the invocation-global `--dangerously-bypass-hook-trust`, since that
/// flag would have trusted the user's third-party hooks along with the deck's.
/// That flag is deleted: trust is now per-hook, hash-pinned, and scoped by
/// [`deck_owned_entries`], so a foreign hook in the very same `hooks.json` simply
/// stays untrusted while the deck's own entries are trusted. Do NOT reinstate the
/// coupling — gating scoped trust on this would only degrade users who happen to
/// have hooks of their own.
///
/// It inspects `CODEX_HOME/hooks.json` only. Project-local (`<repo>/.codex`),
/// plugin, and `config.toml`-defined hooks are NOT inspected here; the residual
/// is documented in `docs/develop/agent-adapters.md`.
pub fn foreign_command_hooks_present() -> std::io::Result<bool> {
    let Some(home) = codex_home() else {
        return Ok(true);
    };
    foreign_command_hooks_present_in(&home)
}

/// The resolved active Codex home the way Codex itself would (`$CODEX_HOME`, else
/// `$HOME/.codex`), or `None` when neither resolves. PRD #20 Greptile finding #2:
/// the wrapper resolves this ONCE and PINS it on the spawned Codex child's
/// environment so the home the deck vetted and installed into is exactly the home
/// Codex loads — vet and launch use the same, deck-controlled home instead of a
/// value a launcher could drift between the two.
pub fn active_codex_home() -> Option<PathBuf> {
    codex_home()
}

/// Like [`foreign_command_hooks_present`] but against an EXPLICIT `home`, so a
/// caller can resolve the home once and vet the SAME path it will pin on the
/// child (finding #2). Returns `Ok(false)` when the file is absent.
pub fn foreign_command_hooks_present_in(home: &Path) -> std::io::Result<bool> {
    let path = home.join("hooks.json");
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let root: Value =
        serde_json::from_slice(&bytes).map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
    Ok(any_foreign_command_hook(&root))
}

/// Walk `root.hooks.<event>[].hooks[]` and report whether any `type == "command"`
/// handler's command is NOT deck-owned (per [`command_is_deck_owned`]).
fn any_foreign_command_hook(root: &Value) -> bool {
    let Some(hooks) = root.get("hooks").and_then(Value::as_object) else {
        return false;
    };
    for rules in hooks.values() {
        let Some(rules) = rules.as_array() else {
            continue;
        };
        for rule in rules {
            let Some(handlers) = rule.get("hooks").and_then(Value::as_array) else {
                continue;
            };
            for handler in handlers {
                if handler.get("type").and_then(Value::as_str) != Some("command") {
                    continue;
                }
                let foreign = handler
                    .get("command")
                    .and_then(Value::as_str)
                    .is_some_and(|command| !command_is_deck_owned(command));
                if foreign {
                    return true;
                }
            }
        }
    }
    false
}

/// Silently install the Codex hooks into the active `CODEX_HOME`. Guarded
/// (`CODEX_HOME`/`HOME` must resolve), idempotent-overwrite, never a
/// throwaway/`/tmp` write. Invoked from the wrapper ([`crate::wrap::run_wrap`])
/// just before a `codex` child is spawned, so the hooks are on disk before Codex
/// boots and discovers them. Failures are swallowed (best-effort, like Claude's
/// `auto_install`): a missing home or unwritable dir degrades to the coarse
/// stdout fallback rather than blocking the spawn.
///
/// Returns every binary the deck's definitions name afterwards, or `None` if
/// the install failed. That is this process's durable path unless another live,
/// durable install's entry was already there — an automatic install keeps that
/// one rather than replacing it (PRD #1487), and keeps each event's own when
/// events name different live installs. The caller needs them to build the
/// expected commands [`trust_deck_hooks_for`] compares against (issue #730) —
/// the SAME values, so install and trust can never be about different binaries.
pub fn auto_install() -> Option<Vec<String>> {
    try_auto_install_in(&codex_home()?)
        .map_err(|e| tracing::warn!("auto-install: {e}"))
        .ok()
}

/// [`auto_install`] into `home`, returning why it wrote nothing rather than
/// logging it.
fn try_auto_install_in(home: &Path) -> Result<Vec<String>, String> {
    // PRD #381: never `current_exe()` directly — a `target/debug` path written
    // here is gone the moment its worktree is pruned, and this write is silent
    // and automatic. A refusal writes nothing and warns; `hooks.json` is left
    // exactly as it was.
    let binary_path = crate::platform::paths::durable_binary_path()?;
    // Automatic: another live durable install's entry is kept, and the trust
    // write is then about that install's command (PRD #1487).
    let (changed, named) = auto_install_to(home, &binary_path)
        .map_err(|e| format!("failed to write Codex hooks.json: {e}"))?;
    if changed {
        crate::agent_hook_config::log_auto_install_change(
            "codex",
            &home.join("hooks.json"),
            &named.join(", "),
            "codex auto-install",
        );
    }
    Ok(named)
}

/// The exact hook command the deck writes for `binary_path` — what
/// [`install_to`] puts in `hooks.json` and what [`trust_deck_hooks_in`] compares
/// a listed entry against.
///
/// **The single construction site for both, deliberately.** Both callers used to
/// call `build_command` themselves with the same two constants, which made "the
/// install and the trust write cannot spell the command differently" a property
/// of two sites agreeing rather than of there being one site (issue #730,
/// auditor N-A). Do not inline it back into either.
pub fn expected_hook_command(binary_path: &str) -> String {
    crate::agent_hook_config::build_command(binary_path, HOOK_COMMAND_SUFFIX, HOOK_SHELL)
}

/// Remove the deck's own hook rules from `<codex_home>/hooks.json`, leaving every
/// user-authored rule (and any file the deck can't parse) alone. The counterpart
/// of [`install_to`], backing `dot-agent-deck hooks uninstall --agent codex`
/// (PRD #20 §4.2.1 — the documented CLI). A missing file is a no-op.
pub fn uninstall_from(codex_home: &Path) -> std::io::Result<()> {
    // Wide ownership on purpose: uninstall removes the deck's rules wholesale,
    // whichever install wrote them.
    uninstall_owned_from(codex_home, command_is_deck_owned)
}

/// Remove the hooks in `codex_home` that run the deck at `binary_path`, with the
/// trust Codex recorded for them, and leave another copy's (PRD #2829, `hooks
/// uninstall --only-this-program`). Returns whether there were any. Trust that
/// cannot be dropped is logged: a record without its hook does nothing.
pub fn uninstall_program_from(codex_home: &Path, binary_path: &str) -> std::io::Result<bool> {
    let owned = |command: &str| command_is_this_binary(command, binary_path);
    // Asked first, because dropping the trust starts Codex.
    if !names_a_hook(codex_home, owned)? {
        return Ok(false);
    }
    crate::agent_hook_config::refuse_symlinked_destination(&codex_home.join("hooks.json"))?;
    if let Err(e) = untrust_matching_hooks_in(codex_home, DeckCommandMatch::Program(binary_path)) {
        tracing::warn!("codex hooks uninstall: could not drop scoped hook trust: {e}");
        // Only a linked `config.toml` is the user's to clean.
        if let Err(linked) =
            crate::agent_hook_config::refuse_symlinked_destination(&codex_home.join(CONFIG_TOML))
        {
            eprintln!("Codex: the trust recorded for the removed hooks stays: {linked}");
        }
    }
    uninstall_owned_from(codex_home, owned)?;
    Ok(true)
}

/// Whether `codex_home`'s `hooks.json` has a command `owned` accepts.
fn names_a_hook(codex_home: &Path, owned: impl Fn(&str) -> bool) -> io::Result<bool> {
    let bytes = match std::fs::read(codex_home.join("hooks.json")) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let root: Value = serde_json::from_slice(&bytes)
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("hooks.json: {e}")))?;
    Ok(root
        .get("hooks")
        .and_then(Value::as_object)
        .is_some_and(|hooks| {
            hooks
                .values()
                .filter_map(Value::as_array)
                .flat_map(|rules| crate::agent_hook_config::rule_command_strs(rules))
                .any(owned)
        }))
}

/// Refuse when `codex_home`'s `hooks.json` is a link with the deck's hooks in it,
/// which [`uninstall_from`] leaves alone. For before the trust is dropped, which
/// those hooks still need.
pub fn refuse_linked_uninstall(codex_home: &Path) -> io::Result<()> {
    let linked =
        crate::agent_hook_config::refuse_symlinked_destination(&codex_home.join("hooks.json"));
    if linked.is_err() && names_a_hook(codex_home, command_is_deck_owned)? {
        return linked;
    }
    Ok(())
}

/// Remove the rules whose command `owned` accepts from `codex_home`.
fn uninstall_owned_from(codex_home: &Path, owned: impl Fn(&str) -> bool) -> std::io::Result<()> {
    let path = codex_home.join("hooks.json");

    let _guard = INSTALL_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let _config_lock = crate::agent_hook_config::lock_config(&path)?;

    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut root: Value = serde_json::from_slice(&bytes)
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("hooks.json: {e}")))?;
    validate_structure(&root)?;
    let before = root.clone();
    if let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) {
        for value in hooks.values_mut() {
            if let Some(arr) = value.as_array_mut() {
                // Command granularity is what keeps a user's sibling handler
                // sharing the rule object from going with them (issue #730).
                crate::agent_hook_config::strip_deck_commands(arr, &owned);
            }
        }
        hooks.retain(|_, value| !value.as_array().is_some_and(|arr| arr.is_empty()));
    }
    // Nothing of the deck's was there: leave the user's file untouched rather
    // than reserializing it (PRD #1487).
    if root == before {
        return Ok(());
    }
    crate::agent_hook_config::refuse_symlinked_destination(&path)?;
    let contents = serde_json::to_string_pretty(&root)?;
    crate::agent_hook_config::write_atomic(codex_home, &path, contents.as_bytes())
}

// ---------------------------------------------------------------------------
// PRD #20 §4.1.1/§4.1.2 — scoped, hash-pinned per-hook trust
// ---------------------------------------------------------------------------

/// The name of Codex's per-hook trust store, relative to the Codex home. Trust
/// records live ONLY here: writing a `state` key inside `hooks.json` is rejected
/// by Codex outright (`unknown field 'state'`), which stops the whole file from
/// parsing.
const CONFIG_TOML: &str = "config.toml";

/// How long [`list_hooks_in`] waits for `codex app-server` to answer before giving
/// up (measured round trip on a real Codex 0.144.4: ~0.17 s). The listing is
/// best-effort — a timeout returns `Err` and the caller degrades.
const HOOKS_LIST_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the wrapper's trust write ([`crate::wrap`], right before it launches
/// Codex in a deck pane) waits for `hooks/list`, in place of
/// [`HOOKS_LIST_TIMEOUT`].
///
/// That launch is the one the trust is for, so giving up early costs more there:
/// the hooks stay untrusted and Codex 0.160.0 stops on its "1 hook needs review
/// before it can run" dialog, and a prompt typed into the pane goes nowhere
/// until someone presses `t` there. Five seconds
/// was not enough on a starved box. During PRD #1631's lane-2 run
/// `question_live_004` met that dialog twice, and on the same box (`io full`
/// 56–95%) `hooks/list` measured 3.4–27.7 s on a fresh Codex home and 0.19–2.1 s
/// on one that had answered before, with almost all of the time spent before
/// `initialize` answered. The wait returns as soon as the reply arrives, so a
/// Codex that answers within the old 5 s waits no longer than before; what the
/// wider ceiling costs is a pane whose Codex launches up to 30 s later when
/// `codex app-server` answers slowly or never.
///
/// This bounds the listing wait only, not the pane. The rest of the wrapper's
/// spawn prep has waits of its own: the `hooks.json` install and the
/// `config.toml` trust write each take a cross-process lock that waits up to
/// 10 s (`crate::agent_hook_config::lock_config`), so the whole prep can hold
/// Codex's launch for about 50 s. Threading one deadline through
/// `crate::wrap::codex_spawn_prep` is not done here. A task delegated to the
/// pane meanwhile waits in its inbox until Codex is up to take it.
/// The daemon's and the TUI's startup install and `hooks install` keep the
/// shorter bound, since none of them is about to launch Codex. The startup one
/// runs its trust write on a thread of its own, so even that bound no longer
/// holds back the daemon's socket bind or the TUI's first draw (issue #1665).
pub const SPAWN_HOOKS_LIST_TIMEOUT: Duration = Duration::from_secs(30);

/// One hook as Codex itself reports it from `hooks/list`. The deck never computes
/// these values: `current_hash` in particular is Codex's own canonicalization of
/// the definition, so recording it (rather than a hand-rolled sha256) is what
/// makes trust content-pinned and fail-closed — if Codex ever changes its hashing,
/// our stale record simply stops matching and the hooks don't run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexHookEntry {
    /// The full trust key: `<sourcePath>:<event_snake>:<group_idx>:<handler_idx>`.
    /// It MUST be used verbatim — a short `pre_tool_use:0:0` suffix does not match.
    pub key: String,
    /// The handler's command line, as Codex parsed it.
    pub command: String,
    /// The file the definition came from (`<CODEX_HOME>/hooks.json` for ours).
    pub source_path: PathBuf,
    /// Codex's hash of this exact definition (`sha256:…`), recorded as
    /// `trusted_hash`.
    pub current_hash: String,
    /// `untrusted` | `trusted` | `modified` — Codex's verdict for this entry.
    pub trust_status: String,
    /// `Some(true)` for a managed (root/MDM-provisioned) hook — never
    /// deck-owned. `None` means the listing did not carry `isManaged` at all,
    /// which [`deck_owned_entries`] resolves **per direction** rather than with
    /// one default (issue #730).
    ///
    /// **Why an `Option` and not a `bool`.** The field was decoded
    /// `.unwrap_or(false)`, i.e. "absent ⇒ not managed", which is the
    /// fail-**open** answer for the trust write's condition 3. Flipping the
    /// default instead would have silently narrowed the revocation, which needs
    /// the opposite answer. Keeping "absent" distinguishable is what lets each
    /// caller pick its own safe side; see [`deck_owned_entries`].
    ///
    /// **What was measured, scoped to the version.** Across four entry shapes
    /// under **codex-cli 0.149.0** — an ordinary user command hook, a
    /// deck-shaped one, a second handler inside a rule, and an `mcp_tool`
    /// handler whose entry carries a *different field set* entirely (no
    /// `command`, no `async`) — `isManaged` was present on **every** entry,
    /// always a real JSON bool. That last shape is the useful evidence: the
    /// field survives a handler-type variant that drops other fields, so it is
    /// a plain `bool` on the outer struct rather than something conditionally
    /// serialized. This is a claim about 0.149.0, not about Codex in general, so
    /// `None` is protocol drift rather than an expected state today.
    ///
    /// **An `isManaged: true` entry was NOT measured.** Managed hooks come from
    /// `/etc/codex/managed_config.toml`, which needs root, and the binary
    /// exposes no env override (`$CODEX_HOME/managed_config.toml` was tried and
    /// contributes nothing to the listing). That a struct which emits `false`
    /// will also emit `true` is a **serde argument** — a field serialized
    /// unconditionally has no `skip_serializing_if` — and not a measurement.
    pub is_managed: Option<bool>,
    /// The user's on/off toggle for this entry, from Codex's `/hooks` browser —
    /// orthogonal to trust, and never written by the deck (issue #730). `None`
    /// when the listing omitted it, which Codex itself reads as `true`
    /// (measured on 0.149.0: a record carrying only `trusted_hash` reported
    /// `enabled: true`).
    ///
    /// Issue #559: read to decide whether a trusted `UserPromptSubmit` will
    /// actually run — a trusted but disabled prompt hook reports nothing, so a
    /// wrapper must not vouch for it. See [`TrustOutcome::reports_prompts`].
    pub enabled: Option<bool>,
}

impl CodexHookEntry {
    /// The `<event_snake>` segment of [`Self::key`]
    /// (`<sourcePath>:<event_snake>:<group_idx>:<handler_idx>`), read from the
    /// right so a `:` inside the source path cannot shift it.
    pub fn event_snake(&self) -> Option<&str> {
        let mut parts = self.key.rsplitn(4, ':');
        let (_handler, _group, event) = (parts.next()?, parts.next()?, parts.next()?);
        parts.next()?;
        Some(event)
    }

    /// Issue #559: is this Codex's `UserPromptSubmit` hook, switched on? The
    /// one entry whose running is what lets a wrapped Codex pane confirm an
    /// automatic prompt.
    fn is_enabled_prompt_hook(&self) -> bool {
        self.event_snake() == Some("user_prompt_submit") && self.enabled != Some(false)
    }
}

/// One `hooks/list` reply: the entries Codex enumerated, and how many
/// `warnings` and `errors` it reported beside them (issue #1027).
///
/// Codex answers successfully even when it could not load part of a hooks file
/// — measured on codex-cli 0.149.0, invalid JSON, a malformed handler or an
/// unsupported handler type drop entries from `hooks` while the reply still
/// succeeds — and says so through `warnings`/`errors`. So a listing whose
/// `diagnostics` is non-zero may be missing positions that really are in the
/// file, which is exactly what [`trust_deck_hooks_in`]'s stale-record sweep must
/// not mistake for "that position is gone". The count is all a caller needs;
/// the messages themselves are Codex's, not ours to interpret.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HooksListing {
    /// Every hook Codex enumerated, in the order it reported them.
    pub entries: Vec<CodexHookEntry>,
    /// How many `warnings` plus `errors` the reply carried, across every group.
    pub diagnostics: usize,
}

/// Ask Codex itself for every hook it would load for `cwd` under `home`.
///
/// Mechanism (Codex 0.144.4, verified): `codex app-server` speaks line-delimited
/// JSON-RPC on stdio (an `[experimental]` surface). Two requests suffice, with no
/// credentials and no network:
///
/// ```text
/// → {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{…}}}
/// ← {"id":1,"result":{"userAgent":…,"codexHome":…}}
/// → {"jsonrpc":"2.0","id":2,"method":"hooks/list","params":{"cwds":["<cwd>"]}}
/// ← {"id":2,"result":{"data":[{"cwd":"…","hooks":[ <entry>, … ],
///                             "warnings":[],"errors":[]}]}}
/// ```
///
/// where each `<entry>` carries `key`, `eventName`, `command`, `sourcePath`,
/// `source`, `pluginId`, `isManaged`, `enabled`, `currentHash`, and `trustStatus`
/// (camelCase). This function is the ONE place that shape is decoded.
///
/// The listing is for `cwd`, and that is held two ways (issue #1652), because
/// what Codex loads depends on the directory: a trusted project's own
/// `.codex/hooks.json` adds entries, and its config can turn hooks off. The
/// child is spawned IN `cwd`, and the request names it in `cwds`, the field
/// codex-cli 0.160.0's `HooksListParams` schema declares. This used to send a
/// singular `cwd`, which 0.160.0 ignores — measured: the reply echoed the
/// child's own directory, not the requested one — while the child inherited
/// the caller's directory, so the listing was for wherever the caller sat.
/// Every caller today asks about `std::env::current_dir()`, so the two agreed
/// except when that directory could not be read and the caller fell back to
/// `home`: the child then sat in a deleted directory, and 0.160.0 exits there
/// without answering, so a deck started from one could record no trust at all.
/// Either half alone makes 0.160.0 list `cwd`; the spawn directory is the half
/// that does not depend on the field's name, since Codex falls back to it when
/// `cwds` is empty or unread.
///
/// `CODEX_HOME` is set to `home` on the child so the listing describes exactly the
/// home the deck installed into and pins on the Codex child. stderr is discarded,
/// the wait is bounded by [`HOOKS_LIST_TIMEOUT`], and the child is killed before
/// returning. EVERY failure — codex absent, non-zero exit, protocol drift, timeout
/// — is an `Err` so the caller degrades quietly (no spawn is ever blocked).
pub fn list_hooks_in(home: &Path, cwd: &Path) -> std::io::Result<HooksListing> {
    list_hooks_in_within(home, cwd, HOOKS_LIST_TIMEOUT)
}

/// [`list_hooks_in`] with the caller choosing how long to wait for the reply.
fn list_hooks_in_within(
    home: &Path,
    cwd: &Path,
    timeout: Duration,
) -> std::io::Result<HooksListing> {
    list_hooks_with(Path::new("codex"), home, cwd, timeout)
}

/// The `codex app-server` command [`list_hooks_with`] runs, in `cwd` with
/// `CODEX_HOME` = `home`, given the names of the variables in this process's
/// environment (`inherited`).
///
/// Issue #2002: this probe gets no `wrap::CODEX_EMBEDDED_ARGS`, because it
/// is outside the wrapper's direct-launch seam and is not a pane session.
/// `codex app-server` on stdio serves this one connection itself; choosing a
/// shared background server is what Codex's interactive startup does, which
/// the pair is there to stop. The probe asks for `hooks/list` only, starts
/// no thread or turn, so runs none of the deck's hooks, and is killed once
/// it answers or the wait runs out.
///
/// A listing is the deck's own probe, not a Codex session of the user's:
/// Codex exports its own telemetry when an `OTEL_*` endpoint is in its
/// environment, and this one would reach the user's backend as a
/// `codex-app-server` service the user never ran. For the same reason it
/// never carries a restore's one-shot resume request
/// ([`crate::telemetry::shim::RESUME_ENV_KEYS`], PRD #1790 stage 3), nor a
/// Start over's fresh-start request ([`crate::telemetry::shim::FRESH_ENV_KEYS`]):
/// the wrapper probes in the restored pane's environment, before the agent
/// starts, and the request is the agent's launch's to claim, not this call's.
fn probe_command(
    codex: &Path,
    home: &Path,
    cwd: &Path,
    inherited: impl IntoIterator<Item = std::ffi::OsString>,
) -> Command {
    // PRD #164: npm's `codex` is a `.cmd` on Windows.
    let mut command = Command::new(crate::platform::exe_lookup::program_to_start(
        codex.as_os_str(),
    ));
    crate::platform::helper::HelperCommand::as_helper(&mut command);
    for key in inherited {
        if key.to_string_lossy().starts_with("OTEL_") {
            command.env_remove(key);
        }
    }
    for key in crate::telemetry::shim::RESUME_ENV_KEYS
        .into_iter()
        .chain(crate::telemetry::shim::FRESH_ENV_KEYS)
    {
        command.env_remove(key);
    }
    command
        .arg("app-server")
        .current_dir(cwd)
        .env("CODEX_HOME", home);
    crate::platform::shell::skip_working_directory(&mut command);
    command
}

/// [`list_hooks_in_within`] with the `codex` program named, so a test can hand
/// it a stand-in without rewriting this process's `PATH`.
fn list_hooks_with(
    codex: &Path,
    home: &Path,
    cwd: &Path,
    timeout: Duration,
) -> std::io::Result<HooksListing> {
    let mut child = probe_command(codex, home, cwd, std::env::vars_os().map(|(key, _)| key))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    // PRD #164: npm's `codex.cmd` runs Node under `cmd.exe`, which the kill
    // below does not reach. Dropped on every return, which stops them all.
    #[cfg(windows)]
    let _tree = crate::platform::proc::ProbeJob::adopt(&child, "codex hooks/list probe");

    let requests = format!(
        "{}\n{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": {
                    "name": "dot-agent-deck",
                    "title": "dot-agent-deck",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "hooks/list",
            "params": { "cwds": [cwd.display().to_string()] }
        }),
    );

    // Keep the stdin handle ALIVE until the response is read: a real app-server
    // may treat EOF as "shut down" and exit before answering.
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::new(ErrorKind::BrokenPipe, "codex app-server: no stdin pipe"))?;
    let write_result = stdin
        .write_all(requests.as_bytes())
        .and_then(|()| stdin.flush());

    // Read on a helper thread so the wait is genuinely bounded (a blocked
    // `read_line` cannot be cancelled). The thread is detached; it ends when the
    // killed child's stdout closes.
    let response = write_result.and_then(|()| {
        let stdout = child.stdout.take().ok_or_else(|| {
            io::Error::new(ErrorKind::BrokenPipe, "codex app-server: no stdout pipe")
        })?;
        let (tx, rx) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    return;
                }
            }
        });
        read_hooks_list_reply(&rx, &mut stdin, hooks_list_deadline(timeout))
    });

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    response
}

/// The instant a `hooks/list` wait of `timeout` gives up at.
///
/// The timeout is the caller's choice, and `Instant + Duration` panics on
/// overflow, so a huge one such as `Duration::MAX` is clamped to a far-future
/// deadline (about a century) instead. Should even that not fit the platform's
/// `Instant`, the wait gives up at once and the caller degrades as it does on
/// any other timeout, rather than panicking.
fn hooks_list_deadline(timeout: Duration) -> Instant {
    const FAR_FUTURE: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);
    let now = Instant::now();
    now.checked_add(timeout)
        .or_else(|| now.checked_add(FAR_FUTURE))
        .unwrap_or(now)
}

/// Is this line the `hooks/list` **response**, as opposed to some other message
/// that happens to carry `id: 2`?
///
/// Three conditions, and the last two are the fix for issue #1033. A JSON-RPC
/// peer numbers its OWN requests from its OWN counter, so a server→client
/// *request* — `codex app-server` advertises several, e.g.
/// `account/chatgptAuthTokens/refresh`, `item/tool/requestUserInput`,
/// `mcpServer/elicitation/request` — can carry `id: 2` while being nothing to do
/// with the request the deck sent. Matching on the id alone therefore handed
/// [`parse_hooks_list`] a message with neither `result` nor `error`, which it
/// correctly rejected as `hooks/list reply carried no result`; and because the
/// old arm `return`ed, that ended the whole attempt with the genuine reply still
/// unread on the stream. So:
///
/// - `id == 2` — the id the deck itself sent for `hooks/list`;
/// - **no `method`** — a message carrying one is a request or a notification,
///   never a response (an explicit `method: null` is tolerated as absent, which
///   errs toward accepting a genuine reply);
/// - **`result` or `error` present** — the two shapes a JSON-RPC response can
///   take, and exactly what [`parse_hooks_list`] needs.
///
/// This is the defect stated from the code, not from any diagnosis of why a
/// particular host sees a particular stray message; the caller `continue`s past
/// anything this rejects, so being wrong about *which* messages arrive costs a
/// loop iteration rather than the call.
fn is_hooks_list_response(value: &Value) -> bool {
    let is_request_or_notification = value.get("method").is_some_and(|m| !m.is_null());
    value.get("id").and_then(Value::as_i64) == Some(2)
        && !is_request_or_notification
        && (value.get("result").is_some() || value.get("error").is_some())
}

/// Drain `rx` until the `hooks/list` response arrives or `deadline` passes,
/// answering anything the server asks us on the way past.
///
/// Split out of [`list_hooks_in`] so the matching can be driven from a synthetic
/// stream with no `codex` on the box (issue #1033). Everything that is not the
/// response — the `initialize` reply, notifications, and any server→client
/// request, including one that happens to reuse `id: 2` — is skipped rather than
/// returned on, so no single stray message can poison the call.
///
/// **Skipping a server→client REQUEST is not enough, and that is the second half
/// of #1033.** Ignoring a request leaves it *outstanding*: JSON-RPC gives the
/// server no way to learn that an answer is never coming, so a server that waits
/// on it before doing further work never answers `hooks/list` either, and the
/// call fails on `deadline` rather than on the stray message. That is what the
/// operator's `deck.log` shows across the first fix, measured on 2026-09-16
/// either side of `59073b60` (merged 2026-09-13T13:26:39Z): `hooks/list reply
/// carried no result` ran at 145–448 a day and went to **zero** the afternoon it
/// shipped, while `hooks/list did not answer in time` went from ≤8 a day to
/// 155–269 — the same population of spawns, failing the same way, one message
/// later. So every request is answered here, with `-32601`, which unblocks such a
/// server and is what a JSON-RPC client owes a peer regardless. Notifications
/// carry no `id` and are answered by nothing, per the spec.
///
/// `to_server` is the child's stdin. A failed write is DISCARDED on purpose: the
/// child may simply have exited, which the `Disconnected` arm reports on its own
/// terms, and a reply we could not send is no reason to fail a call whose real
/// answer may already be in the channel. Discarding it is only safe because the
/// write cannot take the process with it: nothing under `src/` restores
/// `SIGPIPE` to its default — [`crate::wrap`]'s handler installs on `SIGTERM`,
/// `SIGHUP` and `SIGINT` and on nothing else — so Rust's startup `SIG_IGN`
/// stands and writing into a dead app-server's stdin returns `EPIPE` rather
/// than killing the wrapper. Worth stating because this write happens LATER
/// than the request write above, at a point where the child much more plausibly
/// has already gone.
///
/// **The skipping is bounded by `deadline` and nothing else**, which is what
/// keeps `continue` from being a way to spin: `remaining` is recomputed every
/// iteration and is both the `recv_timeout` bound and, once zero, the exit. A
/// peer that floods messages makes the loop iterate faster, not for longer —
/// each iteration consumes one message and the total wait is still capped at
/// [`HOOKS_LIST_TIMEOUT`]. What the loop *accumulates* is bounded too, which is
/// [`SkippedLog`]'s whole job: it counts every skip and names only the first few,
/// each field clipped to [`MAX_FIELD`] so the peer chooses neither how many
/// descriptions we keep nor how long one is. What the loop *writes* is bounded by
/// [`MAX_DECLINES`], which is what stops a synchronous `writeln!` onto a stdin
/// nobody is draining from blocking past `deadline` — both bounds are Greptile
/// P2s on PR #1124, and both were holes in the first version of this fix.
fn read_hooks_list_reply(
    rx: &mpsc::Receiver<String>,
    to_server: &mut dyn io::Write,
    deadline: Instant,
) -> std::io::Result<HooksListing> {
    let mut skipped = SkippedLog::default();
    let mut declines = 0_usize;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(skipped.timed_out());
        }
        match rx.recv_timeout(remaining) {
            Ok(line) => match serde_json::from_str::<Value>(&line) {
                Ok(value) if is_hooks_list_response(&value) => return parse_hooks_list(&value),
                Ok(value) => {
                    skipped.record(&value);
                    if declines < MAX_DECLINES && decline_server_request(&value, to_server) {
                        declines += 1;
                    }
                }
                Err(_) => skipped.record_unparsable(),
            },
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(skipped.timed_out()),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    format!(
                        "codex app-server: exited without answering hooks/list{}",
                        skipped.summary()
                    ),
                ));
            }
        }
    }
}

/// Longest peer-supplied field this module will repeat into a log line or an
/// outgoing reply.
///
/// `method` and `id` come off the wire, so anything that echoes them is as long
/// as the peer chose to make it. Naming only eight messages bounds the COUNT and
/// not the SIZE, which is half a bound (Greptile P2 on PR #1124).
const MAX_FIELD: usize = 80;

/// Longest `id` [`decline_server_request`] will echo back.
///
/// JSON-RPC says a response echoes the request's id verbatim, so this one cannot
/// be clipped and still be correct — an absurd id is therefore not answered at
/// all, which is exactly the pre-#1033 behaviour for that message and costs a
/// request nobody sane sends.
const MAX_ID_BYTES: usize = 128;

/// How many requests one [`read_hooks_list_reply`] call will answer.
///
/// **This is what keeps a blocking write from outliving `deadline`** (Greptile
/// P2 on PR #1124). `writeln!` onto the child's stdin is synchronous, so a peer
/// that stops reading its own stdin could fill the pipe and block us with the
/// deadline unchecked — and a wedged peer is precisely the case this code exists
/// for, so that is not a hypothetical shape. With the two caps above, one reply
/// is at most ~`MAX_ID_BYTES + MAX_FIELD` plus a fixed envelope, so this many of
/// them is a few KB against a pipe buffer of 64 KiB on Linux: the write cannot
/// fill it and therefore cannot block. Answering the first few is also all the
/// fix needs — the point is to release a server WAITING on an outstanding
/// request, and a peer that sends hundreds is not waiting on one.
const MAX_DECLINES: usize = 8;

/// Clip a peer-supplied string to [`MAX_FIELD`], on a char boundary.
fn clip(text: &str) -> String {
    if text.len() <= MAX_FIELD {
        return text.to_string();
    }
    let mut end = MAX_FIELD;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// How many messages [`read_hooks_list_reply`] skipped, and what the first few
/// were, so a failure can say what arrived *instead of* the reply.
///
/// Issue #1033 had to be filed with its cause labelled a hypothesis, and this is
/// the reason: the only thing the log ever carried was `hooks/list reply carried
/// no result`, which names the stray message's shape and never its `method` or
/// its `id`. Thousands of occurrences bought no more information than one did.
/// Formatting happens only on the failure paths, so a call that succeeds pays
/// for nothing but the counting.
///
/// Bounded deliberately, in BOTH directions: `total` counts every skip while
/// `named` holds at most [`SKIPPED_NAMES`] descriptions, and each description
/// clips its peer-supplied fields to [`MAX_FIELD`]. Capping the count alone was
/// half a bound — eight descriptions of a megabyte apiece is still a megabyte of
/// log line, and `method` and `id` come straight off the wire.
#[derive(Default)]
struct SkippedLog {
    total: usize,
    named: Vec<String>,
}

/// How many skipped messages [`SkippedLog`] names before it merely counts.
const SKIPPED_NAMES: usize = 8;

impl SkippedLog {
    fn record(&mut self, value: &Value) {
        self.push(describe_message(value));
    }

    fn record_unparsable(&mut self) {
        self.push("unparsable line".to_string());
    }

    fn push(&mut self, description: String) {
        self.total += 1;
        if self.named.len() < SKIPPED_NAMES {
            self.named.push(description);
        }
    }

    /// The parenthetical a failure message carries, or **nothing at all** when
    /// nothing was skipped: "the server said nothing" and "the server said these
    /// other things" are different diagnoses and must not read alike.
    fn summary(&self) -> String {
        if self.total == 0 {
            return String::new();
        }
        let unnamed = self.total - self.named.len();
        let tail = if unnamed > 0 {
            format!(", and {unnamed} more")
        } else {
            String::new()
        };
        format!(
            " (skipped {} message(s): {}{tail})",
            self.total,
            self.named.join("; ")
        )
    }

    fn timed_out(&self) -> io::Error {
        io::Error::new(
            ErrorKind::TimedOut,
            format!(
                "codex app-server: hooks/list did not answer in time{}",
                self.summary()
            ),
        )
    }
}

/// Name a message the way whoever reads the log needs it: which of the three
/// JSON-RPC kinds it is, and the fields that identify it.
fn describe_message(value: &Value) -> String {
    let id = value.get("id").filter(|id| !id.is_null());
    match (value.get("method").and_then(Value::as_str), id) {
        (Some(method), Some(id)) => {
            format!("request {} id={}", clip(method), clip(&id.to_string()))
        }
        (Some(method), None) => format!("notification {}", clip(method)),
        (None, Some(id)) => format!("response id={}", clip(&id.to_string())),
        (None, None) => "message with neither method nor id".to_string(),
    }
}

/// Answer a server→client request with `-32601`, so a server that is waiting on
/// it can get on with `hooks/list` (issue #1033).
///
/// Only a **request** is answered. A `method` marks a request or a notification
/// and the presence of an `id` is what tells those two apart; a notification must
/// not be answered at all, and a response has no `method` to arrive here with.
///
/// `-32601` ("method not found") is the literal truth rather than a convenient
/// code: this client implements no server-initiated method whatsoever — it sends
/// two requests and reads their replies. Measured against codex-cli 0.149.0 that
/// an app-server accepts such a line on stdin without complaint and still answers
/// `initialize` and `hooks/list` normally, so answering cannot cost us the case
/// that already works.
fn decline_server_request(value: &Value, to_server: &mut dyn io::Write) -> bool {
    let Some(method) = value.get("method").and_then(Value::as_str) else {
        return false;
    };
    let Some(id) = value.get("id").filter(|id| !id.is_null()) else {
        return false;
    };
    // An id too large to echo is left unanswered rather than answered wrongly;
    // see `MAX_ID_BYTES`. Checked BEFORE building the reply so the oversized
    // value is never copied into one.
    if id.to_string().len() > MAX_ID_BYTES {
        return false;
    }
    let decline = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": -32601,
            "message": format!(
                "dot-agent-deck implements no server-initiated method ({})",
                clip(method)
            ),
        }
    });
    // Discarded deliberately — see `read_hooks_list_reply`.
    let _ = writeln!(to_server, "{decline}").and_then(|()| to_server.flush());
    true
}

/// Decode the `id: 2` `hooks/list` reply into entries, tolerating both the
/// per-`cwd` grouped shape (`result.data[].hooks[]`, what 0.144.4 returns) and a
/// flat `result.hooks[]`. An entry missing `key` or `currentHash` is DROPPED
/// rather than guessed at — a trust record without Codex's own hash is worthless.
/// A JSON-RPC `error` reply, or a reply with no recognizable hook array, is `Err`.
fn parse_hooks_list(response: &Value) -> std::io::Result<HooksListing> {
    if let Some(error) = response.get("error") {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("codex app-server: hooks/list failed: {error}"),
        ));
    }
    let result = response.get("result").ok_or_else(|| {
        io::Error::new(
            ErrorKind::InvalidData,
            "codex app-server: hooks/list reply carried no result",
        )
    })?;
    let groups: Vec<&Value> = match result.get("data").and_then(Value::as_array) {
        Some(data) => data.iter().collect(),
        None => vec![result],
    };
    let mut found_array = false;
    let mut entries = Vec::new();
    let mut diagnostics = 0;
    for group in groups {
        // Counted per group, BEFORE the group's hooks are looked at, so a group
        // that carries no `hooks` array still has its warnings counted (Qodo and
        // Greptile on PR #1519). A field that is present but not an array is
        // counted as one diagnostic rather than none: it is a shape we do not
        // understand, and the one consumer of this count only ever uses it to
        // decline a deletion (issue #1027). For the same reason, a group with
        // no `hooks` array and every entry dropped below count as one each:
        // each is something the listing does not report.
        for field in ["warnings", "errors"] {
            diagnostics += match group.get(field) {
                None | Some(Value::Null) => 0,
                Some(Value::Array(items)) => items.len(),
                Some(_) => 1,
            };
        }
        let Some(hooks) = group.get("hooks").and_then(Value::as_array) else {
            diagnostics += 1;
            continue;
        };
        found_array = true;
        for hook in hooks {
            let string = |field: &str| {
                hook.get(field)
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .filter(|s| !s.is_empty())
            };
            let (Some(key), Some(current_hash)) = (string("key"), string("currentHash")) else {
                diagnostics += 1;
                continue;
            };
            entries.push(CodexHookEntry {
                key,
                command: string("command").unwrap_or_default(),
                source_path: PathBuf::from(string("sourcePath").unwrap_or_default()),
                current_hash,
                trust_status: string("trustStatus").unwrap_or_else(|| "unknown".into()),
                // Absent stays ABSENT rather than collapsing to `false` here
                // (issue #730): the two callers of `deck_owned_entries` need
                // opposite defaults, so the decision belongs there and not in
                // the decoder. See `CodexHookEntry::is_managed`.
                is_managed: hook.get("isManaged").and_then(Value::as_bool),
                enabled: hook.get("enabled").and_then(Value::as_bool),
            });
        }
    }
    if !found_array {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "codex app-server: hooks/list reply carried no hooks array",
        ));
    }
    Ok(HooksListing {
        entries,
        diagnostics,
    })
}

/// How closely a listed entry's command must match for the entry to count as the
/// deck's — the knob issue #730 adds, because trust and untrust want different
/// answers and collapsing them to one is what made the suffix a security
/// predicate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeckCommandMatch<'a> {
    /// Byte-exactly the command the deck writes for a validated durable path —
    /// `agent_hook_config::build_command(binary_path, …)`, the same call
    /// [`install_to`] makes. **This is the one to use for a trust WRITE**, which
    /// is a grant and must fail closed: the entry has to be the deck invoking
    /// its own binary, not merely some command ending in the deck's verb.
    ///
    /// **No trimming, deliberately, and that is the asymmetry with
    /// [`Signature`](DeckCommandMatch::Signature)** — which reaches
    /// `agent_hook_config::command_executable` and so trims trailing whitespace
    /// before its suffix test. Measured on Codex 0.149.0: a command written
    /// with a deliberate trailing space comes back from `hooks/list`
    /// byte-identically, space included, AND carries a different `currentHash`
    /// from its untrimmed twin. So Codex mirrors the JSON string faithfully, an
    /// entry differing from ours only by whitespace is a genuinely different
    /// definition rather than a spelling of ours, and trimming here would widen
    /// a grant to cover it. Liberal for a mutation, exact for a grant.
    Exact(&'a str),
    /// A command that runs the deck at this path, however it is spelled
    /// ([`command_is_this_binary`]). For a revocation alone, like
    /// [`Signature`](DeckCommandMatch::Signature): the one that goes with
    /// [`uninstall_program_from`].
    Program(&'a str),
    /// Any command carrying the deck signature, whichever install wrote it and
    /// whatever executable it names ([`command_is_deck_owned`]).
    ///
    /// **Never for a grant. The only WRITE that may use it is the revocation**
    /// ([`untrust_deck_hooks_in`]), where dropping a trust record is fail-open
    /// in the safe direction — the worst case is removing a record the deck did
    /// not write, bounded by conditions 1 and 3 below — whereas narrowing it
    /// would leave a record behind for an entry a sibling deck install wrote and
    /// this uninstall is about to delete from `hooks.json`.
    ///
    /// A READ-ONLY use is also legitimate, and there is one:
    /// [`warn_if_our_own_entry_was_unrecognisable`] asks this question to tell an
    /// ordinary zero-trust write from a broken one, and does nothing with the
    /// answer but count it and log. So the test for a new call site is not "is
    /// it the revocation" but "does it write, and if so does it only ever remove
    /// privilege" (this doc said "For REVOCATION only", which the read-only use
    /// added in the same commit falsified).
    Signature,
}

/// **The security predicate — the only production path to a trust write**
/// (`upsert_trust_record`'s one non-test caller is [`trust_deck_hooks_in`], which
/// reaches this). Keep an entry only
/// when ALL of the following hold:
///
/// 1. its `source_path` is the PINNED home's own `hooks.json` — the file the deck
///    authored and pins on the Codex child, not a project-local, plugin, or
///    other-home definition;
/// 2. its command satisfies `how` — see [`DeckCommandMatch`], and note that for
///    a trust write that means the EXACT command built from the validated
///    durable path, not an arbitrary executable followed by the deck's verb;
/// 3. it is not `isManaged` — a managed hook is provisioned by root/MDM and is
///    never the deck's to trust. Where the listing OMITS the field, the answer
///    is resolved from `how` rather than from one shared default: `Exact`
///    (a grant) treats an absent field as managed and drops the entry, while
///    `Signature` (the revocation) treats it as unmanaged and keeps it. See the
///    comment on `managed_if_absent` in the body, and
///    [`CodexHookEntry::is_managed`] for what 0.149.0 was measured to emit.
///
/// So the deck records trust ONLY for COMMANDS it wrote itself, one exact hash
/// at a time. Paths are compared verbatim first and, only if that fails, by
/// canonicalized form (so a symlinked home still matches the SAME real file).
///
/// **Commands, not definitions — the gap is real and bounded.** `Exact`
/// compares the command string and nothing else. Measured on Codex 0.149.0,
/// `currentHash` covers the command, the rule's `matcher` and the handler's
/// `async` flag, so an entry the deck did NOT author, carrying the deck's exact
/// command under a different `matcher` or `async`, satisfies condition 2 and
/// gets a `trusted_hash`. What that grants is execution of the deck's own hook
/// binary, so it is not an escalation — the worst outcome is the deck's own
/// command running at a matcher the deck did not choose. Comparing the whole
/// definition would need the deck to re-derive it from a file held open across
/// the listing, which Codex's protocol does not offer.
///
/// **Why condition 2 had to be narrowed (issue #730, auditor finding LOW-1).**
/// It used to be the bare suffix test, and the suffix is a *convention*, not a
/// capability: a user-authored command that intentionally ends in
/// `hook --agent codex` is indistinguishable from a deck entry under it. That
/// left a window — a command placed in the deck's own `hooks.json` that merely
/// ends with the deck's verb could be handed a `trusted_hash`, which is Codex's
/// permission to RUN it. Tightening the suffix is not the fix, because there is
/// no suffix a user cannot also write; comparing against the exact command the
/// deck itself would emit for the path it validated is, because that names the
/// deck's own binary and nothing else.
pub fn deck_owned_entries<'a>(
    entries: &'a [CodexHookEntry],
    home: &Path,
    how: DeckCommandMatch<'_>,
) -> Vec<&'a CodexHookEntry> {
    let ours = home.join("hooks.json");
    let ours_real = ours.canonicalize().ok();
    entries
        .iter()
        .filter(|entry| {
            let same_file =
                is_this_homes_hooks_json(&entry.source_path, &ours, ours_real.as_deref());
            // `managed_if_absent` is condition 3's answer when the listing did
            // not carry `isManaged` at all, and it differs BY DIRECTION (issue
            // #730). A grant must assume the entry IS managed — fail closed,
            // never hand a `trusted_hash` to something that might be
            // root-provisioned. A revocation must assume it is NOT — fail open
            // in the revoking direction, as `untrust_deck_hooks_in`'s own doc
            // requires, because assuming "managed" there would leave trust
            // records behind after `hooks uninstall` deleted the definitions.
            // One shared default cannot be both, which is why the field is an
            // `Option` (see `CodexHookEntry::is_managed`).
            let (command_matches, managed_if_absent) = match how {
                DeckCommandMatch::Exact(expected) => (entry.command == expected, true),
                DeckCommandMatch::Program(binary) => {
                    (command_is_this_binary(&entry.command, binary), false)
                }
                DeckCommandMatch::Signature => (command_is_deck_owned(&entry.command), false),
            };
            same_file && command_matches && !entry.is_managed.unwrap_or(managed_if_absent)
        })
        .collect()
}

/// What a trust write did, for the benefit of a caller that has to tell a user
/// (issue #730, auditor S-C).
///
/// This used to be a bare `usize`, and a bare `usize` cannot say why a zero is a
/// zero. The two causes of zero are not alike: "Codex has nothing of the deck's
/// to trust" is the ordinary one and happens on every launch on a machine
/// without Codex hooks, while "Codex enumerated our own entries and none of them
/// carries the command we just wrote" is full trust silently becoming zero
/// trust. The `hooks install` CLI prints one line for this and only this, so
/// collapsing the two there printed the first cause's sentence on the second
/// cause's branch — the exact diagnostic dead end
/// [`warn_if_our_own_entry_was_unrecognisable`] exists to break.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustOutcome {
    /// `count` entries were trusted, `count >= 1`. `reports_prompts` says
    /// whether one of them is the deck's `UserPromptSubmit` hook with the user's
    /// toggle not off — see [`Self::reports_prompts`].
    ///
    /// `turned_off` names, by Codex event (`PreToolUse`, …), every trusted deck
    /// hook the user has switched off in Codex's `/hooks` list (issue #1027
    /// item 2). The trust write leaves that toggle alone, so the hook stays off;
    /// this is what lets `hooks install` say so instead of reporting a count
    /// that reads as "all working". Empty in the ordinary case.
    Trusted {
        count: usize,
        reports_prompts: bool,
        turned_off: Vec<String>,
    },
    /// Nothing in Codex's listing was ELIGIBLE for a trust write — which is
    /// wider than "Codex enumerated no entry of the deck's" and must not be
    /// reported as that (Greptile P2 on PR #1029). Three ways in: the deck's
    /// hooks are not installed; Codex listed nothing carrying the deck's
    /// signature; or it listed deck-signature entries that
    /// [`deck_owned_entries`] rejected on one of its OTHER conditions — an
    /// `isManaged` entry, or one whose `source_path` is not this home's own
    /// `hooks.json`. This variant cannot tell the three apart, so no caller of
    /// it may name a cause. Quiet by design: the first is the ordinary one and
    /// happens on every launch on a machine without Codex hooks.
    NothingListed,
    /// Codex enumerated `listed` deck-signature entries out of the deck's own
    /// `hooks.json` and none of them carried the command this install wrote, so
    /// nothing was trusted. [`warn_if_our_own_entry_was_unrecognisable`] has
    /// already logged the detail; this is the same fact in the return value, for
    /// a caller whose user is not reading a log file.
    Unrecognised { listed: usize },
}

impl TrustOutcome {
    /// How many entries were trusted — zero for both zero causes, so a caller
    /// that only wants the count does not have to match.
    pub fn trusted(&self) -> usize {
        match self {
            Self::Trusted { count, .. } => *count,
            Self::NothingListed | Self::Unrecognised { .. } => 0,
        }
    }

    /// Issue #559: will Codex report a submitted prompt through the deck's
    /// hooks after this write — did it trust the deck's `UserPromptSubmit`
    /// entry, and is that entry not switched off?
    ///
    /// Narrower than [`Self::trusted`] on purpose: a positive count can be made
    /// entirely of OTHER hooks, and the deck preserves a user's
    /// `enabled = false` on the prompt hook, so "some deck hook is trusted" is
    /// not "prompts will be reported". `crate::wrap` stamps every event it emits
    /// as unable to report when this is `false`.
    pub fn reports_prompts(&self) -> bool {
        matches!(
            self,
            Self::Trusted {
                reports_prompts: true,
                ..
            }
        )
    }
}

/// Record scoped, hash-pinned trust for the deck's OWN hooks in `home`, reporting
/// what happened as a [`TrustOutcome`] (PRD #20 §4.1.2).
///
/// `binary_path` is the durable path [`install_to`] just wrote definitions for.
/// The expected command is derived from it HERE, by [`expected_hook_command`] —
/// the same call `install_to` makes — and only entries carrying that exact
/// string are trusted ([`DeckCommandMatch::Exact`], issue #730).
///
/// Taking the path rather than a pre-built command is what makes that invariant
/// structural instead of call-site discipline: a caller physically cannot hand
/// this an "expected" string that is not a command the deck generates. It still
/// serves both reasons the parameter exists at all — install and trust cannot
/// disagree about which binary this run is about, because the caller passes the
/// very path it installed with, and a test can still drive the predicate with a
/// path it controls instead of inheriting whatever the host has at
/// `~/.local/bin/dot-agent-deck`. A caller that could not resolve a durable path
/// has no binary path and must not call this at all: no trust is the fail-closed
/// answer, and the definitions it would have trusted were never written either.
///
/// Asks Codex for the listing ([`list_hooks_in`]), narrows it with
/// [`deck_owned_entries`], and writes `[hooks.state."<key>"] { trusted_hash =
/// "<current_hash>" }` for exactly those keys into `<home>/config.toml` — the
/// hash and nothing else, so a user's `enabled = false` toggle on the deck's own
/// hook survives every subsequent spawn ([`upsert_trust_record`] has the
/// measurements). The edit is format-preserving and the publish is atomic
/// under [`INSTALL_LOCK`], so a concurrent deck writer can't interleave and the
/// user's comments/settings survive byte-intact.
///
/// In the same edit it removes the deck's own trust records left at positions
/// its hook no longer occupies ([`sweep_stale_deck_trust_records`], issue
/// #1027), and only from a listing Codex reported without warnings or errors.
///
/// This REPLACES the old invocation-global `--dangerously-bypass-hook-trust`:
/// it is launch-method agnostic (trust lives in the home, not argv), never trusts
/// a hook the deck didn't author, and fails closed (any error ⇒ the hooks stay
/// untrusted and events degrade to the coarse stdout classifier).
pub fn trust_deck_hooks_in(
    home: &Path,
    cwd: &Path,
    binary_path: &str,
) -> std::io::Result<TrustOutcome> {
    trust_deck_hooks_for(home, cwd, &[binary_path.to_string()])
}

/// [`trust_deck_hooks_in`] for every binary an automatic install left the
/// deck's definitions naming ([`auto_install`]): each listed entry is matched
/// [`DeckCommandMatch::Exact`] against one of their expected commands, so the
/// grant is exactly as narrow as for one binary — never a signature match, never
/// a foreign handler — and no event an earlier install kept is left untrusted
/// because a different event kept a different install (Qodo 4200693859).
/// `binary_paths` must be non-empty; the first is the one a zero-trust warning
/// is reported against.
pub fn trust_deck_hooks_for(
    home: &Path,
    cwd: &Path,
    binary_paths: &[String],
) -> std::io::Result<TrustOutcome> {
    trust_deck_hooks_for_within(home, cwd, binary_paths, HOOKS_LIST_TIMEOUT)
}

/// [`trust_deck_hooks_for`] with the caller choosing how long to wait for Codex's
/// `hooks/list` reply; the wrapper passes [`SPAWN_HOOKS_LIST_TIMEOUT`].
pub(crate) fn trust_deck_hooks_for_within(
    home: &Path,
    cwd: &Path,
    binary_paths: &[String],
    hooks_list_timeout: Duration,
) -> std::io::Result<TrustOutcome> {
    trust_deck_hooks(home, cwd, binary_paths, hooks_list_timeout, false)
}

/// [`trust_deck_hooks_for_within`], and with `recheck_hooks_json` publishing
/// only the records whose position `hooks.json` still holds this install's
/// command at when the write takes the lock ([`records_still_installed`]).
/// The startup install asks for that, since its trust write runs on a thread
/// of its own and its listing can be seconds old by then (issue #1665): an
/// uninstall or another install may have changed `hooks.json` meanwhile.
fn trust_deck_hooks(
    home: &Path,
    cwd: &Path,
    binary_paths: &[String],
    hooks_list_timeout: Duration,
    recheck_hooks_json: bool,
) -> std::io::Result<TrustOutcome> {
    let mut expected_commands: Vec<String> = Vec::new();
    for binary_path in binary_paths {
        let command = expected_hook_command(binary_path);
        if !expected_commands.contains(&command) {
            expected_commands.push(command);
        }
    }
    let Some(expected) = expected_commands.first().cloned() else {
        return Ok(TrustOutcome::NothingListed);
    };
    let listing = list_hooks_in_within(home, cwd, hooks_list_timeout)?;
    let entries = &listing.entries;
    let eligible = trust_eligible(entries, home, &expected_commands);
    // Issue #559: taken from the same eligible set the records are, so it can
    // only name an entry this call is about to trust.
    let reports_prompts = eligible.iter().any(|entry| entry.is_enabled_prompt_hook());
    // Issue #1027 item 2: the user's `/hooks` toggle is respected (the write
    // below touches `trusted_hash` only), so a deck hook they switched off stays
    // off. Respected is not the same as invisible: say so, by event, here — this
    // is the one place every install path (startup, wrapper, CLI) passes — and
    // hand the names out so the CLI can print them.
    let mut turned_off: Vec<String> = eligible
        .iter()
        .filter(|entry| entry.enabled == Some(false))
        .filter_map(|entry| entry.event_snake().map(event_display_name))
        .collect();
    turned_off.sort();
    turned_off.dedup();
    if !turned_off.is_empty() {
        tracing::warn!(
            events = turned_off.join(", "),
            "codex: the deck's own hooks for these events are turned off in Codex's /hooks list; \
             the deck keeps them trusted but leaves them off, so Codex reports nothing through \
             them until they are turned back on there"
        );
    }
    // Issue #1027 item 1: the hashes the deck's own CURRENT hook definitions
    // carry, which is condition (b) of the stale-record sweep below.
    let deck_hashes: Vec<String> = eligible
        .iter()
        .map(|entry| entry.current_hash.clone())
        .collect();
    let records: Vec<(String, String)> = eligible
        .into_iter()
        .map(|entry| (entry.key.clone(), entry.current_hash.clone()))
        .collect();
    if records.is_empty() {
        // The warn is the diagnosis; its count is what tells the two causes of
        // zero apart, so the caller gets it too rather than having to read a log
        // that may not even have a subscriber (issue #730, auditor S-C).
        let listed = warn_if_our_own_entry_was_unrecognisable(entries, home, &expected);
        return Ok(if listed == 0 {
            TrustOutcome::NothingListed
        } else {
            TrustOutcome::Unrecognised { listed }
        });
    }
    let _guard = INSTALL_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let records = if recheck_hooks_json {
        records_still_installed(records, home, &expected_commands)
    } else {
        records
    };
    if records.is_empty() {
        tracing::debug!(
            "codex: the deck's listed hooks are no longer in hooks.json, so no trust was recorded"
        );
        return Ok(TrustOutcome::NothingListed);
    }
    let mut swept = 0;
    edit_trust_state(home, |state| {
        for (key, hash) in &records {
            upsert_trust_record(state, key, hash);
        }
        // Only from a listing Codex reported as complete. A warning or an error
        // means it could not load part of a hooks file and may have dropped
        // positions that are really there, so their absence proves nothing.
        // The other half of "the listing is evidence" is already established by
        // reaching this line at all: `records` is non-empty, so Codex enumerated
        // at least one of the deck's own hooks out of this home's `hooks.json`
        // — which an empty listing (`features.hooks = false`, a whole file
        // dropped as invalid JSON) never does.
        if listing.diagnostics == 0 {
            swept = sweep_stale_deck_trust_records(state, entries, &deck_hashes, home);
        }
    })?;
    if swept > 0 {
        tracing::info!(
            swept,
            "codex: removed the deck's own trust records left at hook positions that no longer \
             exist"
        );
    } else if listing.diagnostics > 0 {
        tracing::debug!(
            diagnostics = listing.diagnostics,
            "codex: hooks/list reported warnings or errors, so no stale trust record was removed"
        );
    }
    Ok(TrustOutcome::Trusted {
        count: records.len(),
        reports_prompts,
        turned_off,
    })
}

/// The `records` (trust key, hash) whose position `home`'s `hooks.json`, read
/// now, still holds one of `expected_commands` at: none when the file is
/// gone, and all of them when it cannot be read, which is no evidence either
/// way. A position whose rule or handler carries no command it can compare is
/// kept, as [`position_is_in_hooks_json`] keeps it.
fn records_still_installed(
    records: Vec<(String, String)>,
    home: &Path,
    expected_commands: &[String],
) -> Vec<(String, String)> {
    let root = match crate::agent_hook_config::read_json_config(&home.join("hooks.json")) {
        Some(Some(root)) => root,
        Some(None) => return Vec::new(),
        None => return records,
    };
    records
        .into_iter()
        .filter(|(key, _)| {
            split_trust_key(key).is_some_and(|(_, position)| {
                position_is_in_hooks_json(&root, position)
                    && command_at_position(&root, position)
                        .is_none_or(|command| expected_commands.iter().any(|e| e == command))
            })
        })
        .collect()
}

/// The command of the handler at `position` (`<event_snake>:<group_idx>:
/// <handler_idx>`) in `hooks.json`, matching event names as
/// [`position_is_in_hooks_json`] does; `None` when there is no such handler or
/// it names no command.
fn command_at_position<'a>(root: &'a Value, position: &str) -> Option<&'a str> {
    let normalize = |name: &str| name.replace('_', "").to_ascii_lowercase();
    let mut parts = position.splitn(3, ':');
    let (event, group, handler) = (parts.next()?, parts.next()?, parts.next()?);
    let (group, handler) = (group.parse::<usize>().ok()?, handler.parse::<usize>().ok()?);
    root.get("hooks")?
        .as_object()?
        .iter()
        .filter(|(name, _)| normalize(name) == normalize(event))
        .find_map(|(_, rules)| {
            rules
                .as_array()?
                .get(group)?
                .get("hooks")?
                .as_array()?
                .get(handler)?
                .get("command")?
                .as_str()
        })
}

/// The listed entries a trust write grants: those [`deck_owned_entries`] keeps
/// under [`DeckCommandMatch::Exact`] for one of `expected_commands`, so a grant
/// for several installs is the union of single-install grants and nothing wider.
fn trust_eligible<'a>(
    entries: &'a [CodexHookEntry],
    home: &Path,
    expected_commands: &[String],
) -> Vec<&'a CodexHookEntry> {
    expected_commands
        .iter()
        .flat_map(|command| deck_owned_entries(entries, home, DeckCommandMatch::Exact(command)))
        .collect()
}

/// The name a user sees for a Codex event, from the `<event_snake>` segment of
/// a trust key: `pre_tool_use` → `PreToolUse`, the spelling `hooks.json` and
/// Codex's `/hooks` list use. An event the deck does not install (it can still
/// be named by a key) is converted the same way rather than dropped.
fn event_display_name(event_snake: &str) -> String {
    event_snake
        .split('_')
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .map(|first| first.to_ascii_uppercase().to_string() + chars.as_str())
                .unwrap_or_default()
        })
        .collect()
}

/// Split a Codex trust key `<sourcePath>:<event_snake>:<group_idx>:<handler_idx>`
/// into its source path and its `<event_snake>:<group_idx>:<handler_idx>`
/// position, or `None` for anything not shaped like one.
///
/// **Right-anchored**, because a `:` inside the source path is neither rejected
/// nor escaped by Codex, so the first `:` is not a separator. Both indices must
/// be decimal integers and the event and path non-empty, so an arbitrary key a
/// user put in `[hooks.state]` is not mistaken for a Codex position.
fn split_trust_key(key: &str) -> Option<(&str, &str)> {
    let mut parts = key.rsplitn(4, ':');
    let handler = parts.next()?;
    let group = parts.next()?;
    let event = parts.next()?;
    let source = parts.next()?;
    let is_index = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !is_index(handler) || !is_index(group) || event.is_empty() || source.is_empty() {
        return None;
    }
    Some((source, &key[source.len() + 1..]))
}

/// Does `hooks.json` (already parsed) hold anything at `position`
/// (`<event_snake>:<group_idx>:<handler_idx>`)? Errs toward yes: event names
/// are compared ignoring case and underscores (`pre_tool_use` ~ `PreToolUse`),
/// and a rule at `group_idx` that has no `hooks` array counts as occupying
/// every handler index, since Codex's view of such a rule is not ours to guess.
fn position_is_in_hooks_json(root: &Value, position: &str) -> bool {
    let normalize = |name: &str| name.replace('_', "").to_ascii_lowercase();
    let mut parts = position.splitn(3, ':');
    let (Some(event), Some(group), Some(handler)) = (parts.next(), parts.next(), parts.next())
    else {
        return true;
    };
    let (Ok(group), Ok(handler)) = (group.parse::<usize>(), handler.parse::<usize>()) else {
        return true;
    };
    let Some(events) = root.get("hooks").and_then(Value::as_object) else {
        return false;
    };
    events
        .iter()
        .filter(|(name, _)| normalize(name) == normalize(event))
        .filter_map(|(_, rules)| rules.as_array()?.get(group))
        .any(|rule| match rule.get("hooks").and_then(Value::as_array) {
            Some(handlers) => handler < handlers.len(),
            None => true,
        })
}

/// Is `path` this home's own `hooks.json` — verbatim, or through a symlinked
/// spelling of the same real file? Condition 1 of [`deck_owned_entries`] and
/// condition (c) of [`sweep_stale_deck_trust_records`] ask the same question.
fn is_this_homes_hooks_json(path: &Path, ours: &Path, ours_real: Option<&Path>) -> bool {
    path == ours || ours_real.is_some_and(|real| path.canonicalize().ok().as_deref() == Some(real))
}

/// Remove the deck's own trust records left at hook positions that no longer
/// exist, returning how many went (issue #1027 item 1).
///
/// Codex keys a grant by POSITION (`<sourcePath>:<event>:<group>:<handler>`), so
/// whenever the deck's hook moves, the record at its old key is left behind, and
/// nothing removed one except `hooks uninstall`. A record is removed only when
/// **all three** of these hold, and never on any one of them alone:
///
/// - **(a) its position is not in the listing.** Neither its key verbatim nor
///   its `<event>:<group>:<handler>` under any listed entry from this home's
///   `hooks.json` — the second spelling so a record written under a symlinked
///   path to the same file is not mistaken for a vanished position. A position
///   Codex still lists keeps its record whatever hash it carries: that is the
///   shape issue #1034 measured, a user's handler moved onto a key still holding
///   the deck's hash.
/// - **(b) its `trusted_hash` is the hash of one of the deck's own current hook
///   definitions** (`deck_hashes`, from the entries this run trusted). Codex's
///   hash covers the command, matcher and `async`, not the position or the
///   path, so a user's record — same file, different command — never matches,
///   and neither does a record left by an older deck build (a different command,
///   so a different hash). Those older records are left in place on purpose.
/// - **(c) its source path is this home's own `hooks.json`.** That file is shared
///   with the user's own hooks, which is why (a) and (b) must hold as well; a
///   record for any other file is not the deck's to touch.
///
/// The caller supplies the remaining preconditions: it runs this only after
/// Codex listed at least one of the deck's own hooks (so the listing really is
/// reading this file) and reported no warnings or errors (so an absent position
/// is absent, not unloadable).
///
/// Why an orphan is worth removing although it is inert: an orphan's hash is
/// the deck's own, so it can only ever authorise the deck's own command — but it
/// is still an entry in a grant table that grew without bound.
///
/// **And the position is not in `hooks.json` as it is NOW** (Greptile on PR
/// #1519). The listing is taken before the edit, and [`INSTALL_LOCK`]
/// serialises only this process, so a second deck process could rewrite
/// `hooks.json` and trust a new position in between; judged by the listing
/// alone, that fresh record would look stale. It cannot be swept, because of
/// ordering: that process writes `hooks.json` ([`install_to`]) before it lists
/// and trusts, its trust record is in the `config.toml` this edit has already
/// read, and `hooks.json` is read here after that — so its new position is in
/// the file this sees. A record whose position exists in the file is kept
/// whatever the listing said, and a `hooks.json` that cannot be read or parsed
/// keeps every record. What remains is the ordinary lost update any two
/// concurrent `config.toml` writers have, which this does not add to.
fn sweep_stale_deck_trust_records(
    state: &mut toml_edit::Table,
    listed: &[CodexHookEntry],
    deck_hashes: &[String],
    home: &Path,
) -> usize {
    use toml_edit::{Item, Value as TomlValue};

    let ours = home.join("hooks.json");
    let ours_real = ours.canonicalize().ok();
    let Some(in_file) = std::fs::read(&ours)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return 0;
    };
    let listed_positions: Vec<&str> = listed
        .iter()
        .filter(|entry| is_this_homes_hooks_json(&entry.source_path, &ours, ours_real.as_deref()))
        .filter_map(|entry| split_trust_key(&entry.key).map(|(_, position)| position))
        .collect();
    let stale: Vec<String> = state
        .iter()
        .filter_map(|(key, record)| {
            let hash = match record {
                Item::Table(table) => table.get("trusted_hash").and_then(Item::as_str),
                Item::Value(TomlValue::InlineTable(table)) => {
                    table.get("trusted_hash").and_then(TomlValue::as_str)
                }
                _ => None,
            }?;
            let (source, position) = split_trust_key(key)?;
            let unlisted = !listed.iter().any(|entry| entry.key == key)
                && !listed_positions.contains(&position);
            let deck_hash = deck_hashes.iter().any(|deck| deck == hash);
            let our_file = is_this_homes_hooks_json(Path::new(source), &ours, ours_real.as_deref());
            let gone_from_file = !position_is_in_hooks_json(&in_file, position);
            (unlisted && deck_hash && our_file && gone_from_file).then(|| key.to_string())
        })
        .collect();
    for key in &stale {
        state.remove(key);
    }
    stale.len()
}

/// Say something when a trust write recorded NOTHING even though the listing
/// carried an entry that looks like ours, and report how many such entries there
/// were (issue #730). Zero means the listing carried none, i.e. the ordinary
/// cause.
///
/// A zero trust write has two very different causes and they must not read
/// alike. The ordinary one — Codex is not installed, or has nothing of ours to
/// enumerate — is quiet by design and happens on every launch on a machine
/// without Codex hooks. The other is "we installed and then could not recognise
/// our own entry", which is what a Codex that stopped echoing `command`
/// byte-for-byte would produce: [`DeckCommandMatch::Exact`] then matches
/// nothing, full trust silently becomes zero trust, and Codex events degrade to
/// the coarse stdout classifier with no error anywhere.
///
/// **What separates them here** is that [`DeckCommandMatch::Signature`] over
/// the same listing still finds an entry (it is in our own `hooks.json` and it
/// ends in our verb) while `Exact` did not, so the command string we wrote is
/// not the command string Codex reports for an entry in our own file. That is
/// the observation the log line makes, and it is the observation the return
/// value carries — **not** a claim about which of the two causes produced it.
/// A third shape reaches the same branch: a *sibling* deck install's command
/// sitting in our own `hooks.json` while our own entry is absent from the
/// listing also makes `Signature` match and `Exact` miss. Worth saying because
/// this used to claim the two were "distinguishable exactly here"; what is
/// distinguishable is "nothing of ours was listed" from "something with our
/// signature was, and it is not what we wrote".
///
/// Warn rather than error: the fail-closed outcome is correct and the spawn must
/// still proceed. This only refuses to be silent about it.
fn warn_if_our_own_entry_was_unrecognisable(
    entries: &[CodexHookEntry],
    home: &Path,
    expected: &str,
) -> usize {
    let ours = deck_owned_entries(entries, home, DeckCommandMatch::Signature);
    let Some(sample) = ours.first() else {
        return 0;
    };
    // **The reported command is DESCRIBED, not quoted** (issue #730, auditor
    // N-E). `Signature` only requires a command to END in the deck's verb, so
    // everything before the suffix is arbitrary text out of the user's own
    // `hooks.json` — a hook line carrying a secret in that position would be
    // copied into `deck.log`, which CLAUDE.md rule 12 treats as shareable. A
    // length and the length of the prefix it agrees with `expected` on answer
    // the only question a reader has (how far do the two diverge, and is this a
    // whitespace-or-quoting difference or a different program?) without copying
    // a byte of it; the entry itself is in the file, one `cat` away.
    //
    // **Both values stay STRUCTURED FIELDS, and that is the escaping guarantee**
    // (auditor N-D). `tracing-subscriber`'s field visitor routes a non-`message`
    // field through `str`'s `Debug`, which escapes newlines, CR, quotes and
    // `ESC` — so no value here can split a log line or inject a terminal escape.
    // Interpolating one into the message string instead routes it through a
    // writer-dependent path with no such promise. Nothing read out of a
    // third-party file is left in these fields today — `expected` is a command
    // the deck generated for a path its own resolver validated, and the other
    // two are integers — but if a borrowed string ever comes back, it belongs in
    // a field for this reason.
    tracing::warn!(
        listed = ours.len(),
        expected,
        reported_len = sample.command.len(),
        reported_agreeing_prefix = agreeing_prefix_bytes(&sample.command, expected),
        "codex: our own hooks.json carries deck-signature entries but none matches the command \
         this install wrote, so nothing was trusted; Codex events degrade to stdout \
         classification. The reported command is described by length rather than quoted — read \
         the entry itself from hooks.json in this Codex home"
    );
    ours.len()
}

/// How many leading BYTES `a` and `b` agree on — a content-free way to say how
/// far a reported hook command and the expected one diverge (issue #730).
///
/// Bytes, not characters: this is a diagnostic magnitude, not an index. Its one
/// caller logs it and nothing else, so it never cuts either input — which is
/// what keeps a byte count that could land mid-character harmless.
fn agreeing_prefix_bytes(a: &str, b: &str) -> usize {
    a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count()
}

/// Drop the trust records for the deck's own hooks in `home` — the uninstall
/// counterpart of [`trust_deck_hooks_in`], returning how many were removed.
///
/// Deck ownership is resolved through the same function as the write
/// ([`deck_owned_entries`]) but at the WIDE [`DeckCommandMatch::Signature`]
/// setting, so a record written by a *sibling* deck install is dropped too.
/// Call it BEFORE removing the definitions, while Codex can still enumerate
/// them.
///
/// **What the wide setting reaches, stated rather than glossed.** A hook the
/// deck did not author, whose command merely ends in the deck's verb and which
/// lives in the deck's own `hooks.json`, is selected here and its trust record
/// dropped — `codex_trust_004` asserts exactly that (`revocable == ["deck",
/// "crafted"]`), and [`DeckCommandMatch::Signature`]'s own doc says the same.
/// That is the right direction for a revocation (it can only remove privilege)
/// and it matches [`uninstall_from`], which removes that same command from
/// `hooks.json` at the same wide setting, so the two do not disagree about what
/// an uninstall covers.
///
/// **The asymmetry with [`trust_deck_hooks_in`] is deliberate (issue #730).** A
/// trust write is a grant and must fail closed, so it takes the exact command.
/// An untrust is a revocation and must fail *open in the revoking direction*, so
/// it takes the signature: [`uninstall_from`] deletes every deck-owned command
/// from `hooks.json` whichever install wrote it, and a narrower predicate here
/// would leave the trust record for a sibling install's entry behind after its
/// definition was gone. Such an orphan is inert — Codex pins trust to the
/// definition's hash, so a different definition arriving at the same key reads
/// as `modified` and is refused — but it is still state this uninstall promised
/// to clear, and the wider predicate is bounded by the same two conditions the
/// narrow one is: the entry must live in the deck's own `hooks.json` and must
/// not be managed.
pub fn untrust_deck_hooks_in(home: &Path) -> std::io::Result<usize> {
    untrust_matching_hooks_in(home, DeckCommandMatch::Signature)
}

/// [`untrust_deck_hooks_in`] for the entries `how` picks.
fn untrust_matching_hooks_in(home: &Path, how: DeckCommandMatch<'_>) -> std::io::Result<usize> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| home.to_path_buf());
    untrust_listed(home, &list_hooks_in(home, &cwd)?.entries, how)
}

/// [`untrust_matching_hooks_in`] for the hooks Codex listed.
fn untrust_listed(
    home: &Path,
    entries: &[CodexHookEntry],
    how: DeckCommandMatch<'_>,
) -> std::io::Result<usize> {
    let keys: Vec<String> = deck_owned_entries(entries, home, how)
        .into_iter()
        .map(|entry| entry.key.clone())
        .collect();
    if keys.is_empty() {
        return Ok(0);
    }
    crate::agent_hook_config::refuse_symlinked_destination(&home.join(CONFIG_TOML))?;
    let _guard = INSTALL_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut removed = 0;
    edit_trust_state(home, |state| {
        for key in &keys {
            if state.remove(key.as_str()).is_some() {
                removed += 1;
            }
        }
    })?;
    Ok(removed)
}

/// Read `<home>/config.toml`, hand `edit` the `[hooks.state]` table to mutate, and
/// publish the result atomically — WITHOUT reformatting anything else.
///
/// `toml_edit` (not a `toml`/serde round trip) is what makes this safe on the
/// user's real `~/.codex/config.toml`: comments, key order, spacing, and every
/// unrelated table come back byte-identical, and a new table is appended at the
/// end. A missing file starts from an empty document; an unparseable one is an
/// error and is left untouched (we never discard a config we don't understand).
fn edit_trust_state(home: &Path, edit: impl FnOnce(&mut toml_edit::Table)) -> std::io::Result<()> {
    use toml_edit::{DocumentMut, Item, Table};

    let path = home.join(CONFIG_TOML);
    crate::config_write_guard::ensure_config_write_allowed(&path)?;
    std::fs::create_dir_all(home)?;
    // Held across the read, the edit and the publish, against every other
    // process recording trust here — several Codex panes starting at once each
    // run this (`codex/trust/008`). The callers' `INSTALL_LOCK` covers threads
    // of this process only.
    let _config_lock = crate::agent_hook_config::lock_config(&path)?;
    let existing = match std::fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut doc = existing.parse::<DocumentMut>().map_err(|e| {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("Codex {CONFIG_TOML} is not valid TOML (left unchanged): {e}"),
        )
    })?;

    // `[hooks]` / `[hooks.state]` are created IMPLICIT when absent, so the file
    // gains only the `[hooks.state."<key>"]` header(s) it needs — no bare
    // `[hooks]` / `[hooks.state]` headers appear in the user's config.
    let hooks = doc
        .as_table_mut()
        .entry("hooks")
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_mut()
        .ok_or_else(|| {
            io::Error::new(
                ErrorKind::InvalidData,
                format!("Codex {CONFIG_TOML}: `hooks` is not a table (left unchanged)"),
            )
        })?;
    let state = hooks
        .entry("state")
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_mut()
        .ok_or_else(|| {
            io::Error::new(
                ErrorKind::InvalidData,
                format!("Codex {CONFIG_TOML}: `hooks.state` is not a table (left unchanged)"),
            )
        })?;

    edit(state);

    // An edit that changed nothing is not a write (PRD #1487).
    let updated = doc.to_string();
    if updated == existing {
        return Ok(());
    }
    crate::agent_hook_config::write_atomic(home, &path, updated.as_bytes())?;
    crate::agent_hook_config::note_config_change();
    Ok(())
}

/// Insert or refresh one `[hooks.state."<key>"] { trusted_hash }` record.
///
/// An existing record for `key` is updated IN PLACE — as a table or as an inline
/// table, whichever the user (or a previous run) already wrote — so repeated
/// trust writes are idempotent and never duplicate the table.
///
/// **`trusted_hash` and NOTHING else, which is a deliberate narrowing** (issue
/// #730). This used to also write `enabled = true`, on every arm — including
/// into a record it was merely *updating*. Measured against codex-cli 0.149.0,
/// `enabled` is a **user knob** and is fully orthogonal to trust:
///
/// - It is a first-class affordance in Codex's own `/hooks` browser ("Turn hooks
///   on or off. Your changes are saved automatically."), where `toggle` is a
///   **separate action from `trust`**.
/// - All four combinations of `enabled` × `trusted_hash` exist and behave
///   independently. An entry with `enabled: false` and a correct hash still
///   reports `trustStatus: trusted` and is **still enumerated** by `hooks/list`;
///   distrust is expressed by an absent or stale `trusted_hash`, surfacing as
///   `trustStatus: untrusted` / `modified`. So `enabled = false` is never a
///   distrust marker, and respecting it cannot strand the deck after a
///   legitimate reinstall.
/// - An **absent** `enabled` key defaults to `true` — measured: a record
///   carrying only `trusted_hash` reported back `enabled: true, trustStatus:
///   trusted`, which is exactly the record shape this function now produces.
/// - Codex's own trust write targets `trusted_hash` alone: the 0.149.0 binary's
///   string table holds exactly one `hooks.state."` format fragment and the
///   piece after it is `".trusted_hash`, with no `".enabled` fragment anywhere
///   in the binary.
///
/// Writing it unconditionally therefore silently reverted an explicit user
/// choice on **every** wrapped Codex spawn. Dropping it from the create arm too,
/// rather than only from the two update arms, is the same outcome with one fewer
/// code path: a created record without the key already reads as `enabled: true`,
/// so the write bought nothing, and this way the deck's record is identical in
/// shape to Codex's own.
fn upsert_trust_record(state: &mut toml_edit::Table, key: &str, hash: &str) {
    use toml_edit::{Item, Table, Value as TomlValue, value};

    match state.get_mut(key) {
        Some(Item::Table(existing)) => {
            existing.insert("trusted_hash", value(hash));
        }
        Some(Item::Value(TomlValue::InlineTable(existing))) => {
            existing.insert("trusted_hash", TomlValue::from(hash));
        }
        _ => {
            let mut record = Table::new();
            record.insert("trusted_hash", value(hash));
            state.insert(key, Item::Table(record));
        }
    }
}

// ---------------------------------------------------------------------------
// PRD #20 §4.2.1 — command-agnostic install + trust at daemon/TUI startup
// ---------------------------------------------------------------------------
//
// The deck must not care HOW codex is launched. Keying the install off the spawn
// command's basename misses every launcher form (`devbox run codex-big`,
// `run_codex.sh`, an alias), which is exactly why the dogfood `tester` role got
// ZERO integration. Following PRD #201's Pi precedent, the install+trust runs
// ONCE at startup, guarded on codex being present, so hook events reach the pane
// through the inherited `DOT_AGENT_DECK_PANE_ID` regardless of launch method.

/// Whether `codex` is discoverable as a program on the process `PATH` — the
/// self-guard for [`auto_install_and_trust_at_startup`], mirroring
/// `orchestrator_ext::pi_present_for_env`. A non-executable file named `codex`
/// does not count (it could never run), so a machine without Codex is a cheap
/// no-op. On Windows `codex.exe` or `codex.cmd` (any `PATHEXT` extension) is
/// Codex; see [`crate::platform::exe_lookup`].
pub(crate) fn codex_present_on_path() -> bool {
    crate::platform::exe_lookup::executable_on_path(std::env::var_os("PATH").as_deref(), "codex")
}

/// Startup entry (PRD #20 §4.2.1): install the deck's Codex hooks into the active
/// `CODEX_HOME` and record scoped trust for them, ONCE, command-agnostically.
///
/// Wired as `CODEX.startup_auto_install` (so the TUI runs it at launch, like
/// Claude's hooks and OpenCode's plugin) and from the `daemon serve` entry (so a
/// headless or lazy-spawned daemon does it too — mirroring how Pi's extension
/// materializes there). Because it never looks at a spawn command, Codex hooks
/// fire however Codex is launched — bare `codex`, an absolute path, or a launcher
/// like `devbox run codex-big` — with events reaching the pane through the
/// inherited `DOT_AGENT_DECK_PANE_ID`.
///
/// Guarded, idempotent, and best-effort: SKIPs unless `codex` is on `PATH` and a
/// real home resolves (never a `/tmp` write), and any failure is logged, never
/// fatal.
///
/// Only the `hooks.json` install runs on the caller's thread; the trust write
/// runs on a thread of its own and this returns without waiting for it (issue
/// #1665). The trust write asks `codex app-server` for `hooks/list`, and a Codex
/// that never answers held `daemon serve` for the whole [`HOOKS_LIST_TIMEOUT`]
/// before it bound its sockets, and the TUI as long before it drew. Nothing here
/// needs the trust result: the pins come from the install. A Codex the spawn seam
/// recognises records its own trust before it launches ([`crate::wrap`], with
/// the longer [`SPAWN_HOOKS_LIST_TIMEOUT`]), so what this trust write is for is a
/// Codex started where the wrapper does not run, which no longer waits on it.
///
/// Returns what the hooks are pinned to afterwards (issue #1637). After a
/// takeover that is the new copy, and the trust recorded here is for its
/// command, so Codex may ask the user once to review the changed hooks.
pub fn auto_install_and_trust_at_startup() -> Vec<crate::hook_binary::HookPin> {
    match install_at_startup() {
        Some(Ok(install)) => {
            let pins = install.pins.clone();
            install.trust_in_background();
            pins
        }
        Some(Err(e)) => {
            tracing::warn!("auto-install: {e}");
            Vec::new()
        }
        None => Vec::new(),
    }
}

/// [`auto_install_and_trust_at_startup`] for `hooks refresh` (PRD #1666 part
/// 3, R-3): whether Codex is installed here, and what the install could not
/// write, which the startup install only logs. Since part 3's H4 that
/// includes a trust write that failed or recorded none of the deck's hooks
/// ([`trust_failure`]): hooks Codex will not run are not ready. So, unlike the
/// startup install, it waits for the trust write.
pub fn refresh_install() -> crate::hooks_refresh::InstallAttempt {
    let attempt = install_at_startup();
    if let Some(Err(e)) = &attempt {
        tracing::warn!("auto-install: {e}");
    }
    crate::hooks_refresh::InstallAttempt::of(attempt.map(|installed| {
        installed.and_then(|install| match trust_failure(&install.trust()) {
            Some(why) => Err(why),
            None => Ok(install.pins),
        })
    }))
}

/// [`refresh_install`] for the TUI's startup note (PRD #91): what the
/// `hooks.json` install wrote or could not write, with the trust write left
/// on its own thread as [`auto_install_and_trust_at_startup`] leaves it, so
/// the TUI does not wait for it before it draws (issue #1665). A trust write
/// that fails is in the log, and `hooks refresh` reports it.
pub fn startup_install() -> crate::hooks_refresh::InstallAttempt {
    let attempt = install_at_startup();
    if let Some(Err(e)) = &attempt {
        tracing::warn!("auto-install: {e}");
    }
    crate::hooks_refresh::InstallAttempt::of(attempt.map(|installed| {
        installed.map(|install| {
            let pins = install.pins.clone();
            install.trust_in_background();
            pins
        })
    }))
}

/// What [`install_at_startup`] installed: the pins, and what its trust write
/// needs, captured on the caller's thread.
#[derive(Clone)]
struct StartupInstall {
    home: PathBuf,
    cwd: PathBuf,
    binary_paths: Vec<String>,
    pins: Vec<crate::hook_binary::HookPin>,
}

impl StartupInstall {
    /// Record scoped trust for what was installed, and log what that came to.
    fn trust(&self) -> std::io::Result<TrustOutcome> {
        let trusted = trust_deck_hooks(
            &self.home,
            &self.cwd,
            &self.binary_paths,
            HOOKS_LIST_TIMEOUT,
            true,
        );
        report_startup_trust(&trusted, &self.cwd);
        trusted
    }

    /// [`Self::trust`] on a thread of its own (issue #1665). Where no thread
    /// can be started, it runs here instead, as it did before. Either way it
    /// holds [`STARTUP_TRUST`] while it runs, which an installed Codex
    /// generation's spawn waits on before it reads its key-binding baseline
    /// ([`await_startup_trust`]).
    fn trust_in_background(self) {
        let fallback = self.clone();
        let running = STARTUP_TRUST.begin();
        let spawned = std::thread::Builder::new()
            .name("codex-startup-trust".to_string())
            .spawn(move || {
                let _running = running;
                let _ = self.trust();
            });
        if let Err(e) = spawned {
            tracing::warn!(
                "codex startup install: no thread for the trust write ({e}); running it now"
            );
            let _running = STARTUP_TRUST.begin();
            let _ = fallback.trust();
        }
    }
}

/// PRD #1666 part 3 (Q35-22, loc10's window): the startup trust writes this
/// process has in flight. The daemon's startup install writes trust into its
/// `$CODEX_HOME/config.toml` from a thread of its own while panes may
/// already be spawning, and for a Codex pane that file is a key-binding
/// source (its home's `config.toml`, or a project layer when the pane starts
/// in `$HOME`): a write after the spawn read its baseline would refuse every
/// check of that generation `Keymap(Changed)`. So an installed generation
/// that reads Codex's sources waits for these writes first, bounded
/// ([`await_startup_trust`]).
pub(crate) static STARTUP_TRUST: StartupTrust = StartupTrust::new();

/// How long a spawn waits for [`STARTUP_TRUST`]: the trust write's own bound
/// ([`HOOKS_LIST_TIMEOUT`]) and a second for its file write. Past it the
/// spawn goes on, and a write that lands later still refuses the check: it
/// fails closed.
pub const STARTUP_TRUST_WAIT: Duration = Duration::from_secs(6);

/// A count of trust writes in flight, and a condition to wait on for none.
pub(crate) struct StartupTrust {
    running: std::sync::Mutex<u32>,
    done: std::sync::Condvar,
}

/// One trust write in flight: the count goes down when it is dropped, a
/// panic included.
pub(crate) struct Running(&'static StartupTrust);

impl Drop for Running {
    fn drop(&mut self) {
        let mut running = self.0.running.lock().unwrap_or_else(|e| e.into_inner());
        *running = running.saturating_sub(1);
        if *running == 0 {
            self.0.done.notify_all();
        }
    }
}

impl StartupTrust {
    const fn new() -> Self {
        Self {
            running: std::sync::Mutex::new(0),
            done: std::sync::Condvar::new(),
        }
    }

    /// A trust write starts.
    pub(crate) fn begin(&'static self) -> Running {
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        Running(self)
    }

    /// Wait until no trust write is in flight, at most `bound`: whether
    /// none is.
    pub(crate) fn wait(&self, bound: Duration) -> bool {
        let running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        let (running, _) = self
            .done
            .wait_timeout_while(running, bound, |running| *running > 0)
            .unwrap_or_else(|e| e.into_inner());
        *running == 0
    }
}

/// Wait, at most [`STARTUP_TRUST_WAIT`], for this process's startup trust
/// writes ([`STARTUP_TRUST`]): whether none is in flight now. Blocking:
/// call it off the executor.
pub fn await_startup_trust() -> bool {
    STARTUP_TRUST.wait(STARTUP_TRUST_WAIT)
}

/// PRD #1666 part 3 (H4, round 2's U3): why a startup trust write leaves the
/// deck's Codex hooks untrusted, in the words `hooks refresh` shows after
/// "Codex's hooks could not be updated:", or `None` when it trusted them or
/// cannot tell (`NothingListed`: Codex listed none of them as eligible, which
/// an earlier matching trust record also explains).
fn trust_failure(result: &std::io::Result<TrustOutcome>) -> Option<String> {
    match result {
        Ok(TrustOutcome::Trusted { .. } | TrustOutcome::NothingListed) => None,
        Ok(TrustOutcome::Unrecognised { .. }) => Some(
            "Codex listed the deck's hooks, but none with the command this update wrote, so none was recorded as trusted and Codex may not run them".to_string(),
        ),
        Err(e) => Some(format!(
            "their trust could not be recorded in Codex's config ({e}), so Codex may not run them"
        )),
    }
}

/// [`auto_install_and_trust_at_startup`]'s install: `None` when Codex is not
/// installed here, else what it installed or why it wrote nothing. The trust
/// write is the caller's ([`StartupInstall::trust`]).
fn install_at_startup() -> Option<Result<StartupInstall, String>> {
    if !codex_present_on_path() {
        tracing::debug!("codex startup install: skipped (codex not on PATH)");
        return None;
    }
    let Some(home) = codex_home() else {
        tracing::debug!("codex startup install: skipped (no CODEX_HOME/HOME)");
        return None;
    };
    // No durable path means nothing was installed, so there is no command to
    // trust and no entry of ours in the listing. Fail closed rather than falling
    // back to a wider predicate (issue #730).
    let binary_paths = match try_auto_install_in(&home) {
        Ok(binary_paths) => binary_paths,
        Err(e) => {
            tracing::debug!("codex startup install: skipped trust (hook installation failed)");
            return Some(Err(e));
        }
    };
    let pins = binary_paths
        .iter()
        .map(|binary| crate::hook_binary::HookPin {
            agent: crate::event::AgentType::Codex,
            config: home.join("hooks.json"),
            binary: binary.clone(),
        })
        .collect();
    let cwd = std::env::current_dir().unwrap_or_else(|_| home.clone());
    Some(Ok(StartupInstall {
        home,
        cwd,
        binary_paths,
        pins,
    }))
}

/// What Codex's hooks are pinned to now, read back from the active
/// `CODEX_HOME`'s `hooks.json` without installing or trusting anything (issue
/// #1637's pin refresh, `CODEX.configured_pins`): every binary a deck entry
/// names, across events. An empty list when `hooks.json` is missing; `None`
/// under the same guards as [`auto_install_and_trust_at_startup`] or when
/// the file cannot be read, which leaves the pins the daemon knows.
pub fn configured_pins() -> Option<Vec<crate::hook_binary::HookPin>> {
    if !codex_present_on_path() {
        return None;
    }
    configured_pins_in(&codex_home()?)
}

/// [`configured_pins`] for an explicit Codex home.
fn configured_pins_in(home: &Path) -> Option<Vec<crate::hook_binary::HookPin>> {
    let path = home.join("hooks.json");
    let Some(root) = crate::agent_hook_config::read_json_config(&path)? else {
        // Confirmed missing: it names nothing, which clears a notice about
        // the binary it used to name (Qodo on #1656).
        return Some(Vec::new());
    };
    Some(
        crate::agent_hook_config::configured_deck_executables(&root, deck_command_executable)
            .into_iter()
            .map(|binary| crate::hook_binary::HookPin {
                agent: crate::event::AgentType::Codex,
                config: path.clone(),
                binary,
            })
            .collect(),
    )
}

/// Log what [`auto_install_and_trust_at_startup`]'s trust write came to.
///
/// A zero is `warn!` (issue #1652). It used to be `debug!` whatever the count,
/// so a startup that trusted nothing — which can leave a Codex started outside
/// a deck pane running without the deck's hooks — said so below the level
/// anyone runs. `NothingListed` cannot mean "not installed" here, since this
/// runs only after [`auto_install`] reported a durable install, so it is worth
/// a line. A non-zero is `info!`, as the wrapper's own trust write logs it.
/// The `Unrecognised` zero has already warned from inside
/// [`trust_deck_hooks_for`], so it is not said twice.
fn report_startup_trust(result: &std::io::Result<TrustOutcome>, cwd: &Path) {
    match result {
        Ok(TrustOutcome::Trusted { count, .. }) => tracing::info!(
            count,
            cwd = %cwd.display(),
            "codex startup install: recorded scoped hook trust"
        ),
        Ok(TrustOutcome::NothingListed) => tracing::warn!(
            cwd = %cwd.display(),
            "codex startup install: recorded no hook trust — Codex listed none of the deck's own \
             hooks as eligible from this directory; any of them without an earlier matching trust \
             record stays untrusted, and a Codex started outside a deck pane runs without it"
        ),
        Ok(TrustOutcome::Unrecognised { listed }) => tracing::debug!(
            listed,
            "codex startup install: trusted no hook (already warned)"
        ),
        Err(e) => tracing::warn!(
            "codex startup install: could not record scoped hook trust ({e}); Codex events \
             degrade to stdout classification"
        ),
    }
}

#[cfg(test)]
mod tests {

    /// PRD #1790 stage 3, lane-2 `journal/restore/017`'s failed run: the
    /// hooks trust probe runs in a restored Codex pane's environment, before
    /// the agent, so it must not carry the restore's one-shot resume request
    /// (nor `OTEL_*`), or the launch shim spends the request on the probe.
    #[test]
    fn the_app_server_probe_carries_no_resume_request_and_no_otel() {
        let inherited = [
            "PATH",
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "DOT_AGENT_DECK_RESUME_TOKEN",
        ]
        .map(std::ffi::OsString::from);
        let command = probe_command(
            Path::new("codex"),
            Path::new("/codex-home"),
            Path::new("/work"),
            inherited,
        );
        let envs: Vec<(String, Option<String>)> = command
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        for removed in [
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "DOT_AGENT_DECK_RESUME_AGENT",
            "DOT_AGENT_DECK_RESUME_SESSION",
            "DOT_AGENT_DECK_RESUME_TOKEN",
            // Round 4 (audit S2): a Start over's fresh-start request too.
            "DOT_AGENT_DECK_FRESH_AGENT",
            "DOT_AGENT_DECK_FRESH_SESSION",
            "DOT_AGENT_DECK_FRESH_TOKEN",
        ] {
            assert!(
                envs.contains(&(removed.to_string(), None)),
                "{removed} reaches the probe: {envs:?}"
            );
        }
        assert!(!envs.iter().any(|(k, _)| k == "PATH"), "{envs:?}");
        assert!(envs.contains(&("CODEX_HOME".to_string(), Some("/codex-home".to_string()))));
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, ["app-server"]);
        assert_eq!(command.get_current_dir(), Some(Path::new("/work")));
    }

    /// Scenario: The daemon's startup trust write is still running when an installed Codex generation spawns. The spawn's wait for it returns once the write is done, not before; with no write in flight it returns at once; a write that outlasts the bound leaves the wait after the bound, reporting it still runs (PRD #1666 part 3, loc10's window).
    #[spec("inbox/probe/014")]
    #[test]
    fn probe_014_a_spawn_waits_for_the_startup_trust_write() {
        static TRUST: StartupTrust = StartupTrust::new();
        assert!(
            TRUST.wait(Duration::from_secs(5)),
            "nothing in flight: at once"
        );
        let running = TRUST.begin();
        let started = Instant::now();
        assert!(
            !TRUST.wait(Duration::from_millis(50)),
            "still running past the bound"
        );
        assert!(started.elapsed() >= Duration::from_millis(50));
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(running);
        });
        let waited = Instant::now();
        assert!(
            TRUST.wait(Duration::from_secs(10)),
            "done once the write is"
        );
        assert!(
            waited.elapsed() >= Duration::from_millis(50),
            "not before it"
        );
        writer.join().unwrap();
        let nested = (TRUST.begin(), TRUST.begin());
        drop(nested.0);
        assert!(
            !TRUST.wait(Duration::from_millis(10)),
            "one of two still running"
        );
        drop(nested.1);
        assert!(TRUST.wait(Duration::from_millis(10)));
    }

    use super::*;

    /// PRD #2828: without `CODEX_HOME`, or with it empty, the deck installs
    /// where Codex looks: `.codex` in `HOME` on Unix, and in the account's
    /// profile folder on Windows, whatever `HOME` says there.
    #[test]
    fn the_codex_home_is_the_one_codex_uses() {
        let home = |codex_home: &'static str| {
            codex_home_from(move |key| match key {
                "CODEX_HOME" => Some(codex_home.into()),
                "HOME" => Some("/unix-home".into()),
                _ => None,
            })
        };
        #[cfg(unix)]
        let own = PathBuf::from("/unix-home/.codex");
        #[cfg(windows)]
        let own = dirs::home_dir().unwrap().join(".codex");
        assert_eq!(home(""), Some(own));
        assert_eq!(home("/elsewhere"), Some(PathBuf::from("/elsewhere")));
    }

    /// Scenario (PRD #1666 part 3, round 2's U3): a startup trust write that
    /// failed, or that recorded none of the deck's hooks because none listed
    /// carried this install's command, is a failure `hooks refresh` reports,
    /// in words that say Codex may not run the hooks; one that trusted them,
    /// or found none eligible, is not.
    #[test]
    fn a_trust_write_that_leaves_the_hooks_untrusted_is_not_ready() {
        assert_eq!(
            trust_failure(&Ok(TrustOutcome::Trusted {
                count: 3,
                reports_prompts: true,
                turned_off: Vec::new(),
            })),
            None
        );
        assert_eq!(trust_failure(&Ok(TrustOutcome::NothingListed)), None);
        for failed in [
            trust_failure(&Ok(TrustOutcome::Unrecognised { listed: 2 })),
            trust_failure(&Err(std::io::Error::other("config.toml is read-only"))),
        ] {
            let why = failed.expect("a failure");
            assert!(why.contains("Codex may not run them"), "{why}");
            let attempt = crate::hooks_refresh::InstallAttempt::of::<()>(Some(Err(why)));
            assert!(
                matches!(attempt, crate::hooks_refresh::InstallAttempt::Ran { ref failed, .. } if failed.len() == 1),
                "{attempt:?}"
            );
        }
    }

    /// Scenario (issue #1637): the daemon's pin refresh reads back every binary
    /// Codex's `hooks.json` pins, one per distinct binary across events and
    /// writing nothing; a missing file names nothing, and an unparseable one
    /// is no evidence.
    #[test]
    fn configured_pins_reads_every_pinned_binary_back_without_writing() {
        let home = crate::test_temp::tempdir().expect("codex home tempdir");
        let path = home.path().join("hooks.json");
        assert_eq!(configured_pins_in(home.path()), Some(Vec::new()));
        assert!(!path.exists(), "a read-back creates nothing");
        std::fs::write(&path, b"[").unwrap();
        assert_eq!(configured_pins_in(home.path()), None);
        let old = crate::test_paths::abs("/opt/old/dot-agent-deck");
        let current = crate::test_paths::abs("/opt/current/dot-agent-deck");
        let (old, current) = (old.as_str(), current.as_str());
        let rule = |binary: &str| serde_json::json!([{"hooks": [{"type": "command", "command": expected_hook_command(binary)}]}]);
        let root = serde_json::json!({
            "hooks": {
                "SessionStart": rule(current),
                "Stop": rule(old),
                "PostToolUse": rule(current),
                "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "/usr/bin/true"}]}]
            }
        });
        std::fs::write(&path, root.to_string()).unwrap();
        let before = std::fs::read(&path).unwrap();
        let mut binaries: Vec<String> = configured_pins_in(home.path())
            .expect("readable hooks.json")
            .into_iter()
            .map(|pin| pin.binary)
            .collect();
        binaries.sort();
        assert_eq!(binaries, vec![current.to_string(), old.to_string()]);
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
    use spec::spec;

    /// The child half of `codex_trust_008`: when re-executed with these set,
    /// record `TRUST_RACE_KEYS` trust records into the shared home, each
    /// through its own `edit_trust_state` call, exactly as a separate deck
    /// process does when it starts a Codex pane. A no-op otherwise.
    const TRUST_RACE_HOME: &str = "DAD_TEST_TRUST_RACE_HOME";
    const TRUST_RACE_WRITER: &str = "DAD_TEST_TRUST_RACE_WRITER";
    const TRUST_RACE_WRITERS: usize = 8;
    const TRUST_RACE_KEYS: usize = 20;

    #[test]
    fn trust_race_child_writer() {
        let (Ok(home), Ok(writer)) = (
            std::env::var(TRUST_RACE_HOME),
            std::env::var(TRUST_RACE_WRITER),
        ) else {
            return;
        };
        for n in 0..TRUST_RACE_KEYS {
            let key = format!("{home}/hooks.json:writer{writer}_key{n}:0:0");
            edit_trust_state(Path::new(&home), |state| {
                upsert_trust_record(state, &key, "sha256:race")
            })
            .expect("record trust");
        }
    }

    /// PRD #91 (Greptile on PR #1925): a trust write that changes
    /// `config.toml` counts as a change inside a counting scope, as the TUI's
    /// startup install runs it when no thread can be started for it; the same
    /// record written again is not.
    #[test]
    fn a_trust_write_counts_as_a_change_only_when_it_writes() {
        let home = tempfile::tempdir().unwrap();
        let trust = || {
            edit_trust_state(home.path(), |state| {
                upsert_trust_record(state, "/h/hooks.json:pre_tool_use:0:0", "sha256:a")
            })
            .unwrap()
        };
        assert!(crate::agent_hook_config::noting_auto_install_changes(trust).1);
        assert!(!crate::agent_hook_config::noting_auto_install_changes(trust).1);
    }

    /// Scenario: Start eight separate processes at once against one fresh Codex
    /// home, each recording twenty trust records of its own through the deck's
    /// trust write, as eight Codex panes starting together do. Every one of the
    /// 160 records must be in `config.toml` afterwards, and no temp file may be
    /// left beside it.
    #[spec("codex/trust/008")]
    #[test]
    fn codex_trust_008_concurrent_trust_writers_keep_every_record() {
        let home = tempfile::tempdir().expect("codex home tempdir");
        let exe = std::env::current_exe().expect("the test binary has a path");
        let children: Vec<_> = (0..TRUST_RACE_WRITERS)
            .map(|writer| {
                std::process::Command::new(&exe)
                    .args([
                        "codex_hooks_manage::tests::trust_race_child_writer",
                        "--exact",
                        "--nocapture",
                        "--test-threads=1",
                    ])
                    .env(TRUST_RACE_HOME, home.path())
                    .env(TRUST_RACE_WRITER, writer.to_string())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .expect("re-exec this test binary")
            })
            .collect();
        for child in children {
            let out = child.wait_with_output().expect("wait for a writer");
            assert!(
                out.status.success(),
                "a trust writer failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }

        let config =
            std::fs::read_to_string(home.path().join(CONFIG_TOML)).expect("read config.toml");
        let doc = config
            .parse::<toml_edit::DocumentMut>()
            .expect("valid TOML");
        let state = doc["hooks"]["state"]
            .as_table_like()
            .expect("hooks.state table");
        let home_str = home.path().display().to_string();
        let missing: Vec<String> = (0..TRUST_RACE_WRITERS)
            .flat_map(|writer| {
                let home_str = home_str.clone();
                (0..TRUST_RACE_KEYS)
                    .map(move |n| format!("{home_str}/hooks.json:writer{writer}_key{n}:0:0"))
            })
            .filter(|key| state.get(key).is_none())
            .collect();
        assert!(
            missing.is_empty(),
            "{} of {} trust records were lost to a concurrent writer, e.g. {:?}",
            missing.len(),
            TRUST_RACE_WRITERS * TRUST_RACE_KEYS,
            missing.first()
        );
        let leftovers: Vec<_> = std::fs::read_dir(home.path())
            .expect("list the home")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".tmp."))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
    }

    /// Scenario: Installing the deck's Codex hooks into a fresh Codex home
    /// writes a command rule for `Interrupt` — the event Codex fires after a
    /// keyboard "No" on its approval prompt — alongside the existing set, and
    /// a payload naming it reads as Idle, which clears the prompt's question.
    #[spec("codex/hooks/013")]
    #[test]
    fn codex_hooks_013_interrupt_is_installed() {
        assert!(CODEX_HOOK_EVENTS.contains(&"Interrupt"));
        let dir = tempfile::tempdir().expect("codex home tempdir");
        install_to(dir.path(), "/abs/dot-agent-deck").expect("install hooks.json");
        let root: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join("hooks.json")).expect("read hooks.json"),
        )
        .expect("parse hooks.json");
        let interrupt = root["hooks"]["Interrupt"]
            .as_array()
            .expect("an Interrupt rule");
        assert!(
            interrupt.iter().any(|rule| rule["hooks"][0]["command"]
                .as_str()
                .is_some_and(|c| c.ends_with(HOOK_COMMAND_SUFFIX))),
            "{interrupt:?}"
        );
    }

    /// Codex's hook commands are quoted for the HOST's shell — the half of #734
    /// that is a real behaviour change, and the half no test on a POSIX box can
    /// observe through the emitted string. On Windows that shell is PowerShell
    /// or `cmd.exe` (PRD #2829).
    ///
    /// On Linux both spellings emit identical bytes, so setting this to `Posix`
    /// would revert #734 while every other test in the workspace stayed green.
    #[test]
    fn hook_commands_are_quoted_for_the_shell_codex_will_use() {
        assert_eq!(
            HOOK_SHELL,
            crate::agent_hook_config::HookShell::NativeOrPowerShell,
            "Codex runs its hooks in the session's own shell, so the quoting \
             must follow the host and suit PowerShell"
        );
    }

    #[test]
    fn install_writes_command_hooks_for_every_event() {
        let dir = tempfile::tempdir().expect("codex home tempdir");
        install_to(dir.path(), "/abs/dot-agent-deck").expect("install hooks.json");

        let contents =
            std::fs::read_to_string(dir.path().join("hooks.json")).expect("read hooks.json");
        let root: Value = serde_json::from_str(&contents).expect("parse hooks.json");
        let hooks = root
            .get("hooks")
            .and_then(Value::as_object)
            .expect("hooks object");

        for &event in CODEX_HOOK_EVENTS {
            let arr = hooks
                .get(event)
                .and_then(Value::as_array)
                .unwrap_or_else(|| panic!("event {event} present"));
            assert_eq!(arr.len(), 1, "one deck rule per event ({event})");
            let cmd = arr[0]["hooks"][0]["command"].as_str().expect("command str");
            assert_eq!(
                cmd,
                format!(
                    "{} hook --agent codex",
                    crate::agent_hook_config::overridable_command_word(
                        "/abs/dot-agent-deck",
                        cfg!(windows)
                    )
                )
            );
            assert_eq!(arr[0]["hooks"][0]["type"].as_str(), Some("command"));
        }
    }

    /// PRD #1497: a `hooks.json` holding the plain `<path> hook --agent codex`
    /// command an older release wrote is migrated in place to the
    /// `DOT_AGENT_DECK_BIN` form, one deck entry per event and the user's hook
    /// kept; an uninstall over a file holding both forms removes both.
    #[cfg(unix)]
    #[test]
    fn install_migrates_the_plain_form_and_uninstall_removes_both_forms() {
        let dir = tempfile::tempdir().expect("codex home tempdir");
        let binary = "/abs/dot-agent-deck";
        let plain = format!("{binary} {HOOK_COMMAND_SUFFIX}");
        let overridden = format!(
            "{}{binary} {HOOK_COMMAND_SUFFIX}",
            crate::agent_hook_config::BIN_OVERRIDE_PREFIX
        );
        let user = "/usr/local/bin/audit.sh";
        std::fs::write(
            dir.path().join("hooks.json"),
            serde_json::to_string_pretty(&serde_json::json!({ "hooks": {
                "Stop": [
                    { "hooks": [{ "type": "command", "command": plain }] },
                    { "hooks": [{ "type": "command", "command": user }] }
                ]
            }}))
            .unwrap(),
        )
        .unwrap();

        install_to(dir.path(), binary).expect("install");
        let root = read_back(dir.path());
        for &event in CODEX_HOOK_EVENTS {
            let commands = commands_for(&root, event);
            let deck: Vec<_> = commands
                .iter()
                .filter(|c| c.ends_with(HOOK_COMMAND_SUFFIX))
                .collect();
            assert_eq!(deck, vec![&overridden], "{event}: {commands:?}");
        }
        assert!(commands_for(&root, "Stop").contains(&user.to_string()));

        // A file holding both forms, as a 0.45.1 start can leave one.
        std::fs::write(
            dir.path().join("hooks.json"),
            serde_json::to_string_pretty(&serde_json::json!({ "hooks": {
                "Stop": [{ "hooks": [
                    { "type": "command", "command": overridden },
                    { "type": "command", "command": user }
                ] }],
                "SessionStart": [{ "hooks": [{ "type": "command", "command": plain }] }]
            }}))
            .unwrap(),
        )
        .unwrap();
        uninstall_from(dir.path()).expect("uninstall");
        let root = read_back(dir.path());
        assert_eq!(commands_for(&root, "Stop"), vec![user.to_string()]);
        assert!(commands_for(&root, "SessionStart").is_empty());
    }

    /// Write a real, executable file at `path` (creating its directory) and
    /// return its path as a string — a pin `pin_is_repairable` will call alive.
    fn seed_executable(path: &Path) -> String {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create dir");
        crate::test_isolation::write_script(path, b"#!/bin/sh\nexit 0\n")
            .expect("write seeded binary");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        path.to_str().expect("seeded path is UTF-8").to_string()
    }

    fn read_back(home: &Path) -> Value {
        let contents = std::fs::read_to_string(home.join("hooks.json")).expect("read hooks.json");
        serde_json::from_str(&contents).expect("parse hooks.json")
    }

    fn commands_for(root: &Value, event: &str) -> Vec<String> {
        root["hooks"][event]
            .as_array()
            .unwrap_or(&Vec::new())
            .iter()
            .flat_map(crate::agent_hook_config::rule_commands)
            .map(str::to_string)
            .collect()
    }

    /// Scenario: two events already name two different live installs (A and
    /// B) and a third install auto-installs. Each event keeps its own install,
    /// the install reports both A and B, and the trust grant covers both
    /// events' exact commands while a foreign handler and a lookalike stay
    /// ungranted (PRD #1487, Qodo 4200693859).
    #[cfg(unix)]
    #[test]
    fn an_auto_install_keeping_two_live_installs_trusts_both() {
        let fixture = crate::test_temp::tempdir().expect("codex fixture tempdir");
        let a = seed_executable(&fixture.path().join("install-a").join("dot-agent-deck"));
        let b = seed_executable(&fixture.path().join("install-b").join("dot-agent-deck"));
        let c = seed_executable(&fixture.path().join("install-c").join("dot-agent-deck"));
        let home = fixture.path().join("codex-home");
        std::fs::create_dir_all(&home).expect("create codex home");
        install_to(&home, &a).expect("explicit install from A");
        // Point one event at B, as a second live install would have left it.
        let mut root = read_back(&home);
        root["hooks"]["Stop"][0]["hooks"][0]["command"] = json!(expected_hook_command(&b));
        std::fs::write(
            home.join("hooks.json"),
            serde_json::to_vec_pretty(&root).unwrap(),
        )
        .unwrap();

        let (_, named) = auto_install_to(&home, &c).expect("automatic install from C");
        assert_eq!(named, vec![a.clone(), b.clone()], "A first, then B");

        let root = read_back(&home);
        let command_of = |event: &str| {
            root["hooks"][event][0]["hooks"][0]["command"]
                .as_str()
                .unwrap_or_else(|| panic!("{event} has a deck command"))
                .to_string()
        };
        assert_eq!(
            command_of("Stop"),
            expected_hook_command(&b),
            "Stop keeps B"
        );
        assert_eq!(
            command_of("SessionStart"),
            expected_hook_command(&a),
            "SessionStart keeps A"
        );

        let source = home.join("hooks.json");
        let entry = |command: String, event: &str| CodexHookEntry {
            key: format!("{}:{event}:0:0", source.display()),
            command,
            source_path: source.clone(),
            current_hash: format!("sha256:{event}"),
            trust_status: "untrusted".to_string(),
            is_managed: Some(false),
            enabled: None,
        };
        let entries = vec![
            entry(command_of("SessionStart"), "session_start"),
            entry(command_of("Stop"), "stop"),
            entry(expected_hook_command(&c), "pre_tool_use"),
            entry("/usr/local/bin/my-audit.sh".to_string(), "post_tool_use"),
        ];
        let granted: Vec<&str> = trust_eligible(
            &entries,
            &home,
            &[
                expected_hook_command(&named[0]),
                expected_hook_command(&named[1]),
            ],
        )
        .into_iter()
        .map(|e| e.key.rsplit(':').nth(2).unwrap())
        .collect();
        assert_eq!(
            granted,
            vec!["session_start", "stop"],
            "both kept installs' events are granted; C's lookalike and the foreign hook are not"
        );
    }

    /// The retired-event sweep clears THIS install's leftovers under an event
    /// `CODEX_HOOK_EVENTS` no longer carries — and reaches no further.
    /// `CODEX_HOOK_EVENTS` says what this deck writes, not what Codex runs
    /// (measured on 0.149.0: a `SessionEnd` command hook enumerates
    /// `enabled: true`), so a deck command under a retired event belonging to a
    /// different, still-valid install is live, not stale, and must survive
    /// (issue #730).
    #[test]
    fn retired_event_sweep_takes_only_this_installs_own_rules() {
        let fixture = crate::test_temp::tempdir().expect("codex fixture tempdir");
        let installing =
            seed_executable(&fixture.path().join("this-install").join("dot-agent-deck"));
        let other = seed_executable(&fixture.path().join("other-install").join("dot-agent-deck"));
        let dead = fixture
            .path()
            .join("pruned-worktree")
            .join("dot-agent-deck");
        assert!(!dead.exists(), "the dead path must genuinely not exist");
        let dead = dead.to_str().expect("dead path is UTF-8").to_string();

        let home = fixture.path().join("codex-home");
        std::fs::create_dir_all(&home).expect("create codex home");
        std::fs::write(
            home.join("hooks.json"),
            serde_json::to_vec_pretty(&json!({
                "hooks": {
                    "SessionEnd": [
                        { "hooks": [
                            { "type": "command", "command": expected_hook_command(&installing) },
                            { "type": "command", "command": expected_hook_command(&other) },
                            { "type": "command", "command": expected_hook_command(&dead) },
                            { "type": "command", "command": "/usr/local/bin/my-audit.sh" }
                        ] }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        install_to(&home, &installing).expect("install over a retired-event rule");

        let root = read_back(&home);
        assert_eq!(
            commands_for(&root, "SessionEnd"),
            vec![
                expected_hook_command(&other),
                "/usr/local/bin/my-audit.sh".to_string()
            ],
            "our own leftover and a dead sibling pin go; another install's live \
             rule and the user's hook stay: {root:?}"
        );
    }

    /// Issue #730 / auditor S-3: `Ok(0)` has two causes that must not read
    /// alike. "Codex has nothing of ours" is the ordinary one and stays silent;
    /// "our own `hooks.json` carries our signature but Codex reports a command
    /// we do not recognise" is the one that turns full trust into zero trust
    /// with events silently degraded, and it must say so.
    #[test]
    fn a_zero_trust_write_warns_only_when_our_own_entry_was_unrecognisable() {
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Default)]
        struct CapturedLog(Arc<Mutex<Vec<u8>>>);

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

        let home = tempfile::tempdir().expect("codex home tempdir");
        let entry = |command: &str, source: PathBuf| CodexHookEntry {
            key: format!("{command}:session_start:0:0"),
            command: command.to_string(),
            source_path: source,
            current_hash: "sha256:deadbeef".to_string(),
            trust_status: "untrusted".to_string(),
            is_managed: Some(false),
            enabled: None,
        };
        let ours = home.path().join("hooks.json");
        let expected = expected_hook_command("/abs/dot-agent-deck");

        let capture = |entries: &[CodexHookEntry]| -> String {
            let captured = CapturedLog::default();
            let subscriber = tracing_subscriber::fmt()
                .with_writer(captured.clone())
                .with_max_level(tracing_subscriber::filter::LevelFilter::WARN)
                .with_ansi(false)
                .finish();
            let guard = crate::test_isolation::capture_tracing_on_this_thread(subscriber);
            warn_if_our_own_entry_was_unrecognisable(entries, home.path(), &expected);
            drop(guard);
            String::from_utf8(captured.0.lock().unwrap().clone()).expect("captured log is UTF-8")
        };

        // Nothing listed at all — Codex is not installed, or has no hooks. Quiet.
        assert_eq!(capture(&[]), "", "an empty listing must stay silent");

        // Only a foreign file's hooks — none of ours to miss. Quiet.
        let elsewhere = capture(&[entry(&expected, PathBuf::from("/etc/codex/hooks.json"))]);
        assert_eq!(
            elsewhere, "",
            "an entry from someone else's file is not ours to miss: {elsewhere:?}"
        );

        // A hook in OUR file that does not carry our verb at all. Quiet.
        let unrelated = capture(&[entry("/usr/local/bin/my-audit.sh", ours.clone())]);
        assert_eq!(
            unrelated, "",
            "a user's own hook in our file is not ours to miss: {unrelated:?}"
        );

        // Our own file, our own signature, a command `Exact` could not match —
        // the "we installed and could not recognise our own entry" case. The
        // reported command carries a sentinel in the one position `Signature`
        // leaves free (everything before the suffix), which is what makes the
        // non-disclosure assertion below meaningful rather than incidental.
        let secret = "s3cret-token-that-must-not-reach-the-log";
        let mangled =
            format!("/opt/wrapper --token={secret} /abs/dot-agent-deck hook --agent codex");
        assert!(
            command_is_deck_owned(&mangled) && mangled != expected,
            "the fixture must satisfy Signature and miss Exact, or the arm is vacuous"
        );
        let warned = capture(&[entry(&mangled, ours)]);
        assert!(
            warned.contains("WARN") && warned.contains("none matches the command this install"),
            "a deck-signature entry in our own file that Exact missed must warn: {warned:?}"
        );
        // Issue #730, auditor N-E: the reported command is DESCRIBED, never
        // copied. `deck.log` is a file users attach to bug reports, and
        // everything before the deck's verb in a hook line is arbitrary text
        // from their own `hooks.json`.
        assert!(
            !warned.contains(secret) && !warned.contains(&mangled),
            "the reported command must not be copied into the log: {warned:?}"
        );
        assert!(
            warned.contains(&format!("reported_len={}", mangled.len()))
                && warned.contains("reported_agreeing_prefix="),
            "the warning must still say how far the two commands diverge: {warned:?}"
        );
    }

    /// Issue #730 / auditor item 1: `enabled` in `[hooks.state."<key>"]` is a
    /// USER knob (Codex's `/hooks` browser toggles it, and `toggle` is a
    /// separate action from `trust`), it is orthogonal to trust, and an absent
    /// key reads as `true`. A trust write must therefore touch `trusted_hash`
    /// and nothing else, or every wrapped Codex spawn silently reverts a
    /// deliberate "turn this hook off".
    ///
    /// Both update arms are covered because the record shape is the USER's
    /// choice, not ours: a hand-edited `config.toml` may spell it either as a
    /// `[hooks.state."k"]` table or as an inline `"k" = { … }`.
    #[test]
    fn a_trust_write_records_only_the_hash_and_leaves_a_users_enabled_alone() {
        let upsert = |original: &str, key: &str, hash: &str| -> String {
            let mut doc = original
                .parse::<toml_edit::DocumentMut>()
                .expect("fixture is valid TOML");
            let state = doc["hooks"]["state"]
                .as_table_mut()
                .expect("fixture has a [hooks.state] table");
            upsert_trust_record(state, key, hash);
            doc.to_string()
        };

        // Create arm: a brand-new record carries the hash alone. Codex reports
        // `enabled: true, trustStatus: trusted` for exactly this shape (0.149.0,
        // measured), so the key buys nothing and writing it would only be one
        // more place to revert a later toggle from.
        let created = upsert("[hooks.state]\n", "deck-key", "sha256:deck");
        assert!(
            created.contains("trusted_hash = \"sha256:deck\""),
            "a created record must carry Codex's own hash: {created:?}"
        );
        assert!(
            !created.contains("enabled"),
            "a created trust record must not write the user's `enabled` knob: {created:?}"
        );

        // Update arm, `Item::Table`: the user turned our hook off and we are
        // re-recording a fresh hash over a stale one. The hash moves, the
        // toggle does not.
        let table = upsert(
            "[hooks.state.\"deck-key\"]\nenabled = false\ntrusted_hash = \"sha256:stale\"\n",
            "deck-key",
            "sha256:fresh",
        );
        assert!(
            table.contains("enabled = false") && table.contains("trusted_hash = \"sha256:fresh\""),
            "a table-shaped record must keep `enabled = false` while the hash refreshes: \
             {table:?}"
        );

        // Update arm, `Value::InlineTable`: same claim, the other spelling.
        let inline = upsert(
            "[hooks.state]\n\"deck-key\" = { enabled = false, trusted_hash = \"sha256:stale\" }\n",
            "deck-key",
            "sha256:fresh",
        );
        assert!(
            inline.contains("enabled = false")
                && inline.contains("trusted_hash = \"sha256:fresh\""),
            "an inline-table record must keep `enabled = false` while the hash refreshes: \
             {inline:?}"
        );
    }

    /// Issue #1027 item 3, pinned at the DECODER: a listing entry that omits
    /// `isManaged` must reach `deck_owned_entries` as `None`, not as `false`,
    /// so a trust write refuses it. `codex_trust_an_absent_is_managed_field_\
    /// resolves_per_direction` covers the predicate from a hand-built entry;
    /// this covers the half before it, where the old `.unwrap_or(false)` was.
    #[test]
    fn a_listing_without_is_managed_decodes_to_an_entry_no_grant_can_select() {
        let home = Path::new("/h");
        let command = "/abs/dot-agent-deck hook --agent codex";
        let response = json!({
            "id": 2,
            "result": {"data": [{
                "cwd": "/w",
                "warnings": [],
                "errors": [],
                "hooks": [{
                    "key": "/h/hooks.json:pre_tool_use:0:0",
                    "command": command,
                    "sourcePath": "/h/hooks.json",
                    "currentHash": "sha256:deck",
                    "trustStatus": "untrusted"
                }]
            }]}
        });
        let listing = parse_hooks_list(&response).expect("a well-formed reply parses");
        assert_eq!(
            listing.entries[0].is_managed, None,
            "an absent isManaged must stay absent rather than default to unmanaged"
        );
        assert!(
            deck_owned_entries(&listing.entries, home, DeckCommandMatch::Exact(command)).is_empty(),
            "a grant must not select an entry whose isManaged the listing did not carry"
        );
    }

    /// Issue #1027 item 1: the diagnostics count is what stops the stale-record
    /// sweep trusting a listing Codex said was incomplete, so it must count
    /// both fields, across groups, and not count an empty array.
    #[test]
    fn a_listings_warnings_and_errors_are_counted_across_groups() {
        let group = |warnings: Value, errors: Value| json!({"cwd": "/w", "hooks": [], "warnings": warnings, "errors": errors});
        let parse = |groups: Vec<Value>| {
            parse_hooks_list(&json!({"id": 2, "result": {"data": groups}}))
                .expect("a well-formed reply parses")
                .diagnostics
        };
        assert_eq!(parse(vec![group(json!([]), json!([]))]), 0);
        assert_eq!(
            parse(vec![
                group(json!(["w1"]), json!([])),
                group(json!([]), json!([{"message": "e1"}, {"message": "e2"}])),
            ]),
            3
        );
        assert_eq!(
            parse(vec![group(json!("not an array"), Value::Null)]),
            1,
            "a field of a shape we do not understand counts against the listing"
        );
        // A group with no `hooks` array still has its warnings counted, and the
        // missing array is itself a diagnostic when another group carries one
        // (Qodo and Greptile on PR #1519): otherwise the listing reads as
        // complete while a whole group is absent from it.
        assert_eq!(
            parse(vec![
                group(json!([]), json!([])),
                json!({"cwd": "/w2", "warnings": ["w1"]}),
            ]),
            2
        );
        // An entry dropped for lacking `key` or `currentHash` is a position the
        // listing does not report, so it counts too.
        assert_eq!(
            parse(vec![json!({
                "cwd": "/w",
                "warnings": [],
                "errors": [],
                "hooks": [
                    {"key": "/h/hooks.json:stop:0:0", "currentHash": "sha256:a"},
                    {"key": "/h/hooks.json:stop:1:0"},
                    {"currentHash": "sha256:c"}
                ]
            })]),
            2
        );
    }

    /// Issue #1027 item 1: a trust key is parsed from the RIGHT, since Codex
    /// neither rejects nor escapes a `:` in the source path, and anything not
    /// shaped like `<path>:<event>:<n>:<n>` is not a position at all.
    #[test]
    fn a_trust_key_is_split_from_the_right() {
        assert_eq!(
            split_trust_key("/home/a:b/.codex/hooks.json:pre_tool_use:2:0"),
            Some(("/home/a:b/.codex/hooks.json", "pre_tool_use:2:0"))
        );
        assert_eq!(split_trust_key("not-a-codex-key"), None);
        assert_eq!(split_trust_key("/h/hooks.json:stop:x:0"), None);
        assert_eq!(split_trust_key("/h/hooks.json::0:0"), None);
        assert_eq!(split_trust_key(":stop:0:0"), None);
        assert_eq!(event_display_name("pre_tool_use"), "PreToolUse");
        assert_eq!(event_display_name("stop"), "Stop");
    }

    #[test]
    fn reinstall_is_idempotent_and_preserves_user_hooks() {
        let dir = tempfile::tempdir().expect("codex home tempdir");
        // A pre-existing user hook the deck must never clobber.
        let user = json!({
            "hooks": {
                "PreToolUse": [
                    { "hooks": [ { "type": "command", "command": "/user/own-hook" } ] }
                ]
            }
        });
        std::fs::write(
            dir.path().join("hooks.json"),
            serde_json::to_string_pretty(&user).unwrap(),
        )
        .unwrap();

        install_to(dir.path(), "/abs/dot-agent-deck").expect("first install");
        install_to(dir.path(), "/abs/dot-agent-deck").expect("second install");

        let contents = std::fs::read_to_string(dir.path().join("hooks.json")).unwrap();
        let root: Value = serde_json::from_str(&contents).unwrap();
        let deck_rules = |event: &str| {
            root["hooks"][event]
                .as_array()
                .unwrap_or_else(|| panic!("{event} array"))
                .iter()
                .filter(|r| crate::agent_hook_config::rule_commands(r).any(command_is_deck_owned))
                .count()
        };
        let pre = root["hooks"]["PreToolUse"]
            .as_array()
            .expect("PreToolUse array");
        // The user's hook survives; the deck's is present exactly once (no dupes).
        let user_rules = pre
            .iter()
            .filter(|r| r["hooks"][0]["command"] == json!("/user/own-hook"))
            .count();
        assert_eq!(user_rules, 1, "user hook preserved");
        // Issue #730 narrowed which deck rules a re-install may strip, so the
        // no-duplication property is now asserted across EVERY event rather than
        // the one that happened to carry the user's hook: a predicate that
        // stopped matching this binary's own rules would accumulate a second
        // copy per event on every launch, and one event cannot show that.
        for &event in CODEX_HOOK_EVENTS {
            assert_eq!(
                deck_rules(event),
                1,
                "deck hook present exactly once after re-install ({event})"
            );
        }
    }

    /// Scenario (PRD #2829): Two copies of the deck and the user have hooks in
    /// one `hooks.json`. Removing one copy's leaves the other two as they were;
    /// asked again, it finds nothing.
    #[test]
    fn uninstalling_one_program_leaves_another_copys_hooks() {
        let dir = crate::test_temp::tempdir().unwrap();
        let gone = crate::test_paths::abs("/opt/DOT Deck/dot-agent-deck");
        let other = crate::test_paths::abs("/opt/scoop/dot-agent-deck");
        assert!(!uninstall_program_from(dir.path(), &gone).unwrap());
        let rule = |command: &str| json!({"hooks": [{"type": "command", "command": command}]});
        let theirs = [
            rule("/usr/bin/my-linter"),
            rule(&expected_hook_command(&other)),
        ];
        let mut rules = theirs.to_vec();
        rules.push(rule(&expected_hook_command(&gone)));
        let path = dir.path().join("hooks.json");
        std::fs::write(
            &path,
            json!({"hooks": {"PreToolUse": rules, "Stop": [rule(&expected_hook_command(&gone))]}})
                .to_string(),
        )
        .unwrap();

        assert!(uninstall_program_from(dir.path(), &gone).unwrap());
        let left: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(left, json!({"hooks": {"PreToolUse": theirs}}));
        assert!(!uninstall_program_from(dir.path(), &gone).unwrap());
    }

    /// Scenario (PRD #2829): The user's `hooks.json` is a link to a file kept
    /// elsewhere, with one copy's hooks in it. Removing them is refused with
    /// words about the link, and both the link and the file stay as they were.
    /// Another copy, which has none there, finds nothing to remove.
    #[test]
    fn uninstalling_leaves_a_linked_hooks_file_alone() {
        let dir = crate::test_temp::tempdir().unwrap();
        let home = dir.path().join("codex");
        std::fs::create_dir(&home).unwrap();
        let deck = crate::test_paths::abs("/opt/deck/dot-agent-deck");
        install_to(dir.path(), &deck).unwrap();
        let kept = dir.path().join("hooks.json");
        let before = std::fs::read(&kept).unwrap();
        let link = home.join("hooks.json");
        crate::project_resolve::folder_links::link_file(&kept, &link);

        let other = crate::test_paths::abs("/opt/scoop/dot-agent-deck");
        assert!(!uninstall_program_from(&home, &other).unwrap());
        for refused in [
            uninstall_program_from(&home, &deck).map(drop),
            refuse_linked_uninstall(&home),
            uninstall_from(&home),
        ] {
            let error = refused.unwrap_err().to_string();
            assert!(error.contains("is a symlink (left unchanged)"), "{error}");
        }
        assert!(link.is_symlink());
        assert_eq!(std::fs::read(&kept).unwrap(), before);
    }

    /// Scenario (PRD #2829): Codex lists the deck's hook, and the `config.toml`
    /// that records its trust is a link to a file kept elsewhere. Dropping the
    /// trust is refused with words about the link, and both stay as they were.
    #[test]
    fn dropping_trust_leaves_a_linked_config_alone() {
        let dir = crate::test_temp::tempdir().unwrap();
        let home = dir.path().join("codex");
        std::fs::create_dir(&home).unwrap();
        let deck = crate::test_paths::abs("/opt/deck/dot-agent-deck");
        install_to(&home, &deck).unwrap();
        let source_path = home.join("hooks.json");
        let entry = CodexHookEntry {
            key: "deck:stop:0:0".to_string(),
            command: expected_hook_command(&deck),
            source_path,
            current_hash: "sha256:stop".to_string(),
            trust_status: "trusted".to_string(),
            is_managed: Some(false),
            enabled: None,
        };
        let kept = dir.path().join("kept.toml");
        let text = "[hooks.state.\"deck:stop:0:0\"]\ntrusted_hash = \"sha256:stop\"\n";
        std::fs::write(&kept, text).unwrap();
        let link = home.join(CONFIG_TOML);
        crate::project_resolve::folder_links::link_file(&kept, &link);

        let refused = untrust_listed(&home, &[entry], DeckCommandMatch::Program(&deck));
        let error = refused.unwrap_err().to_string();
        assert!(error.contains("is a symlink (left unchanged)"), "{error}");
        assert!(link.is_symlink());
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), text);
    }

    /// Issue #730, the uninstall half: `hooks uninstall --agent codex` must take
    /// the deck's command out of a rule object the user shares with it without
    /// taking the user's handler too. Ownership here stays WIDE (any deck
    /// install's command, by signature) — an uninstall's job is to remove the
    /// deck's rules wholesale — and only the granularity changes.
    #[test]
    fn uninstall_keeps_a_users_sibling_handler_in_a_shared_rule() {
        let dir = tempfile::tempdir().expect("codex home tempdir");
        install_to(dir.path(), "/abs/dot-agent-deck").expect("install");
        // Move the user's handler INTO the deck's own rule object, which is what
        // a user editing `hooks.json` by hand naturally produces.
        let path = dir.path().join("hooks.json");
        let mut root: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        root["hooks"]["PreToolUse"][0]["hooks"]
            .as_array_mut()
            .expect("deck rule handlers")
            .push(json!({ "type": "command", "command": "/usr/local/bin/my-critical-audit.sh" }));
        std::fs::write(&path, serde_json::to_string_pretty(&root).unwrap()).unwrap();

        uninstall_from(dir.path()).expect("uninstall");

        let root: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let pre = root["hooks"]["PreToolUse"]
            .as_array()
            .expect("the shared rule's event key must survive");
        assert_eq!(pre.len(), 1, "the shared rule must survive: {pre:?}");
        assert_eq!(
            pre[0]["hooks"].as_array().map(Vec::len),
            Some(1),
            "only the deck's command may be removed: {pre:?}"
        );
        assert_eq!(
            pre[0]["hooks"][0]["command"],
            json!("/usr/local/bin/my-critical-audit.sh")
        );
    }

    /// A malformed `hooks.json` is preserved at `hooks.json.bak` — and the copy
    /// must never be made THROUGH a symlink planted at that path.
    ///
    /// The backup destination is fully predictable, and `std::fs::write` follows
    /// a symlink, so a writer able to add an entry to `~/.codex` could point
    /// `hooks.json.bak` at any file it could write and have the deck fill that
    /// file with the malformed config's bytes (#731's second half). The victim
    /// here stands for that file.
    #[cfg(unix)]
    #[test]
    fn a_malformed_config_backup_does_not_follow_a_symlink_planted_at_the_backup_path() {
        let dir = crate::test_temp::tempdir().expect("codex home tempdir");
        let victim = dir.path().join("victim");
        std::fs::write(&victim, b"victim bytes").expect("seed victim");

        let malformed = "{ this is not json";
        std::fs::write(dir.path().join("hooks.json"), malformed).expect("seed hooks.json");
        let backup = dir.path().join("hooks.json.bak");
        std::os::unix::fs::symlink(&victim, &backup).expect("plant symlink");

        let err = install_to(dir.path(), "/abs/dot-agent-deck")
            .expect_err("a config we cannot parse must not be rewritten");
        assert_eq!(err.kind(), ErrorKind::InvalidData);

        assert_eq!(
            std::fs::read(&victim).expect("read victim"),
            b"victim bytes",
            "the backup was written through the planted symlink and overwrote the victim"
        );
        assert!(
            std::fs::symlink_metadata(&backup)
                .expect("stat backup")
                .file_type()
                .is_symlink(),
            "something already at the backup name is left as it was (#537)"
        );
        assert!(
            !err.to_string().contains("preserved at"),
            "the planted link must not be claimed as the backup: {err}"
        );
    }

    /// The atomic publish must never widen the files it rewrites. `hooks.json`
    /// carries the deck's own hook commands, but `config.toml` is the user's
    /// real Codex config — model choice, auth references, hook-trust records and
    /// anything they hand-wrote — so a `File::create` default of 0644 (under a
    /// typical 022 umask) or 0664 (under 002) would expose it to every local
    /// account the first time the deck installed or trusted its hooks
    /// (#360, #382).
    #[cfg(unix)]
    #[test]
    fn install_and_trust_never_widen_config_permissions() {
        use std::os::unix::fs::PermissionsExt as _;

        let mode_of = |path: &Path| {
            std::fs::metadata(path)
                .unwrap_or_else(|e| panic!("stat {}: {e}", path.display()))
                .permissions()
                .mode()
                & 0o777
        };
        let restrict = |path: &Path| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                .expect("restrict fixture to 0600");
        };
        let trust = |home: &Path| {
            edit_trust_state(home, |state| {
                upsert_trust_record(state, "deck-hook", "abc123");
            })
            .expect("record trust");
        };

        // Files the deck creates itself are owner-only, not umask-dependent.
        let fresh = crate::test_temp::tempdir().expect("codex home tempdir");
        install_to(fresh.path(), "/abs/dot-agent-deck").expect("install");
        trust(fresh.path());
        assert_eq!(
            mode_of(&fresh.path().join("hooks.json")),
            0o600,
            "a deck-created hooks.json must be owner-only"
        );
        assert_eq!(
            mode_of(&fresh.path().join(CONFIG_TOML)),
            0o600,
            "a deck-created config.toml must be owner-only"
        );

        // An existing owner-only Codex home stays owner-only across install,
        // trust and uninstall — all three go through the same atomic publish.
        let existing = crate::test_temp::tempdir().expect("codex home tempdir");
        let hooks = existing.path().join("hooks.json");
        let config = existing.path().join(CONFIG_TOML);
        std::fs::write(&hooks, b"{}").unwrap();
        std::fs::write(&config, b"model = \"gpt-5\"\n").unwrap();
        restrict(&hooks);
        restrict(&config);

        install_to(existing.path(), "/abs/dot-agent-deck").expect("install");
        trust(existing.path());
        assert_eq!(
            mode_of(&hooks),
            0o600,
            "install must not widen an owner-only hooks.json"
        );
        assert_eq!(
            mode_of(&config),
            0o600,
            "recording trust must not widen an owner-only config.toml"
        );

        uninstall_from(existing.path()).expect("uninstall");
        assert_eq!(
            mode_of(&hooks),
            0o600,
            "uninstall must not widen an owner-only hooks.json"
        );

        // The user's own config bytes survive the trust edit that preserved the
        // mode, so the assertion above is not passing over a clobbered file.
        let contents = std::fs::read_to_string(&config).expect("read config.toml");
        assert!(
            contents.contains("model = \"gpt-5\""),
            "trust edit must preserve unrelated config; got {contents}"
        );
    }

    /// A stray `id: 2` message must not swallow the `hooks/list` reply — issue
    /// #1033, driven from a synthetic stream so it needs no `codex` on the box.
    ///
    /// The stream is the exact sequence the defect mishandled: the `initialize`
    /// reply, then a server→client **request** carrying `id: 2` (a `method`, no
    /// `result`, no `error` — the id comes from the server's own counter, so a
    /// collision with ours is ordinary), then the genuine reply behind it. The
    /// old arm matched on the id alone and `return`ed, so the request was handed
    /// to `parse_hooks_list`, failed its `result` check, and ended the attempt
    /// with the real listing still unread.
    #[test]
    fn a_stray_id_2_request_does_not_swallow_the_hooks_list_reply() {
        let (tx, rx) = mpsc::channel::<String>();
        for line in [
            json!({"jsonrpc": "2.0", "id": 1, "result": {"userAgent": "codex"}}),
            json!({"jsonrpc": "2.0", "method": "codex/event", "params": {}}),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "account/chatgptAuthTokens/refresh",
                "params": {"reason": "expired"}
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "result": {"data": [{
                    "cwd": "/w",
                    "warnings": [],
                    "errors": [],
                    "hooks": [{
                        "key": "/h/hooks.json:session_start:0:0",
                        "eventName": "session_start",
                        "command": "/abs/dot-agent-deck hook --agent codex",
                        "sourcePath": "/h/hooks.json",
                        "isManaged": false,
                        "enabled": true,
                        "currentHash": "abc123",
                        "trustStatus": "untrusted"
                    }]
                }]}
            }),
        ] {
            tx.send(line.to_string()).expect("queue a line");
        }
        drop(tx);

        let mut sent = Vec::new();
        let entries = read_hooks_list_reply(&rx, &mut sent, Instant::now() + HOOKS_LIST_TIMEOUT)
            .expect("the genuine hooks/list reply sits behind the stray request and must be read")
            .entries;
        assert_eq!(
            entries.len(),
            1,
            "the reply's single entry must survive a preceding stray id-2 request"
        );
        assert_eq!(entries[0].key, "/h/hooks.json:session_start:0:0");
        assert_eq!(entries[0].current_hash, "abc123");

        // Skipping the request is only half of it: an unanswered request stays
        // outstanding, which is the state a waiting server never leaves.
        let sent = String::from_utf8(sent).expect("replies are utf-8");
        assert!(
            sent.contains("-32601") && sent.contains("account/chatgptAuthTokens/refresh"),
            "the stray request must be answered, not merely stepped over; got {sent:?}"
        );
    }

    /// `trust_deck_hooks_for_within` takes its `hooks/list` wait from the
    /// caller, so a timeout too large for `Instant + Duration` must not panic: it
    /// becomes a far-future deadline, and a reply that arrives is still read.
    #[test]
    fn a_duration_max_hooks_list_timeout_does_not_panic() {
        let before = Instant::now();
        let deadline = hooks_list_deadline(Duration::MAX);
        assert!(
            deadline >= before + Duration::from_secs(365 * 24 * 60 * 60),
            "Duration::MAX must clamp to a far-future deadline, not give up at once"
        );

        let (tx, rx) = mpsc::channel::<String>();
        tx.send(
            json!({"jsonrpc": "2.0", "id": 2, "result": {"data": [{"hooks": []}]}}).to_string(),
        )
        .expect("queue a line");
        drop(tx);
        let listing = read_hooks_list_reply(&rx, &mut Vec::new(), deadline)
            .expect("a reply read under a far-future deadline must parse");
        assert!(listing.entries.is_empty());
    }

    /// The response test above must not be passing because the predicate demands
    /// a `result`: a JSON-RPC **error** reply is a response too, and skipping it
    /// would turn an immediate, named failure into a five-second timeout whose
    /// message names the wrong cause.
    #[test]
    fn an_id_2_error_reply_is_matched_rather_than_skipped() {
        let (tx, rx) = mpsc::channel::<String>();
        tx.send(
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "error": {"code": -32601, "message": "method not found"}
            })
            .to_string(),
        )
        .expect("queue a line");
        drop(tx);

        let err = read_hooks_list_reply(&rx, &mut Vec::new(), Instant::now() + HOOKS_LIST_TIMEOUT)
            .expect_err("an error reply must fail the call");
        let message = err.to_string();
        assert!(
            message.contains("hooks/list failed"),
            "an error reply must be reported as itself, not as a timeout; got {message}"
        );
    }

    /// A well-behaved server gets the reply read and **nothing written back**.
    ///
    /// The baseline for the three tests around it: issue #1033's fix adds a
    /// writer to this loop, and the case that already worked — codex answers
    /// `hooks/list` and asks nothing — must stay a pure read. Measured against
    /// codex-cli 0.149.0 on an empty, a ChatGPT-authenticated and a hooks-bearing
    /// home, and with sixteen app-servers on one home at once: every one of them
    /// answered in under 1.2s having sent no request at all.
    #[test]
    fn a_plain_reply_is_read_without_writing_anything() {
        let (tx, rx) = mpsc::channel::<String>();
        for line in [
            json!({"jsonrpc": "2.0", "id": 1, "result": {"userAgent": "codex"}}),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "result": {"data": [{"hooks": [{
                    "key": "/h/hooks.json:session_start:0:0",
                    "command": "/abs/dot-agent-deck hook --agent codex",
                    "sourcePath": "/h/hooks.json",
                    "currentHash": "abc123",
                    "trustStatus": "untrusted"
                }]}]}
            }),
        ] {
            tx.send(line.to_string()).expect("queue a line");
        }
        drop(tx);

        let mut sent = Vec::new();
        let entries = read_hooks_list_reply(&rx, &mut sent, Instant::now() + HOOKS_LIST_TIMEOUT)
            .expect("a plain reply must be read")
            .entries;
        assert_eq!(entries.len(), 1);
        assert!(
            sent.is_empty(),
            "a server that asks nothing must be written nothing; got {:?}",
            String::from_utf8_lossy(&sent)
        );
    }

    /// A NOTIFICATION must never be answered, however much it looks like a
    /// request.
    ///
    /// The one thing `decline_server_request` can get wrong in the safe
    /// direction is answering too much: JSON-RPC forbids a response to a
    /// notification, and `codex/event` — which this server emits constantly —
    /// is one. `method` is present on both kinds, so the `id` is the whole
    /// discriminator and this test is what holds it in place.
    #[test]
    fn a_notification_is_never_answered() {
        let (tx, rx) = mpsc::channel::<String>();
        for line in [
            json!({"jsonrpc": "2.0", "method": "codex/event", "params": {}}),
            json!({"jsonrpc": "2.0", "method": "remoteControl/status/changed", "id": null}),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "result": {"data": [{"hooks": [{
                    "key": "/h/hooks.json:stop:0:0",
                    "command": "/abs/dot-agent-deck hook --agent codex",
                    "sourcePath": "/h/hooks.json",
                    "currentHash": "def456",
                    "trustStatus": "untrusted"
                }]}]}
            }),
        ] {
            tx.send(line.to_string()).expect("queue a line");
        }
        drop(tx);

        let mut sent = Vec::new();
        read_hooks_list_reply(&rx, &mut sent, Instant::now() + HOOKS_LIST_TIMEOUT)
            .expect("the reply behind the notifications must still be read");
        assert!(
            sent.is_empty(),
            "a notification carries no id and must draw no response; got {:?}",
            String::from_utf8_lossy(&sent)
        );
    }

    /// A reply that never comes fails on the deadline and **names what arrived
    /// instead** (issue #1033).
    ///
    /// This is the regression test for the diagnosis, not only for the
    /// behaviour. The old message said `did not answer in time` and nothing
    /// else, so 912 occurrences on the operator's box established no more than
    /// one did, and the cause had to be filed as a hypothesis. The sender is
    /// held open on purpose so the loop exits by `deadline` rather than by
    /// disconnect — the path that fires in production.
    #[test]
    fn a_reply_that_never_comes_times_out_naming_what_arrived() {
        let (tx, rx) = mpsc::channel::<String>();
        tx.send(
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "account/chatgptAuthTokens/refresh",
                "params": {"reason": "expired"}
            })
            .to_string(),
        )
        .expect("queue a line");

        let mut sent = Vec::new();
        let err =
            read_hooks_list_reply(&rx, &mut sent, Instant::now() + Duration::from_millis(250))
                .expect_err("no reply must fail the call");
        drop(tx);

        assert_eq!(err.kind(), ErrorKind::TimedOut);
        let message = err.to_string();
        assert!(
            message.contains("did not answer in time")
                && message.contains("skipped 1 message(s)")
                && message.contains("request account/chatgptAuthTokens/refresh id=2"),
            "the timeout must name the message that arrived instead of the reply; got {message}"
        );
        assert!(
            String::from_utf8_lossy(&sent).contains("-32601"),
            "the request must still have been answered before the wait expired"
        );
    }

    /// A flooding peer grows neither the wait nor the message.
    ///
    /// `continue` is only safe because two things stay bounded, and the second
    /// is easy to lose: the wait is capped by `deadline`, and what the loop
    /// accumulates is capped by `SKIPPED_NAMES`. Without the second, a peer that
    /// streams notifications turns a log line into an unbounded one. The count
    /// stays exact — it is the summary that truncates.
    #[test]
    fn a_flood_of_skipped_messages_is_counted_but_not_all_named() {
        let (tx, rx) = mpsc::channel::<String>();
        let flood = SKIPPED_NAMES + 12;
        for i in 0..flood {
            tx.send(json!({"jsonrpc": "2.0", "method": format!("codex/event/{i}")}).to_string())
                .expect("queue a line");
        }

        let err = read_hooks_list_reply(
            &rx,
            &mut Vec::new(),
            Instant::now() + Duration::from_millis(250),
        )
        .expect_err("no reply must fail the call");
        drop(tx);

        let message = err.to_string();
        assert!(
            message.contains(&format!("skipped {flood} message(s)")),
            "every skip must be counted; got {message}"
        );
        assert!(
            message.contains("and 12 more"),
            "beyond SKIPPED_NAMES the rest must be counted rather than named; got {message}"
        );
        assert_eq!(
            message.matches("notification codex/event/").count(),
            SKIPPED_NAMES,
            "exactly SKIPPED_NAMES messages may be named; got {message}"
        );
    }

    /// A peer cannot choose how LONG a named description is, only that there is
    /// one (Greptile P2 on PR #1124).
    ///
    /// Capping the count alone left half a bound: `method` and `id` come off the
    /// wire, so eight descriptions of a megabyte apiece is still a megabyte of
    /// log line — written by whatever is on the other end of the pipe.
    #[test]
    fn a_huge_peer_field_is_clipped_out_of_the_description() {
        let (tx, rx) = mpsc::channel::<String>();
        let huge_method = "m".repeat(50_000);
        let huge_id = "i".repeat(50_000);
        tx.send(json!({"jsonrpc": "2.0", "method": huge_method, "id": huge_id}).to_string())
            .expect("queue a line");

        let err = read_hooks_list_reply(
            &rx,
            &mut Vec::new(),
            Instant::now() + Duration::from_millis(250),
        )
        .expect_err("no reply must fail the call");
        drop(tx);

        let message = err.to_string();
        assert!(
            message.len() < 1_000,
            "a 100 KB pair of peer fields must not reach the log; message was {} bytes",
            message.len()
        );
        assert!(
            message.contains('…'),
            "the clip must be visible rather than silent; got {message}"
        );
    }

    /// A flood of REQUESTS draws at most [`MAX_DECLINES`] replies, and an
    /// unechoable id draws none (Greptile P2 on PR #1124).
    ///
    /// `writeln!` onto the child's stdin is synchronous, so a peer that stops
    /// draining its own stdin could fill the pipe and block the loop with
    /// `deadline` unchecked — and a wedged peer is the very case this code is
    /// for. The cap is what keeps everything this call can write far inside a
    /// 64 KiB pipe buffer, so the write cannot fill it and therefore cannot
    /// block.
    #[test]
    fn a_flood_of_requests_draws_a_bounded_number_of_replies() {
        let (tx, rx) = mpsc::channel::<String>();
        for i in 0..(MAX_DECLINES + 20) {
            tx.send(json!({"jsonrpc": "2.0", "method": "server/ask", "id": i}).to_string())
                .expect("queue a line");
        }
        // An id too large to echo verbatim is not answered at all.
        tx.send(
            json!({"jsonrpc": "2.0", "method": "server/ask", "id": "x".repeat(4096)}).to_string(),
        )
        .expect("queue a line");

        // The server is gone once its lines are read, so the call ends there and
        // a loaded machine cannot end it, at a short deadline, part-way through.
        drop(tx);

        let mut sent = Vec::new();
        read_hooks_list_reply(&rx, &mut sent, Instant::now() + Duration::from_secs(60))
            .expect_err("no reply must fail the call");

        let sent = String::from_utf8(sent).expect("replies are utf-8");
        assert_eq!(
            sent.lines().count(),
            MAX_DECLINES,
            "at most MAX_DECLINES replies may be written; got {sent:?}"
        );
        assert!(
            sent.len() < 4_096,
            "everything written must stay far inside a 64 KiB pipe buffer; wrote {} bytes",
            sent.len()
        );
        assert!(
            !sent.contains(&"x".repeat(200)),
            "an id too large to echo must draw no reply at all"
        );
    }

    /// Issue #1665: a trust write publishes only the listed records whose
    /// position `hooks.json` still holds the deck's command at, since the
    /// startup listing can be seconds old when it lands.
    #[test]
    fn a_trust_write_drops_records_hooks_json_no_longer_holds() {
        let home = tempfile::tempdir().unwrap();
        let ours = "/deck hook --agent codex".to_string();
        let records = || {
            vec![
                (
                    "/h/hooks.json:pre_tool_use:0:0".to_string(),
                    "sha256:a".to_string(),
                ),
                ("/h/hooks.json:stop:0:0".to_string(), "sha256:b".to_string()),
                (
                    "/h/hooks.json:session_start:0:0".to_string(),
                    "sha256:c".to_string(),
                ),
            ]
        };
        let expected = std::slice::from_ref(&ours);

        assert!(
            records_still_installed(records(), home.path(), expected).is_empty(),
            "a hooks.json removed since the listing keeps nothing"
        );

        let rule =
            |command: &str| json!([{ "hooks": [{ "type": "command", "command": command }] }]);
        std::fs::write(
            home.path().join("hooks.json"),
            json!({ "hooks": {
                "PreToolUse": rule(&ours),
                "Stop": rule("/another-deck hook --agent codex"),
            }})
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            records_still_installed(records(), home.path(), expected),
            vec![(
                "/h/hooks.json:pre_tool_use:0:0".to_string(),
                "sha256:a".to_string()
            )],
            "only the position still holding this install's command keeps its record"
        );

        std::fs::write(home.path().join("hooks.json"), "{ not json").unwrap();
        assert_eq!(
            records_still_installed(records(), home.path(), expected),
            records(),
            "an unreadable hooks.json is no evidence, so the listing stands"
        );
    }

    /// Issue #1652: `hooks/list` is answered for the directory the deck asks
    /// about, not for wherever the deck itself was launched.
    ///
    /// The stand-in does what codex-cli 0.160.0 was measured doing: it lists
    /// for its own working directory, so it reports the deck's hook only when
    /// it was spawned in the project. The test process sits in the crate root,
    /// so a spawn that inherits the caller's directory lists nothing. It also
    /// records the request, which must name the project in `cwds`, the field
    /// 0.160.0's schema declares (it ignores the singular `cwd` this used to
    /// send).
    #[cfg(unix)]
    #[test]
    fn hooks_list_runs_in_and_asks_for_the_requested_directory() {
        use std::os::unix::fs::PermissionsExt as _;

        let fixture = crate::test_temp::tempdir().expect("codex fixture tempdir");
        let root = fixture
            .path()
            .canonicalize()
            .expect("canonicalize fixture root");
        let home = root.join("codex-home");
        let project = root.join("project");
        std::fs::create_dir_all(&home).expect("create codex home");
        std::fs::create_dir_all(&project).expect("create project");
        assert_ne!(
            std::env::current_dir().expect("test cwd"),
            project,
            "the test must call from somewhere other than the project, or it proves nothing"
        );
        let pwd_record = root.join("pwd.txt");
        let request_record = root.join("request.txt");
        let entry = json!({
            "key": format!("{}:session_start:0:0", home.join("hooks.json").display()),
            "command": "/abs/dot-agent-deck hook --agent codex",
            "sourcePath": home.join("hooks.json").display().to_string(),
            "currentHash": "abc123",
            "trustStatus": "untrusted"
        });
        let reply = |hooks: Value| {
            let group = json!({"hooks": hooks, "warnings": [], "errors": []});
            format!("{}\n", json!({"id": 2, "result": {"data": [group]}}))
        };
        // The script is a constant: every path and reply it needs sits in a
        // file beside it, found through `$0`, so nothing from the fixture's
        // location is ever spliced into shell source (Greptile on PR #1655).
        std::fs::write(root.join("project.txt"), project.display().to_string())
            .expect("write the project path for the stand-in");
        std::fs::write(root.join("listed.json"), reply(json!([entry])))
            .expect("write the listed reply");
        std::fs::write(root.join("empty.json"), reply(json!([]))).expect("write the empty reply");
        let script = "#!/bin/sh\n\
             [ \"$1\" = app-server ] || exit 2\n\
             dir=$(dirname \"$0\")\n\
             pwd -P > \"$dir/pwd.txt\"\n\
             IFS= read -r _initialize\n\
             printf '%s\\n' '{\"id\":1,\"result\":{\"userAgent\":\"stand-in\"}}'\n\
             IFS= read -r list\n\
             printf '%s\\n' \"$list\" > \"$dir/request.txt\"\n\
             if [ \"$(pwd -P)\" = \"$(cat \"$dir/project.txt\")\" ]; then\n\
             cat \"$dir/listed.json\"\n\
             else\n\
             cat \"$dir/empty.json\"\n\
             fi\n";
        let codex = root.join("codex");
        crate::test_isolation::write_script(&codex, script).expect("write codex stand-in");
        std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755))
            .expect("make codex stand-in executable");

        let listing = list_hooks_with(&codex, &home, &project, HOOKS_LIST_TIMEOUT)
            .expect("the stand-in answers hooks/list");

        let pwd = std::fs::read_to_string(&pwd_record).expect("the stand-in recorded its cwd");
        assert_eq!(
            Path::new(pwd.trim()),
            project,
            "codex app-server must run in the directory hooks/list is asked about"
        );
        let request: Value = serde_json::from_str(
            std::fs::read_to_string(&request_record)
                .expect("the stand-in recorded the request")
                .trim(),
        )
        .expect("the hooks/list request is JSON");
        assert_eq!(
            request["params"]["cwds"],
            json!([project.display().to_string()]),
            "the request must name the directory in `cwds`: {request}"
        );
        assert_eq!(
            listing.entries.len(),
            1,
            "a listing taken in the project must carry the hook listed there"
        );
    }

    /// Issue #1652: the startup trust write says when it trusted nothing.
    ///
    /// It used to log every outcome at `debug!`, so a startup that recorded no
    /// trust was invisible at the level anyone runs. A zero the startup has not
    /// already explained is a `warn!` naming the directory it listed from; a
    /// non-zero is an `info!`, as the wrapper logs it; and the `Unrecognised`
    /// zero, which `trust_deck_hooks_for` has already warned about, is not said
    /// a second time.
    #[test]
    fn a_startup_that_trusted_nothing_warns() {
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Default)]
        struct CapturedLog(Arc<Mutex<Vec<u8>>>);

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

        let cwd = Path::new("/work/startup-dir");
        let capture = |result: std::io::Result<TrustOutcome>| -> String {
            let captured = CapturedLog::default();
            let subscriber = tracing_subscriber::fmt()
                .with_writer(captured.clone())
                .with_max_level(tracing_subscriber::filter::LevelFilter::INFO)
                .with_ansi(false)
                .finish();
            let guard = crate::test_isolation::capture_tracing_on_this_thread(subscriber);
            report_startup_trust(&result, cwd);
            drop(guard);
            String::from_utf8(captured.0.lock().unwrap().clone()).expect("captured log is UTF-8")
        };

        let nothing = capture(Ok(TrustOutcome::NothingListed));
        assert!(
            nothing.contains("WARN")
                && nothing.contains("recorded no hook trust")
                && nothing.contains("/work/startup-dir"),
            "a startup that trusted nothing must warn, naming where it listed from: {nothing:?}"
        );

        let trusted = capture(Ok(TrustOutcome::Trusted {
            count: 10,
            reports_prompts: true,
            turned_off: Vec::new(),
        }));
        assert!(
            trusted.contains("INFO")
                && trusted.contains("count=10")
                && trusted.contains("recorded scoped hook trust"),
            "a startup that trusted hooks must say how many at info: {trusted:?}"
        );

        let unrecognised = capture(Ok(TrustOutcome::Unrecognised { listed: 2 }));
        assert_eq!(
            unrecognised, "",
            "the Unrecognised zero has already warned and must not warn twice"
        );

        let failed = capture(Err(io::Error::other("no codex")));
        assert!(
            failed.contains("WARN") && failed.contains("could not record scoped hook trust"),
            "a failed trust write still warns: {failed:?}"
        );
    }

    /// Scenario: an npm-style `codex.cmd` exits at once without answering and
    /// leaves a child holding its output. The wait ends at its bound, and that
    /// child is stopped with it.
    #[cfg(windows)]
    #[test]
    fn a_timed_out_hooks_list_stops_the_child_its_launcher_left_behind() {
        use crate::platform::proc::lingering_launcher::{BOUND, LingeringLauncher};
        let launcher = LingeringLauncher::new("codex", false);
        let error = list_hooks_with(&launcher.program, launcher.dir(), launcher.dir(), BOUND)
            .expect_err("the launcher never answers hooks/list");
        assert_eq!(error.kind(), ErrorKind::TimedOut, "{error}");
        launcher.assert_child_stopped();
    }
}
