// PRD #42 M8: most of this harness (PTY spawning, Unix-domain sockets, libc
// process-group signalling, mode-bit chmod) is Unix-only at the source level, so
// those items carry a per-item `#[cfg(unix)]` gate. The genuinely cross-platform
// helpers — the L1 vt100/render helpers (`nonblank_rows`, `joined_rows`), the
// synthetic-agent submodule, and the legacy lock-dir helpers (`init_test_env`,
// `race_safe_tempdir`, `lock_dir_path`) — are left ungated so the fast-tier test
// files that use them (`render_button_bar.rs`, `render_layout.rs`,
// `agent_event.rs`, `orchestration_delegate.rs`, `delegate_prompt_injection.rs`)
// compile on the `x86_64-pc-windows-msvc` build-windows CI target too. A
// wholesale module-level `#![cfg(unix)]` would drop those files' Windows
// coverage. The Windows (ConPTY + named-pipe) port of the Unix-only harness is
// tracked by #164 (M10).
//! PRD #77 — TUI testing harness (L2 slice).
//!
//! Spawns the production `dot-agent-deck` binary inside a `portable-pty`
//! PTY, parses its stdout through a `vt100` grid, and exposes a small
//! fluent surface so tests can wait on observable state without
//! sleeping. Decision 20 pins the PTY size + color env so the grid is
//! deterministic; Decisions 12 + 21 + 28 govern per-test isolation,
//! quiescence-based waits, and failure recordings.
//!
//! The Unix-only harness items carry a per-item `#[cfg(unix)]` gate (see the
//! file header) so this single crate can be shared by every L2 test under the
//! `e2e` feature while the cross-platform helpers still compile on Windows.
//!
//! **A crate, not a module** (issue #2083). Every test binary used to write
//! `mod common;`, which compiled this file and its submodules once per binary
//! and made `cargo fmt` format them once per binary. It is now the
//! `dot-agent-deck-test-harness` crate (`tests/common/Cargo.toml`), a
//! dev-dependency of the root package compiled once per build. A test file
//! links it with [`link!`], which also names it `common` there, so harness
//! paths in the tests read as they did.

#![allow(dead_code)]

/// PRD #201 M1.3: the agent-agnostic synthetic-agent harness — a scripted
/// stand-in that emits `delegate` / `work-done` / `agent-event` frames,
/// parameterized by agent identity. Shared by the fast-tier contract tests
/// (`tests/agent_event.rs`, `tests/orchestration_delegate.rs`).
pub mod synthetic_agent;

/// Issue #701: a machine-wide load reading taken over each test process's own
/// window and appended to every panic the harness's hook renders, so a failure
/// caused by a starved machine labels itself instead of looking identical to a
/// regression. The module header has the signals and what they do not prove.
pub mod load_context;

/// Issue #1516: the refusal an in-process environment write in a test makes
/// while a Tokio runtime is alive. The module header has the rule.
pub mod env_write;

pub(crate) mod recording_evidence;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dot_agent_deck::daemon_attach::{DAEMON_START_POLL_TIMEOUT, DAEMON_START_TIMEOUT_ENV};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// Decision 21: tunable harness constant for `wait_until_quiescent`.
/// 50 ms idle window — long enough that the dashboard's full repaint
/// has settled, short enough that test runtime stays bounded.
pub const QUIESCENT_IDLE_MS: u64 = 50;

/// Default ceiling on quiescence / signal waits. Tests do not pass a
/// budget — quiescence and string-signal waits are bounded internally.
///
/// **30s, raised from 10s on 2026-09-07 (issues #351, #818).** The lane-1 tier
/// intermittently stalls one arbitrary test on a `ubuntu-latest` runner: two
/// consecutive `e2e-deterministic` attempts on the SAME tree failed a
/// different test each time — `pane_input_007` at 20.9s and `inline_001` at
/// 18.3s — each waiting on a string a healthy run paints in under 2s. That is
/// issue #351's "different file each run" signature. It is not a slower
/// runner: across the 2653 tests those reports share with a local run, the
/// median CI/local per-test ratio is 0.96x, and `pane_input_007` is FASTER on a
/// healthy runner (1.54s) than locally (1.94s). A 10s ceiling sat underneath
/// both stalls; 30s rides over the two that have been measured.
///
/// A healthy run pays NOTHING for the headroom: every wait bounded by this
/// constant returns as soon as its condition holds, so only a failing wait
/// spends the budget. The cost is that a genuine break takes 30s rather than
/// 10s to surface, against a tier whose wall clock is set by one ~288s test.
/// This widens patience, not tolerance — no assertion is weakened and a real
/// regression still fails. If stalls are later measured ABOVE 30s, the next
/// lever is a nextest `retries` override (see `.config/nextest.toml`), not
/// another blind widening of this constant.
const WAIT_TIMEOUT: Duration = Duration::from_secs(30);

/// Max-lifetime cap for tests that spawn `dot-agent-deck wrap` DIRECTLY (rather
/// than through [`TuiDeck`] / `DaemonProc`, which inject their own cap), so a
/// wrapper orphaned by a SIGKILLed / timed-out / panicking test self-exits
/// instead of leaking to PID 1 forever.
///
/// This is not hypothetical: three `wrap --agent codex` stubs from this file's
/// own probes were found alive for **three days**, from a worktree that had
/// already been deleted — two of them spinning a shell `sleep 0.01` loop at
/// ~100 wakeups/second, and one holding `trap '' TERM` so no SIGTERM could
/// reach it. The wrapper honours the cap as of the same change that added this
/// constant; before that the env var was read only by `daemon serve`.
///
/// Deliberately generous (120 s) relative to these sub-10 s probes: it is a
/// leak backstop, not a test timeout, so it must never be the thing that ends a
/// legitimately slow run.
pub const WRAP_TEST_MAX_LIFETIME_SECS: &str = "120";

/// Issue #709: the base ceiling on a wait for a freshly spawned child's FIRST
/// OUTPUT, before [`load_scaled`] widens it for a contended machine.
///
/// This bounds a BOOT, not a behaviour. Nothing a test asserts is derived from
/// it — the waits it feeds return the instant their condition holds, so on an
/// idle box a `sh` stand-in satisfies them in single-digit milliseconds and this
/// number is never reached. It exists so that "the child has not been scheduled
/// yet" cannot be mistaken for "the child produced the wrong thing", which is
/// precisely what a 2 s ceiling did on a 16-core box at load average 44.
pub const CHILD_BOOT_BASE: Duration = Duration::from_secs(8);

/// Issue #701: base ceiling, before [`load_scaled`], on the whole of
/// [`TuiDeck::submit_claude_prompt`] — the typed prompt reaching the screen
/// and then Claude Code's `UserPromptSubmit` hook firing, under one deadline. On a healthy run the
/// hook lands a few seconds before `ToolStart`, and every wait here returns the
/// instant it holds, so the ceiling is paid only by a prompt that was lost.
pub const CLAUDE_PROMPT_SUBMIT_BASE: Duration = Duration::from_secs(20);

/// Issue #701: how long [`TuiDeck::submit_claude_prompt`] waits for the hook
/// after one Enter before pressing it again.
pub const CLAUDE_SUBMIT_RETRY: Duration = Duration::from_secs(3);

/// What Claude Code draws in its input box in place of text it took as a paste
/// too long to show (`[Pasted text #1]`, or `[Pasted text #1 +3 lines]`). See
/// [`TuiDeck::submit_claude_prompt`] for when a prompt ends up there.
pub const CLAUDE_PASTE_PLACEHOLDER: &str = "[Pasted text #";

/// The longest prompt [`TuiDeck::submit_claude_prompt`] types; a longer one it
/// pastes. Claude Code 2.1.296 takes any single read of more than 800
/// characters as a paste (its input handler's `key.length > 800`), so a prompt
/// no longer than this cannot be read as one, however its keystrokes are
/// batched on the way.
pub const CLAUDE_TYPED_PROMPT_MAX_CHARS: usize = 800;

/// What [`TuiDeck::submit_claude_prompt`] types after a
/// [`CLAUDE_PASTE_PLACEHOLDER`], so the model is asked, outside the paste, to
/// act on it. Starts with a space so it does not run into the placeholder.
pub const CLAUDE_PASTE_DIRECTIVE: &str = " Follow the pasted instructions.";

/// How Claude Code's input showed a prompt before
/// [`TuiDeck::submit_claude_prompt_shown`] pressed Enter on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudePromptShown {
    /// Its own text, probe through last word.
    Text,
    /// A new [`CLAUDE_PASTE_PLACEHOLDER`] in its place.
    PastePlaceholder,
}

/// Issue #709's measurement behind [`load_scaled`]: the 1-minute load average
/// per CPU, or `None` where this platform does not publish one cheaply (every
/// target but Linux and macOS). [`load_factor`] says why an unmeasurable load
/// is not treated as a maximal one.
///
/// PRD #1258 M2: this is the crate's own implementation, re-exported, not a
/// copy of it — `src/host_metrics.rs` carries the doc, including why macOS
/// joined (issue #1244). `load_context` reads `one_minute_load_average` from
/// the same place.
pub use dot_agent_deck::host_metrics::machine_load_per_cpu;
use dot_agent_deck::host_metrics::one_minute_load_average;

/// Issue #709: the largest factor [`load_scaled`] will multiply a base ceiling
/// by, and therefore the ceiling on how long a starved child is waited for.
///
/// Six rather than "whatever the load average says": the mapping from load to
/// scheduling delay is not linear and an unbounded multiplier would let a
/// runaway load average turn a genuinely hung child into a test that runs until
/// nextest's own `terminate-after` kill (3 x 60 s by default), which costs the
/// assertion's diagnostics — the thing every widened wait here exists to
/// preserve. At the measured failure's load (44 on 16 cores = 2.75) this yields
/// 22 s against the 2 s that failed; the cap only binds past 6.0.
pub(crate) const MAX_LOAD_FACTOR: f64 = 6.0;

/// Issue #709: widen a wait ceiling in proportion to how contended the machine
/// is, so a fast box still fails fast and a loaded one still passes.
///
/// Where the load cannot be measured at all — every target but Linux and macOS —
/// the base is returned unscaled rather than at the maximum multiplier. [`load_factor`]
/// carries that reasoning and the measurement behind it.
///
/// **Contention is the load average OR an I/O / memory stall, whichever is
/// worse** — see [`stall_factor`]. The load average alone missed the starvation
/// that failed `delegate_012` with an empty snapshot: 15 on 16 CPUs is a factor
/// of 1.0, while `/proc/pressure/io` reported `full` for 68% of the window.
///
/// Apply this ONLY to a ceiling on something that must HAPPEN, never to a
/// negative window in which something must NOT happen: the waits it feeds return
/// the moment their condition holds, so a wider ceiling is free on the happy
/// path and is paid only where the alternative was a wrong verdict. A negative
/// window is the opposite — it is always paid in full, and its length is part of
/// what the test asserts.
///
/// PRD #1631's broad `cargo test-e2e` run met the same gap: thirteen tests
/// failed with `io full` at 52-79% of their windows, and a reading on the same
/// box afterwards showed a 1-minute load of 16.8 on 16 CPUs (a factor of 1.05)
/// beside `io full avg10=60.5` (a factor of 2.5). `version_001`'s isolated rerun
/// logged `io-full=71.9%` at a load of 11.2 on 16 CPUs — a factor of exactly
/// 1.0 from the load average. Both readings share [`MAX_LOAD_FACTOR`]'s cap.
pub fn load_scaled(base: Duration) -> Duration {
    base.mul_f64(contention_factor(
        machine_load_per_cpu(),
        load_context::full_stall_share(),
    ))
}

/// The factor [`load_scaled`] applies: the larger of [`load_factor`] and
/// [`stall_factor`], so each source can only widen a ceiling the other left
/// alone and the cap binds on both.
pub(crate) fn contention_factor(load_per_cpu: Option<f64>, stall_share: Option<f64>) -> f64 {
    load_factor(load_per_cpu).max(stall_factor(stall_share))
}

/// The factor an I/O or memory stall widens a ceiling by: `1 / (1 - share)`,
/// clamped to `1.0..=`[`MAX_LOAD_FACTOR`].
///
/// `share` is the fraction of recent time during which NOTHING runnable made
/// progress (PSI `full`), so a child that needs a fixed amount of progress gets
/// it at roughly `1 - share` of the idle rate, and needs `1 / (1 - share)` of
/// the idle time. At `delegate_012`'s measured 68% that is ~3.1, turning the
/// 8 s [`CHILD_BOOT_BASE`] that expired into ~25 s; at 83% or more the cap
/// binds. Unmeasurable (`None`, non-finite) is 1.0 for [`load_factor`]'s reason.
pub(crate) fn stall_factor(stall_share: Option<f64>) -> f64 {
    match stall_share {
        Some(share) if share.is_finite() => {
            let progress = (1.0 - share.clamp(0.0, 1.0)).max(1.0 / MAX_LOAD_FACTOR);
            (1.0 / progress).clamp(1.0, MAX_LOAD_FACTOR)
        }
        _ => 1.0,
    }
}

/// The factor [`load_scaled`] multiplies its base by, split out from it so the
/// unmeasurable branch is testable on Linux and macOS — where
/// [`machine_load_per_cpu`] does not return `None` in practice, and so where the
/// interesting case is otherwise unreachable.
///
/// **An UNMEASURABLE load yields 1.0, not [`MAX_LOAD_FACTOR`].** This function
/// widens a ceiling in proportion to *measured* contention; `None` is the
/// absence of a measurement, not evidence of a loaded machine, so the honest
/// answer is to leave the base alone. Treating it as maximal contention — which
/// is what an earlier `unwrap_or(MAX_LOAD_FACTOR)` here did — multiplied every
/// `load_scaled` wait by 6 on **every** macOS and Windows run, idle or not,
/// because `machine_load_per_cpu` was Linux-only by construction then. That is the
/// largest possible error rather than a safe default: the true factor on an idle
/// box is exactly 1.0.
///
/// The cost was never on the happy path — these waits return the instant their
/// condition holds — but it was real on the FAILING path, which is the path that
/// matters, because a widened ceiling is paid in full there. It made a genuine
/// fast-tier failure take 48s instead of 8s to report on macOS, and the 6x was
/// never measured to be needed there: issue #709's starvation was measured on a
/// 16-core **Linux** box at load average 44, where the measurement works and the
/// scaling still applies. `build-macos` runs `cargo nextest run --workspace`, so
/// this was being paid on every macOS CI run. (Windows never was — the fast-tier
/// callers are all `cfg(unix)`.)
///
/// Reverting the fallback cannot regress macOS relative to its own history. The
/// waits #709 converted were flat, unscaled ceilings before it, on every
/// platform including macOS, and every base here is at least as generous as the
/// number it replaced: [`CHILD_BOOT_BASE`] is 8s against the `from_secs(2)` and
/// `from_secs(5)` deadlines it took over — 1.6-4x — and the one sub-second base,
/// `delegate_prompt_injection`'s 1200 ms `POINTER_DELIVERY_SLACK`, is unchanged
/// from the value that was inlined before it. So an unscaled macOS run is the
/// pre-#709 configuration or better, and that configuration was green.
///
/// A non-finite input is likewise unmeasurable and yields 1.0, so this is total
/// and no caller can hand [`Duration::mul_f64`] a `NaN` to panic on.
pub(crate) fn load_factor(load_per_cpu: Option<f64>) -> f64 {
    match load_per_cpu {
        Some(load) if load.is_finite() => load.clamp(1.0, MAX_LOAD_FACTOR),
        _ => 1.0,
    }
}

/// Issue #709: [`load_scaled`] applied to [`CHILD_BOOT_BASE`] — the ceiling a
/// fast-tier test gives a freshly spawned child to produce its first byte.
pub fn child_boot_budget() -> Duration {
    load_scaled(CHILD_BOOT_BASE)
}

/// Issue #1148: the base ceiling on a wait for a freshly `tokio::spawn`ed
/// daemon task to reach its FIRST OBSERVABLE STEP, before [`load_scaled`]
/// widens it for a contended machine.
///
/// A DIFFERENT quantity from [`CHILD_BOOT_BASE`], which is why it is a separate
/// constant rather than a second caller of that one. A child boot is a `fork` +
/// `execve` + the child's own first write; this is a task that is already
/// queued on the runtime getting its turn and running a few hundred
/// microseconds of synchronous work. The two are the same order of magnitude
/// for the same reason — under contention the dominant term in both is the
/// scheduler, not the work — and both are load-scaled for that reason, but a
/// wait on one is not a wait on the other and naming them alike is how
/// `delegate/034` came to bound a dispatch task's start on a constant
/// documented as "a freshly spawned child's first byte" (issue #1148).
///
/// 8 s is deliberately far more than the ~0.3 ms this is ever measured at,
/// because the cost is paid only on the failure path and the failure this
/// bounds is "the task never got going at all" — a verdict worth being sure of.
/// Every caller returns the instant its condition holds, so an idle box pays
/// nothing for the headroom.
pub const DAEMON_TASK_START_BASE: Duration = Duration::from_secs(8);

/// Issue #1148: [`load_scaled`] applied to [`DAEMON_TASK_START_BASE`] — the
/// ceiling a fast-tier test gives a freshly `tokio::spawn`ed daemon task to
/// reach its first observable step.
#[allow(dead_code)]
pub fn daemon_task_start_budget() -> Duration {
    load_scaled(DAEMON_TASK_START_BASE)
}

/// PRD #1258: the most [`daemon_start_timeout_for_launch`] hands the deck. It
/// sits under [`WAIT_TIMEOUT`], the fixed ceiling on the first wait every
/// launching test makes, so a daemon that never binds still has its deck print
/// `daemon failed to start within …` onto the screen before that wait expires;
/// a bound past it would trade that message for an empty grid and buy nothing,
/// because the test's wait has already given up.
pub(crate) const DAEMON_START_HARNESS_CEILING: Duration =
    WAIT_TIMEOUT.saturating_sub(Duration::from_secs(5));

/// PRD #1258: the lazy-spawn start bound a launched deck is given through
/// [`DAEMON_START_TIMEOUT_ENV`] — the binary's own default
/// ([`DAEMON_START_POLL_TIMEOUT`], 15 s) widened by [`load_scaled`], up to
/// [`DAEMON_START_HARNESS_CEILING`]. Measured cause: `dashboard/host-metrics/004`
/// went red on a starved box (io stalled ~70% of the window) with the deck's
/// fixed 15 s expiring while its debug daemon was still starting. Only an `e2e`
/// build of the deck reads the variable, and it never goes below the default.
pub fn daemon_start_timeout_for_launch() -> Duration {
    load_scaled(DAEMON_START_POLL_TIMEOUT).min(DAEMON_START_HARNESS_CEILING)
}

/// Issue #709: how long after a child stops being live its output is still
/// waited for, so a stand-in that printed and then died is not reported as one
/// that printed nothing.
///
/// The bytes a child writes on its way out reach the snapshot through the
/// detached `pump_reader` OS thread, which is not synchronised with the exit
/// bookkeeping `agent_is_live` reads — so "no longer live" is a reason to stop
/// waiting for MORE output, never a reason to trust the snapshot in hand.
const POST_EXIT_DRAIN: Duration = Duration::from_millis(250);

/// Issue #709: wait for a FRESHLY SPAWNED child's FIRST OUTPUT, returning the
/// snapshot either way so the caller still asserts on (and prints) it.
///
/// The three fast-tier waits this replaces were already condition-driven — they
/// returned the instant the needle landed — and still failed on a 16-core box at
/// load average 44, because their ceiling was a flat 2 s or 5 s sized for an idle
/// machine. The child had not been scheduled at all, so the assertion underneath
/// reported an EMPTY snapshot and read exactly like a delivery defect. Both ends
/// of that are fixed here, and neither weakens what the caller asserts:
///
/// * the ceiling is [`child_boot_budget`], scaled by how contended the machine
///   actually is, so an idle box keeps its prompt failure and a loaded one buys
///   patience it alone pays for; and
/// * the wait ends early once the child is no longer live, so the failure a
///   generous ceiling might otherwise have slowed — a stand-in that DIED rather
///   than printed — still fails about as fast as it did against 2 s.
///
/// **The ceiling is re-read while waiting, and can only move later.** Sizing it
/// once at the start missed a stall that began mid-wait, and the load average
/// missed an I/O stall altogether: `delegate_012` reported an empty snapshot
/// after the flat 8 s at load 15 on 16 CPUs, with `io full` at 68% of its
/// window. Each poll re-takes [`child_boot_budget`] from the wait's start and
/// keeps the later deadline, so a stall that develops extends it while one that
/// clears never shortens it, and it stays bounded by [`CHILD_BOOT_BASE`] x
/// [`MAX_LOAD_FACTOR`].
///
/// Use it only for the boot leg. A wait on a BEHAVIOUR the daemon must perform
/// belongs on that behaviour's own budget, and a negative window in which
/// something must not happen must not be widened at all — its length is part of
/// what the test asserts.
#[allow(dead_code)]
pub async fn wait_for_child_first_output(
    registry: &dot_agent_deck::agent_pty::AgentPtyRegistry,
    agent_id: &str,
    needle: &[u8],
) -> Vec<u8> {
    let started = tokio::time::Instant::now();
    let mut deadline = started + child_boot_budget();
    let mut drain_deadline: Option<tokio::time::Instant> = None;
    loop {
        let snapshot = registry.snapshot(agent_id).unwrap_or_default();
        if snapshot.windows(needle.len()).any(|w| w == needle) {
            return snapshot;
        }
        deadline = deadline.max(started + child_boot_budget());
        let now = tokio::time::Instant::now();
        if now >= deadline || drain_deadline.is_some_and(|drained| now >= drained) {
            return snapshot;
        }
        if drain_deadline.is_none() && !registry.agent_is_live(agent_id) {
            drain_deadline = Some(now + POST_EXIT_DRAIN);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Decision 20: pinned PTY dimensions for the deck. Resize tests
/// override via `TuiDeck::resize`.
const DEFAULT_COLS: u16 = 120;
const DEFAULT_ROWS: u16 = 40;

/// One byte-stream chunk recorded for the asciinema cast on failure
/// (Decision 28). Time is seconds since session start; data is the
/// raw bytes off the PTY master, which is what asciinema-format
/// `agg` and `asciinema play` expect.
#[derive(Debug, Clone)]
pub(crate) struct CastEvent {
    pub(crate) offset_secs: f64,
    pub(crate) data: Vec<u8>,
}

/// Optional pre-staged saved-session entry — when set, the harness
/// generates a `session.toml` under the per-test tempdir and passes
/// `--continue` so the deck auto-opens one pane running this command
/// at launch. Used by chain-smoke tests to drive real agents
/// (PRD #77 Decision 8) without user keystrokes.
#[derive(Debug, Clone)]
struct ContinueSession {
    pane_name: String,
    command: String,
}

/// Which agent's credential set the test wants imported from the
/// host HOME into the per-test tempdir HOME. M3.1 auditor Nit 1 —
/// the M2.1 N3 attribution was misleading: M2.1 banned symlinks in
/// the fixture-copy path, and M3.1 carries that ban forward into
/// the credential-copy path with a hard refuse (source symlink ->
/// Err) and atomic 0o600 creation on the destination (S2 + S3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CredentialImport {
    ClaudeCode,
    OpenCode,
    Codex,
    Devin,
    Pi,
}

/// What a deck's credential imports seeded into its test HOME
/// ([`DeckCredentials::import`]).
#[derive(Debug, Default)]
pub(crate) struct DeckCredentials {
    /// The values the deck's recordings must redact.
    pub(crate) redactions: Vec<String>,
    /// PRD #2662: the long-lived Claude token this deck's Claude import
    /// authorised its run by ([`ClaudeLogin::token`]), and `None` for a deck
    /// with no Claude import. It is held per deck, not per process, so a deck
    /// without a Claude import of its own is not handed another deck's.
    pub(crate) claude_token: Option<String>,
}

impl DeckCredentials {
    /// Run each of `imports` into the test HOME `home`.
    pub(crate) fn import(imports: &[CredentialImport], home: &Path) -> Result<Self, String> {
        let mut imported = DeckCredentials::default();
        for kind in imports {
            match kind {
                // Issue #502/#785, PR #805 audit blocker 2: the Claude importer
                // now returns redactions like the other three. It used to
                // return none, on the ground that the credential set is "never
                // rendered" — a convention, not a structural property, and the
                // route most real-agent tests take. The run's credential source is
                // recorded in `CLAUDE_OAUTH_SEEDED` for the launch's
                // `seed_claude_project_trust` rather than threaded through every
                // builder field.
                CredentialImport::ClaudeCode => {
                    let login = import_claude_login(home).map_err(|e| e.to_string())?;
                    imported.redactions.extend(login.redactions);
                    imported.claude_token = login.token;
                }
                CredentialImport::OpenCode => {
                    imported
                        .redactions
                        .extend(import_opencode_credentials(home).map_err(|e| e.to_string())?);
                }
                // Issue #502/#785 audit S2: the Codex importer now returns
                // redactions like the OpenCode and Devin ones. It used to
                // return none at all — and since a key-only host provisions
                // `~/.codex/auth.json` FROM the raw OPENAI_API_KEY, and this
                // importer copies those bytes into every isolated Codex HOME,
                // anything that rendered codex's auth state put the raw key
                // into `final-grid.*` and `full-stream.cast` unredacted.
                CredentialImport::Codex => {
                    imported
                        .redactions
                        .extend(import_codex_credentials(home).map_err(|e| e.to_string())?);
                }
                CredentialImport::Devin => {
                    imported
                        .redactions
                        .extend(import_devin_credentials(home).map_err(|e| e.to_string())?);
                }
                CredentialImport::Pi => {
                    imported.redactions.extend(
                        import_pi_credentials(&home.join(".pi").join("agent"))
                            .map_err(|e| e.to_string())?,
                    );
                }
            }
        }
        Ok(imported)
    }

    /// The variables these imports add to the deck's environment: the
    /// long-lived Claude token, by the variable Claude Code reads it from,
    /// when the Claude import authorised the run by it. A run on a copied
    /// login is not also handed a second credential to choose between.
    pub(crate) fn env(&self) -> Option<(&'static str, &str)> {
        self.claude_token
            .as_deref()
            .map(|token| (CLAUDE_OAUTH_TOKEN_ENV, token))
    }
}

/// Builder for [`TuiDeck`]. Use the test surface
/// [`TuiDeck::builder`].
pub struct TuiDeckBuilder {
    cols: u16,
    rows: u16,
    extra_env: Vec<(String, String)>,
    suppress_endpoint_overrides: bool,
    continue_session: Option<ContinueSession>,
    credential_imports: Vec<CredentialImport>,
    keybindings_toml: Option<String>,
    claude_trust_paths: Vec<String>,
    claude_trust_workdir: bool,
    suppress_success_recording: bool,
    suppress_agent_credentials: bool,
    launch_subdir: Option<PathBuf>,
    launch_cargo_artifact: bool,
    keep_startup_hook_install: bool,
    skip_trust_preapproval: bool,
    trusted_projects: Vec<PathBuf>,
    #[cfg(unix)]
    cluster_daemon: bool,
}

impl TuiDeckBuilder {
    /// PRD #2662: start `daemon serve --cluster` at this deck's sockets before
    /// the TUI, which then attaches to it instead of starting a daemon of its
    /// own, as a TUI does to a deck installed in a cluster. A `with_env` names
    /// the directory that stands in for the pod's mounts.
    #[cfg(unix)]
    #[allow(dead_code)]
    pub fn with_cluster_daemon(mut self) -> Self {
        self.cluster_daemon = true;
        self
    }

    /// Override an environment variable for the spawned binary. Tests
    /// use this when their behaviour-under-test demands a different
    /// value than Decision 20's pinned default (e.g. `NO_COLOR=1`).
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_env.push((key.into(), value.into()));
        self
    }

    /// Omit the harness's default `DOT_AGENT_DECK_SOCKET` and
    /// `DOT_AGENT_DECK_ATTACH_SOCKET` injection so a test can exercise
    /// production endpoint resolution. A later [`Self::with_env`] can still
    /// add either variable. The ordinary harness-local paths returned by the
    /// deck's socket accessors do not describe a launch using this option;
    /// callers must assert against the endpoint paths their scenario supplies.
    pub fn without_endpoint_overrides(mut self) -> Self {
        self.suppress_endpoint_overrides = true;
        self
    }

    /// Issue #1077: ask this deck's daemon for the pre-provenance hook-socket
    /// policy, because this test stands in for a pane's agent.
    ///
    /// The daemon now mints a per-spawn hook capability token, injects it into
    /// each pane's own environment, and requires every `DaemonMessage` naming
    /// that pane to present it. The long-standing harness pattern — running the
    /// real `dot-agent-deck` CLI **from the test process** with only
    /// `DOT_AGENT_DECK_PANE_ID` and the socket path — is, by construction,
    /// exactly the forgery the gate refuses: the test process is not the pane
    /// and has no way to read the token the daemon put in the pane's
    /// environment. That is the mechanism working, not a bug in it.
    ///
    /// So a test that impersonates a pane says so here, in one place, rather
    /// than faking a provenance it does not have. The two things this costs are
    /// covered elsewhere and deliberately: the gate's decision matrix by
    /// `crate::hook_provenance`'s unit tests, its wiring by
    /// `crate::daemon`'s `hook_provenance_*` tests over a real socket and a real
    /// registry, and the whole chain — daemon injects the token, the real CLI
    /// forwards it out of its own environment, the daemon attests it — by
    /// `orchestration/provenance/001`, which runs under the DEFAULT policy and
    /// issues its legitimate signal from inside a real pane.
    pub fn impersonating_pane_signals(self) -> Self {
        self.with_env(
            dot_agent_deck::hook_provenance::DOT_AGENT_DECK_HOOK_PROVENANCE,
            "warn",
        )
    }

    /// Launch the deck from `subdir` *inside* the fixture instead of at the
    /// fixture root, creating it if absent. The fixture still lands at the
    /// tempdir root, so the project's `.dot-agent-deck.toml` sits one or more
    /// levels ABOVE the deck's working directory — which is the shape issue
    /// #577 is about: a deck started somewhere below its project root.
    ///
    /// Everything else is unchanged; in particular `HOME`, both sockets and
    /// the state dir still point at the per-test tempdir, so a test using this
    /// is no less isolated than one launching at the root.
    pub fn with_launch_subdir(mut self, subdir: impl Into<PathBuf>) -> Self {
        self.launch_subdir = Some(subdir.into());
        self
    }

    /// Opt out of the checkout containment every other launch gets: run the
    /// deck straight from cargo's `CARGO_BIN_EXE_…`, a path under the developer's
    /// checkout, and leave cargo's build directory on `PATH` as the test put it.
    ///
    /// For the tests whose subject IS a deck running as a cargo build artifact:
    /// the durable-path resolver refuses to pin an artifact into agent config
    /// (`hooks/install/005`), and a deck running from the contained link is not
    /// one. Nothing that can reach a real agent may use this — the guard in
    /// `orchestration/dispatch/007` refuses it in every `e2e-live` file — because
    /// the deck spells its own path into agent text ([`contained_deck_binary`]).
    pub fn launching_the_cargo_artifact(mut self) -> Self {
        self.launch_cargo_artifact = true;
        self
    }

    /// Opt out of [`preinstall_deck_hooks`]: launch into a HOME whose agent
    /// hooks the TUI's own startup install has to write, for the tests whose
    /// subject is that install. A test that passes its own `HOME` or
    /// `XDG_CONFIG_HOME` through [`Self::with_env`] is opted out already.
    pub fn keeping_the_startup_hook_install(mut self) -> Self {
        self.keep_startup_hook_install = true;
        self
    }

    /// PRD #1885: opt out of the default pre-approval, so the fixture's
    /// orchestrations start unapproved, exactly as a user's never-approved
    /// project does. For the `config-trust/*` tests, whose subject is the gate.
    pub fn without_trust_preapproval(mut self) -> Self {
        self.skip_trust_preapproval = true;
        self
    }

    /// PRD #1885: also approve the project at `dir` at launch, through the
    /// same real `trust approve --yes` as the fixture's own pre-approval —
    /// for a test whose orchestration lives outside the fixture (a session
    /// restore's project dir).
    pub fn trusting_project(mut self, dir: impl Into<PathBuf>) -> Self {
        self.trusted_projects.push(dir.into());
        self
    }

    /// Override the initial PTY size. Resize tests do this when the
    /// behaviour under test depends on a non-default geometry.
    pub fn with_pty_size(mut self, cols: u16, rows: u16) -> Self {
        self.cols = cols;
        self.rows = rows;
        self
    }

    /// Stage a `session.toml` in the per-test tempdir and pass
    /// `--continue` on launch so the deck auto-opens one pane running
    /// `command` against the tempdir as its working directory.
    /// Used by chain-smoke tests to drive a real agent CLI without
    /// keystrokes.
    pub fn with_continue_session(
        mut self,
        pane_name: impl Into<String>,
        command: impl Into<String>,
    ) -> Self {
        self.continue_session = Some(ContinueSession {
            pane_name: pane_name.into(),
            command: command.into(),
        });
        self
    }

    /// Import the host user's Claude Code credentials + settings into
    /// the per-test tempdir HOME so a spawned `claude` CLI can
    /// authenticate. Hook entries in the imported `settings.json` are
    /// stripped — the deck installs its own hooks pointing at the
    /// per-test paths. The destination credential file is created
    /// atomically with mode 0o600 (M3.1 auditor S2) and the source
    /// path is refused if it's a symlink (M3.1 auditor S3).
    ///
    /// The actual copy happens at launch time. Missing or
    /// unreadable credentials surface through
    /// [`try_launch_with_fixture`](Self::try_launch_with_fixture)
    /// as `Err(reason)`; the convenience
    /// [`launch_with_fixture`](Self::launch_with_fixture) panics
    /// instead. Pair with [`check_claude_available`] and
    /// [`skip_unless!`] to convert that into a clean
    /// Decision-26 runtime skip.
    pub fn with_imported_claude_credentials(mut self) -> Self {
        self.credential_imports.push(CredentialImport::ClaudeCode);
        self
    }

    /// Same shape as [`with_imported_claude_credentials`] but for OpenCode.
    /// Only `auth.json` is imported; the harness writes a minimal isolated
    /// `opencode.json` and never copies host plugins, MCP commands, providers,
    /// or other user configuration into a recorded real-agent run.
    pub fn with_imported_opencode_credentials(mut self) -> Self {
        self.credential_imports.push(CredentialImport::OpenCode);
        // Issue #2044: OpenCode 1.x (measured on 1.18.35) npm-installs its
        // plugin SDK into a config dir whose tui.json lists a plugin (the
        // deck's) before it draws the composer, which in this fresh HOME is a
        // registry download. The deck's plugins import only Node builtins, and
        // with npm offline the install fails at once and OpenCode carries on.
        // OpenCode 2.2.5 runs no such install for the deck's plugins: it loads
        // local-path plugins straight from disk and reaches npm only for a
        // package-name plugin, which this harness never configures.
        self.with_env("npm_config_offline", "true")
    }

    /// Import the host user's Codex `auth.json` into the isolated per-test HOME
    /// and trust the fixture working directory in Codex's project config. Pair
    /// with [`check_codex_available`] so missing or rejected credentials cleanly
    /// skip a real-Codex test instead of failing during TUI launch.
    pub fn with_imported_codex_credentials(mut self) -> Self {
        self.credential_imports.push(CredentialImport::Codex);
        self
    }

    /// Seed Pi's credential for [`pi_test_model`]'s provider into the isolated
    /// per-test HOME's `.pi/agent` ([`import_pi_credentials`]), where a pane's
    /// `pi` — and a test that sets `PI_CODING_AGENT_DIR` to that directory —
    /// reads it. When the provider authenticates through an environment
    /// variable instead ([`PiTestModel::env_key`]), that variable is forwarded.
    /// Pair with [`check_pi_available`].
    pub fn with_imported_pi_credentials(mut self) -> Self {
        self.credential_imports.push(CredentialImport::Pi);
        if let Some((key, value)) = pi_env_key() {
            self = self.with_env(key, value);
        }
        self
    }

    /// Import the host user's Devin credentials into the isolated per-test HOME
    /// and seed a config that runs unattended (setup wizard skipped, workspace
    /// trust waived). Pair with [`check_devin_available`] so a host without
    /// Devin skips cleanly instead of failing during TUI launch.
    pub fn with_imported_devin_credentials(mut self) -> Self {
        self.credential_imports.push(CredentialImport::Devin);
        self
    }

    /// Pre-trust `path` for a daemon-spawned interactive `claude`, so it clears
    /// BOTH first-run gates with no human keystroke: the global onboarding gate
    /// (`hasCompletedOnboarding`) and the per-folder trust gate
    /// (`projects.<path>.hasTrustDialogAccepted`). At launch a `~/.claude.json`
    /// is written into the per-test HOME (the same HOME the daemon — and every
    /// agent it spawns — inherits): it starts from the host's `~/.claude.json`
    /// (preserving `oauthAccount` + `hasCompletedOnboarding` so the global
    /// onboarding flow is skipped) and marks each `path` as a trusted project.
    ///
    /// In production a dispatched agent runs in the user's already-trusted repo,
    /// so the trust dialog never appears; a fresh worktree cwd would otherwise
    /// trip it and swallow the daemon-injected prompt. `path` must be the EXACT
    /// cwd string the spawned agent runs in.
    /// Call once per trusted folder. Ported from
    /// `e2e_delegate_work_done_chain.rs::prepare_claude_home`.
    pub fn with_claude_project_trust(mut self, path: impl Into<String>) -> Self {
        self.claude_trust_paths.push(path.into());
        self
    }

    /// Like [`with_claude_project_trust`](Self::with_claude_project_trust) but
    /// for the per-test WORK DIR — the copied-fixture root the deck runs in and
    /// the cwd of a `with_continue_session` pane. That path is the harness's
    /// tempdir, minted inside `launch`, so a caller cannot name it in advance;
    /// this flag defers the seeding until it exists. Both the raw and the
    /// canonicalized form are trusted, because the agent's own `cwd` may come
    /// back symlink-resolved and the trust key is matched verbatim.
    ///
    /// Composes with a later [`seed_claude_trust_in_home`] rather than being
    /// undone by one: since PRD #220 that call merges into the HOME this wrote
    /// instead of re-basing from the host, so trusting a sibling directory
    /// after launch no longer un-trusts the work dir.
    pub fn with_claude_trust_workdir(mut self) -> Self {
        self.claude_trust_workdir = true;
        self
    }

    /// Keep this client out of the successful-run recording artifact even when
    /// `DOT_AGENT_DECK_RECORD=1`. Multi-client scenarios use one primary deck
    /// as the viewer-facing cast and secondary decks only as real control
    /// surfaces; letting every client dump under the shared test-function name
    /// would make the last drop nondeterministically overwrite the primary cast.
    pub fn without_success_recording(mut self) -> Self {
        self.suppress_success_recording = true;
        self
    }

    /// Launch with no agent credential in the deck's environment: every
    /// variable in [`AGENT_CREDENTIAL_ENV`] is removed after every other layer,
    /// `with_env` included, so the ambient `ANTHROPIC_API_KEY` [`INHERIT_PASS`]
    /// would otherwise carry across `env_clear` never reaches the deck, the
    /// daemon it lazy-spawns, or anything that daemon spawns. For a scenario
    /// that runs no real agent and so has no use for one — issue #1322's docs
    /// screenshots, whose frames are written out as HTML and PNGs. Opt-in: the
    /// default launch is unchanged.
    pub fn without_agent_credentials(mut self) -> Self {
        self.suppress_agent_credentials = true;
        self
    }

    // NOTE (PRD #201): a `with_pi_extension()` builder that pre-staged the
    // bundled Pi extension into the per-test HOME was removed. Because `TuiDeck`
    // drives the REAL binary, its lazy-spawned daemon runs the `daemon serve`
    // entry, whose daemon-startup auto-materialize writes the extension into the
    // daemon's HOME (this per-test HOME, which the pi child inherits) before pi
    // boots — so the TuiDeck pi e2es exercise that production flow directly. (The
    // in-process-daemon pi e2es bypass that entry and stage the extension
    // themselves via `orchestrator_ext::materialize`.)

    /// Stage a `keybindings.toml` in the per-test HOME's config dir
    /// (`$HOME/.config/dot-agent-deck/keybindings.toml`, mirroring the
    /// `config.toml` path resolved by `dot_agent_deck::config`) before
    /// launch, so the deck reads it during startup. `content` is written
    /// verbatim — pass malformed TOML to exercise the fallback path
    /// (PRD #40 `keybindings/fallback/*`). The file is created with the
    /// HOME-relative path so two clients in the same suite never share
    /// bindings.
    pub fn with_keybindings_toml(mut self, content: impl Into<String>) -> Self {
        self.keybindings_toml = Some(content.into());
        self
    }

    /// Launch the deck against the named fixture under
    /// `tests/fixtures/`. The fixture is copied into the per-test
    /// tempdir at launch (Decision 12); the deck's `HOME`, hook socket,
    /// and attach socket all point inside that tempdir.
    ///
    /// Panics on credential-import / setup failure. For tests that
    /// would rather surface those errors as a `Result`, call
    /// [`try_launch_with_fixture`](Self::try_launch_with_fixture).
    pub fn launch_with_fixture(self, fixture_name: &str) -> TuiDeck {
        self.try_launch_with_fixture(fixture_name)
            .unwrap_or_else(|e| panic!("launch_with_fixture failed: {e}"))
    }

    /// Fallible variant of [`launch_with_fixture`]. Returns
    /// `Err(reason)` on credential-import or other setup failures
    /// where the reason is the same user-facing string the
    /// `check_*_available()` helpers produce (per Decision 26
    /// runtime-skip wording — M3.1 reviewer Nit 3).
    pub fn try_launch_with_fixture(self, fixture_name: &str) -> Result<TuiDeck, String> {
        TuiDeck::try_launch_inner(self, fixture_name)
    }
}

/// Handle to a running deck.
pub struct TuiDeck {
    pty_master: Box<dyn MasterPty + Send>,
    /// PTY master write side, taken ONCE at construction. `MasterPty::
    /// take_writer()` is single-shot (a 2nd call errors), so `send_keys` /
    /// `send_bytes` (and `click`/`scroll`, which call it 2×/1×) must share one
    /// stored writer rather than taking a fresh one per call. Behind a `Mutex`
    /// so the write helpers can keep `&self`, and behind an `Arc` so the reader
    /// thread can share it to answer the deck's terminal-capability queries
    /// (see [`answer_terminal_queries`]).
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    parser: Arc<Mutex<vt100::Parser>>,
    last_byte_at: Arc<Mutex<Instant>>,
    cast_events: Arc<Mutex<Vec<CastEvent>>>,
    /// M4.6 P1: append-only buffer of EVERY byte the reader thread
    /// has seen since launch. `wait_for_strings_in_order` snapshots
    /// this against an index captured at call time so two status
    /// transitions rendered in the same polling window can't race
    /// the wait past one of them — the substring search runs over
    /// the rolling history, not the live vt100 grid. Bounded by
    /// total test duration (the harness's 10s wait ceiling +
    /// per-test cap) — same memory profile as `cast_events`.
    byte_history: Arc<Mutex<Vec<u8>>>,
    cast_started_at: Instant,
    reader_stop: Arc<AtomicBool>,
    reader_handle: Option<JoinHandle<()>>,
    child: Box<dyn Child + Send + Sync>,
    tempdir: tempfile::TempDir,
    home: PathBuf,
    /// HOME after builder overrides, for session metadata from the actual child.
    effective_home: PathBuf,
    hook_socket: PathBuf,
    attach_socket: PathBuf,
    /// The final attach override, exactly as the deck was launched with it.
    /// Teardown stops the daemon listening there only when that daemon was
    /// itself launched with this value ([`stop_fixture_daemon`]), and never
    /// falls back to the developer's default endpoint.
    teardown_attach_socket: Option<PathBuf>,
    fixture_path: PathBuf,
    test_name: String,
    cols: u16,
    rows: u16,
    record_on_success: bool,
    /// Save session metadata on success when the builder imported Claude auth,
    /// including an empty observation list if Claude never wrote a transcript.
    record_claude_provenance: bool,
    /// Exact secret values learned from imported auth files. Recording artifacts
    /// are scrubbed immediately before they are written so an agent or provider
    /// that echoes a credential cannot persist it in `full-stream.cast`.
    recording_redactions: Vec<String>,
    /// The lazy-spawned daemon's `<state_dir>/daemon.log`, which receives its
    /// stdout and stderr — including every `StderrNotifier` dispatch outcome
    /// (issue #692). The state dir sits inside `tempdir`, so without the dump in
    /// [`TuiDeck::dump_recordings`] a failing test deleted the one line that says
    /// why. `None` when a test's `with_env` removed the state-dir pin.
    daemon_log_path: Option<PathBuf>,
    /// The deck's tracing log (`DOT_AGENT_DECK_LOG`), which the TUI and its
    /// lazy-spawned daemon both append to (PRD #1258). The harness points it at
    /// `deck.log` in the test's own temp root so a red says where the time went;
    /// dumped beside `daemon.log`. `None` when a test's `with_env` gave it a
    /// value that selects the host's default log (`1`, an empty string).
    deck_log_path: Option<PathBuf>,
    /// The environment the deck was launched with, for
    /// [`TuiDeck::approve_project_trust`] (PRD #1885).
    launch_env: HashMap<String, String>,
}

/// Observable terminal-cell styling from the outer vt100 screen driven by the
/// real deck binary. L2 rendering tests use this to assert user-visible
/// attributes such as DIM without reaching into production UI state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridCellStyle {
    pub fgcolor: vt100::Color,
    pub bgcolor: vt100::Color,
    pub bold: bool,
    pub dim: bool,
    pub inverse: bool,
}

impl From<&vt100::Cell> for GridCellStyle {
    fn from(cell: &vt100::Cell) -> Self {
        Self {
            fgcolor: cell.fgcolor(),
            bgcolor: cell.bgcolor(),
            bold: cell.bold(),
            dim: cell.dim(),
            inverse: cell.inverse(),
        }
    }
}

/// Hardware-cursor state after the outer vt100 parser has consumed the real
/// terminal stream, including the style of the cell beneath that cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalCursorSnapshot {
    pub hidden: bool,
    pub row: u16,
    pub col: u16,
    pub cell: Option<GridCellStyle>,
}

// ---------------------------------------------------------------------------
// Fixture `git` (issue #834, extended to `tests/` by issue #1121)
// ---------------------------------------------------------------------------

/// Ambient git LOCATION variables, cleared so a fixture command's repository is
/// the one at its cwd and nothing else. Mirrors `AMBIENT_LOCATION_VARS` in
/// `src/worktree_owner.rs` and `xtask/linkage-check/src/repo_state.rs`.
pub const AMBIENT_LOCATION_VARS: [&str; 8] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
];

/// `git`, to be run from inside `dir`, with the ambient git environment
/// switched off in both of the groups `xtask/linkage-check`'s `Sandbox`
/// documents — so no fixture command can read or WRITE any repository outside
/// `sandbox_root`, including the checkout the suite is running in.
///
/// The `tests/` twin of `src/worktree_owner.rs`'s `fixture_git`, which those
/// two modules cannot share: that one is `#[cfg(test)] pub(crate)`, so it does
/// not exist in the library an integration test links against.
///
/// Two halves, and a fixture needs both.
///
/// *Location* is issue #834's: git resolves a repository from `GIT_DIR` and
/// friends in preference to the process cwd, so a bare `git` with only
/// `.current_dir(dir)` is a read or a WRITE against whatever those name. A
/// parent that sets one is routine rather than exotic — mid-`rebase --exec`,
/// a pre-commit hook, `bisect run` — and under `cargo test` the repository it
/// names can be the checkout the suite is running in. `GIT_CEILING_DIRECTORIES`
/// then bounds the upward walk at `sandbox_root`, so a fixture whose own temp
/// root happens to sit inside a repository still cannot discover its way out.
///
/// That ceiling constrains what `sandbox_root` may be, and not in the obvious
/// way — measured rather than read off the manual: a ceiling equal to the cwd
/// still permits discovery *at* that directory (`git rev-parse --git-dir`
/// answers `.git`), because the ceiling is consulted only while ascending.
/// From a SUBdirectory of that same ceiling it is fatal — `not a git
/// repository`. So `sandbox_root` must be at or above the repository root
/// `dir` resolves to; passing `dir` itself is correct exactly when `dir` IS
/// that root, which is what every call site here does.
///
/// *Configuration* keeps a developer's `~/.gitconfig` — an `includeIf`, an
/// `init.templateDir` hook, `commit.gpgsign` — out of a fixture, and supplies
/// the commit identity by environment instead. That second part is not a
/// nicety: with no identity in the environment and none in the fixture repo, a
/// `git commit` fails outright on a host that has no global one, which is every
/// CI runner and is not a developer box. Supplying it here rather than with a
/// per-repo `git config` also means a fixture never WRITES to a repository just
/// to configure one.
pub fn fixture_git(dir: &Path, sandbox_root: &Path) -> std::process::Command {
    // The one bare constructor under `tests/`, because it is the thing every
    // other call site is required to go through.
    let mut cmd = std::process::Command::new("git"); // linkage-check:allow-bare-git
    cmd.current_dir(dir);
    for var in AMBIENT_LOCATION_VARS {
        cmd.env_remove(var);
    }
    let absent = sandbox_root.join("no-such-gitconfig");
    cmd.env("GIT_CONFIG_GLOBAL", &absent)
        .env("GIT_CONFIG_SYSTEM", &absent)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", sandbox_root)
        .env("XDG_CONFIG_HOME", sandbox_root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@t.t")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@t.t")
        .env("GIT_CEILING_DIRECTORIES", sandbox_root);
    cmd
}

/// Git ignore patterns for the files a running deck writes at the root of its
/// fixture directory, where [`TuiDeck`] and [`DaemonProc`] point it: its saved
/// session, reminder states, schedules, logs and sockets, and the names it
/// gives the temporary and lock files beside them. [`commit_fixture_repo`]
/// ignores these, and commits a fixture's own `session.toml.example`. Git has
/// no pattern for a run of digits, so a temporary name's `[0-9]*` also takes
/// a `session.toml.42.notes.tmp`.
pub(crate) const DECK_FILES_IN_FIXTURE: &[&str] = &[
    "/session.toml",
    // `SavedSession::save`: `<name>.<pid>.tmp`.
    "/session.toml.[0-9]*.tmp",
    "/star-prompt-state.json",
    "/.star-prompt-state.json.lock",
    "/antigravity-notice-state.json",
    "/.antigravity-notice-state.json.lock",
    // `write_config_atomically`, which saves both reminder states:
    // `.dot-agent-deck-config.<pid>.<n>.tmp`.
    "/.dot-agent-deck-config.[0-9]*.tmp",
    "/.dot-agent-deck-config.lock",
    "/schedules.toml",
    // `schedule_cli`: `.schedules.toml.tmp.<pid>.<n>`.
    "/.schedules.toml.tmp.[0-9]*",
    "/deck.log",
    "/daemon-stderr.log",
    "/hook.sock",
    "/attach.sock",
    "/attach-agent.sock",
];

/// Give a `TuiDeck` fixture repo (`deck.workdir()`) an initial commit, so a
/// `dispatch` in it can create its sibling worktree — the harness `git init`s
/// the copied fixture but never commits, and `git worktree add` cannot branch
/// from an unborn HEAD.
///
/// Through [`fixture_git`] (issue #834); `dir` is both the fixture repo and its
/// own sandbox root, as it is the harness tempdir.
///
/// The per-test `home/` lives inside that same tempdir, and is **ignored**
/// rather than committed. An agent CLI the deck probes can be writing there
/// while this runs — a `codex` on `PATH` creates
/// `home/.codex/.tmp/plugins-clone-*` repositories — and `git add -A` then
/// fails on a half-cloned one ("does not have a commit checked out"). Ignored
/// rather than pathspec-excluded, so it cannot read as untracked dirt either.
/// This used to be three private copies of the helper, and only the one in
/// `e2e_dispatch_return.rs` had learned this; `e2e_dispatcher_mode.rs`'s
/// `dispatch_close_002` / `_003` then went red on it in a lane-2 pass on the
/// #1339 branch with 22 `claude` and 6 `codex` processes on the box.
///
/// The per-test `state/` (`DOT_AGENT_DECK_STATE_DIR`) is ignored for the same
/// reason: the deck's daemon is already running and writes there, and a report
/// store's `.pending-*.json` that is renamed away between `git add -A`'s scan
/// and its stat fails the commit ("unable to stat"). `dispatch_return_008` went
/// red on it twice in a row on `main`'s run for 982e120b.
///
/// What the harness points the deck at in `dir` itself is ignored for that
/// reason too ([`DECK_FILES_IN_FIXTURE`]): `telemetry_otlp_027` went red on a
/// `session.toml` the running TUI removed between the scan and the stat.
pub fn commit_fixture_repo(dir: &Path) {
    let run = |args: &[&str]| {
        let out = fixture_git(dir, dir)
            .args(args)
            .output()
            .expect("git available");
        assert!(out.status.success(), "git {args:?} failed: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let exclude = PathBuf::from(run(&["rev-parse", "--git-path", "info/exclude"]));
    let exclude = if exclude.is_absolute() {
        exclude
    } else {
        dir.join(exclude)
    };
    std::fs::create_dir_all(exclude.parent().expect("info/exclude has a parent"))
        .expect("create the fixture's info dir");
    let mut ignored = std::fs::read_to_string(&exclude).unwrap_or_default();
    ignored.push_str("\n/home/\n/state/\n");
    for pattern in DECK_FILES_IN_FIXTURE {
        ignored.push_str(&format!("{pattern}\n"));
    }
    std::fs::write(&exclude, ignored).expect("ignore the deck's own files");
    run(&["add", "-A"]);
    run(&["commit", "-qm", "fixture baseline"]);
}

impl TuiDeck {
    /// One-line convenience: build a default deck and launch it.
    pub fn launch_with_fixture(fixture_name: &str) -> Self {
        Self::builder().launch_with_fixture(fixture_name)
    }

    /// Start a fluent builder for non-default deck launches.
    pub fn builder() -> TuiDeckBuilder {
        // The L2 harness spawns the real binary, which lazy-spawns a daemon —
        // both inherit this process's env. `init_test_env` covers the legacy
        // tests; this covers every `TuiDeck`-driven one.
        detach_from_any_live_deck();
        TuiDeckBuilder {
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            extra_env: Vec::new(),
            suppress_endpoint_overrides: false,
            continue_session: None,
            credential_imports: Vec::new(),
            keybindings_toml: None,
            claude_trust_paths: Vec::new(),
            claude_trust_workdir: false,
            suppress_success_recording: false,
            suppress_agent_credentials: false,
            launch_subdir: None,
            launch_cargo_artifact: false,
            keep_startup_hook_install: false,
            skip_trust_preapproval: false,
            trusted_projects: Vec::new(),
            #[cfg(unix)]
            cluster_daemon: false,
        }
    }

    fn try_launch_inner(builder: TuiDeckBuilder, fixture_name: &str) -> Result<Self, String> {
        let test_name = current_test_name();
        // PR #805 audit blocker 3, and it comes before every side effect on
        // purpose: from here on the run can be killed at any instant, and
        // whatever it does not overwrite is left looking like this run's output.
        // See [`discard_previous_recording`].
        discard_previous_recording(&test_name);

        // M2.1 auditor S1 + M3.1 auditor S4: create the per-test
        // tempdir with mode 0o700 atomically. `harness_tempdir()`
        // followed by `set_permissions(0o700)` had a small umask-derived
        // 0o755 window between creation and chmod — closed here by
        // asking tempfile to apply 0o700 at creation.
        //
        // Issue #322: created *inside* `harness_temp_root()` so it is covered by
        // the process-exit cleanup and by `cargo xtask clean-e2e-tmp`. This is
        // the harness's largest tempdir by far — it holds the seeded agent HOME,
        // observed at 276 MB — so leaving it at the top of `/tmp` was what
        // actually filled a RAM-backed tmpfs.
        let tempdir = {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                tempfile::Builder::new()
                    .permissions(std::fs::Permissions::from_mode(0o700))
                    .tempdir_in(harness_temp_root())
                    .expect("create per-test tempdir")
            }
            #[cfg(not(unix))]
            {
                tempfile::Builder::new()
                    .tempdir_in(harness_temp_root())
                    .expect("create per-test tempdir")
            }
        };
        let work = tempdir.path().to_path_buf();

        // Verify the atomic-creation 0o700 mode actually stuck —
        // catches a future tempfile API rename that would silently
        // skip the permission application.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&work)
                .expect("stat tempdir")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(
                mode, 0o700,
                "tempdir mode is 0o{mode:o}, expected 0o700 (M3.1 auditor S4 — atomic creation should have stamped this)"
            );
        }

        // Decision 12: copy fixture into the tempdir, then `git init`
        // (some deck paths probe `.git`).
        let fixture_src = locate_fixture(fixture_name);
        copy_dir_recursively(&fixture_src, &work).expect("copy fixture into tempdir");
        // `git init` is a WRITE, and a bare `git` obeys an ambient `GIT_DIR`
        // ahead of `.current_dir` — so without this neutralization the harness
        // re-inits whatever repository that variable names. `work` is both the
        // fixture repo and its own sandbox root here: nothing above it belongs
        // to this test.
        let _ = fixture_git(&work, &work)
            .arg("init")
            .arg("--quiet")
            .status();

        let home = work.join("home");
        std::fs::create_dir_all(&home).expect("create per-test HOME");
        // The binary this deck runs as: the contained link (PRD #1666), unless
        // the test opted out with `launching_the_cargo_artifact`.
        let deck_binary: PathBuf = if builder.launch_cargo_artifact {
            PathBuf::from(deck_binary_path())
        } else {
            contained_deck_binary().to_path_buf()
        };
        // PRD #381: the durable-path candidate the deck's hook installers
        // resolve, pointed at the binary under test. See `seed_durable_binary`.
        #[cfg(unix)]
        seed_durable_binary(&home, &deck_binary);

        // PRD #201: the per-test HOME deliberately starts WITHOUT the bundled Pi
        // extension. Because `TuiDeck` drives the REAL binary, its lazy-spawned
        // daemon runs the `daemon serve` entry, whose daemon-startup
        // auto-materialize writes the extension into the daemon's HOME (this
        // per-test HOME, which the pi child inherits) before pi boots — so the
        // TuiDeck pi e2es exercise that production flow rather than a pre-staged
        // shortcut.

        // PRD #40: stage the keybindings config the deck reads at
        // startup. Path mirrors `config_path()` in
        // `dot_agent_deck::config` — `$HOME/.config/dot-agent-deck/` —
        // with the filename `keybindings.toml`. Written before the
        // binary spawns so the deck sees it on its first config read.
        if let Some(ref kb) = builder.keybindings_toml {
            let cfg_dir = home.join(".config").join("dot-agent-deck");
            std::fs::create_dir_all(&cfg_dir).expect("create keybindings config dir");
            std::fs::write(cfg_dir.join("keybindings.toml"), kb).expect("write keybindings.toml");
        }

        // Chain-smoke credential imports (PRD #77 Decision 8). Tests
        // pair these with `check_*_available()` + `skip_unless!`; if
        // the credentials disappeared between the precheck and here,
        // we surface a Decision-26-shaped error through `try_launch_*`
        // (M3.1 reviewer Nit 3) so the test's harness frame doesn't
        // panic mid-suite — callers can choose whether to skip or
        // bubble up.
        let imported = DeckCredentials::import(&builder.credential_imports, &home)?;
        let mut recording_redactions = imported.redactions.clone();
        // Issue #502/#785 — the API-key sink, closed the same way the OpenCode
        // and Devin ones are. Two strings, both registered whenever a key is
        // present, because `inherit_pass` now puts the key into every deck this
        // harness spawns:
        //
        //   * the KEY itself, since anything in the pane that echoes its
        //     environment renders it into the vt100 grid, and the grid is
        //     persisted as `full-stream.cast` / `final-grid.txt`;
        //   * its 20-character SUFFIX, because Claude Code's API-key approval
        //     prompt renders exactly that (see `seed_claude_project_trust`), so
        //     any run where the approval seeding is wrong or has not happened
        //     yet paints a derivative of the secret straight into the recording
        //     — and from there into nextest's captured output, which
        //     `--success-output=final` prints. Both sinks are LOCAL, because
        //     lane 2 runs on a developer's machine and nowhere in CI: what is
        //     at stake is that developer's terminal and scrollback, the `.cast`
        //     they might share, and whatever they paste onward. Nothing
        //     downstream masks anything — and a log-masking layer covers a
        //     registered secret's exact value, never a 20-character derivative
        //     of it, which is why this suffix is registered in its own right.
        //
        // Registered unconditionally rather than only on a claude import: the
        // key reaches the deck either way. A value that never appears is not
        // free — this used to say it costs one failed substring search, and the
        // matcher can instead drive repeated bounded continuation scans
        // wherever the value shares a prefix with rendered bytes. Realistic
        // artifacts stay in the hundreds of milliseconds, and a scan that
        // exhausts the per-artifact cost budget (#810) withholds the artifact.
        if let Some(key) = anthropic_api_key() {
            recording_redactions.extend(api_key_recording_redactions(&key));
        }
        normalise_redactions(&mut recording_redactions);
        // Audit S1: the same set the recordings redact also has to redact the
        // DIAGNOSTICS, because a credential rendered into the grid reaches
        // nextest's captured output through a panic long before it reaches a
        // `.cast`. Each importer registers its own values too, so this is
        // belt-and-braces for the deck-launched route rather than the only
        // registration — but it is the one that also covers the ambient key on
        // a deck whose test imports no credentials at all.
        register_diagnostic_redactions(recording_redactions.clone());

        // Pre-trust folders for a daemon-spawned interactive `claude` so it
        // clears its first-run onboarding + per-folder trust gates without a
        // human keystroke. The `~/.claude.json` lands in the SAME per-test HOME
        // the daemon (and every agent it spawns) inherits.
        let mut claude_trust_paths = builder.claude_trust_paths.clone();
        if builder.claude_trust_workdir {
            // The work dir only exists now, so `with_claude_trust_workdir`
            // could not name it. Trust the raw path AND its canonical form —
            // the agent reports its cwd symlink-resolved on some platforms and
            // the trust key is matched verbatim.
            claude_trust_paths.push(work.to_string_lossy().into_owned());
            if let Ok(canon) = std::fs::canonicalize(&work) {
                let canon = canon.to_string_lossy().into_owned();
                if !claude_trust_paths.contains(&canon) {
                    claude_trust_paths.push(canon);
                }
            }
        }
        if !claude_trust_paths.is_empty() {
            // PR #805 audit P2: the `~/.claude.json` this writes carries the
            // host `oauthAccount`, and its identity fields are redacted out of
            // the recordings as well as the diagnostics — see
            // [`claude_identity_redactions`].
            recording_redactions.extend(
                seed_claude_project_trust(&home, &claude_trust_paths).map_err(|e| e.to_string())?,
            );
            normalise_redactions(&mut recording_redactions);
        }

        // Write the saved-session file the deck auto-restores on startup
        // (PRD #89: no `--continue` flag anymore), if the test asked for one.
        // The pane runs `command` in the tempdir's working directory so the
        // agent has a real cwd to operate against (the deck's restore path
        // skips panes whose `dir` doesn't exist on disk).
        let session_toml_path = work.join("session.toml");
        if let Some(cs) = &builder.continue_session {
            write_continue_session_file(&session_toml_path, &work, &cs.pane_name, &cs.command)
                .expect("write continue session.toml");
        }

        let hook_socket = work.join("hook.sock");
        let attach_socket = work.join("attach.sock");

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: builder.rows,
                cols: builder.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("openpty");

        // Cargo sets `CARGO_BIN_EXE_<bin-name>` at integration-test
        // build time to the path of the freshly-built binary under
        // test, and `link!` registers it from the test binary (issue
        // #2083), so the harness always launches whatever the current
        // test build produced (debug vs. release matches the test's
        // profile).
        //
        // Run through `contained_deck_binary` rather than from that path
        // directly, unless the test opted out: see that function.
        let mut cmd = CommandBuilder::new(&deck_binary);
        // Default: launch at the fixture root. `with_launch_subdir` moves the
        // deck's cwd below it without moving the fixture (issue #577).
        let launch_dir = match &builder.launch_subdir {
            Some(sub) => {
                let dir = work.join(sub);
                std::fs::create_dir_all(&dir).expect("create launch subdir");
                dir
            }
            None => work.clone(),
        };
        cmd.cwd(&launch_dir);
        // PRD #89: the `--continue` flag was removed — auto-restore is now the
        // default. A staged saved session (pointed at by `DOT_AGENT_DECK_SESSION`
        // below) is restored unconditionally on launch when the daemon is empty,
        // so no flag is passed here.
        // M2.1 auditor S2: portable-pty 0.8 unconditionally env_clears
        // on Unix before applying our `cmd.env(...)` calls, but the old
        // comment claimed env_clear was avoided. Make the scrub
        // explicit so the behavior is documented in this file and not
        // dependent on an internal portable-pty detail.
        cmd.env_clear();

        // Decision 20: pinned env values. Order: portable-pty env_clear
        // above means nothing leaks from the host; we then set Decision
        // 20's pins, and finally layer the test's `with_env` overrides
        // (so a test asking for `NO_COLOR=1` still wins).
        let state_dir = work.join("state");
        // Reminder tests override these paths below. Other PTY tests get
        // dismissed scratch states, including real agents started by the form.
        let star_prompt_path = work.join("star-prompt-state.json");
        let antigravity_notice_path = work.join("antigravity-notice-state.json");
        for path in [&star_prompt_path, &antigravity_notice_path] {
            std::fs::write(path, r#"{"permanently_dismissed":true}"#)
                .expect("seed dismissed scratch reminder");
        }
        // PRD #2905: What's new is recorded as seen by a version newer than
        // any build, so the TUI reads as an older client and shows no hint,
        // even in a test whose HOME carries signs of an earlier run (a staged
        // session). The What's new tests point the override at their own file.
        let whats_new_path = work.join("whats-new-state.json");
        std::fs::write(
            &whats_new_path,
            r#"{"last_run":"999.0.0","seen_through":"999.0.0"}"#,
        )
        .expect("seed seen What's new state");
        // PRD #2974: no startup notice, whatever this release's says: it would
        // open over every test's dashboard. Its own tests turn it back on.
        let startup_notice_path = work.join("startup-notice-state.json");
        // Pin the XDG config root inside the isolated HOME. `env_clear` above
        // already drops the host's value, but an agent adapter that resolves its
        // config the XDG way (Devin does — see `devin_hooks_manage`) would then
        // fall back to `$HOME/.config` only by luck of the variable being unset.
        // Setting it explicitly makes the isolation intentional, so no test can
        // ever write hooks into the developer's real config.
        let xdg_config_home = home.join(".config");
        let pinned: &[(&str, &str)] = &[
            ("TERM", "xterm-256color"),
            ("LC_ALL", "C.UTF-8"),
            (
                "XDG_CONFIG_HOME",
                xdg_config_home.to_str().expect("XDG config path is UTF-8"),
            ),
            ("COLORTERM", "truecolor"),
            (
                "DOT_AGENT_DECK_STAR_PROMPT",
                star_prompt_path
                    .to_str()
                    .expect("star prompt path is UTF-8"),
            ),
            (
                "DOT_AGENT_DECK_ANTIGRAVITY_NOTICE",
                antigravity_notice_path
                    .to_str()
                    .expect("Antigravity notice path is UTF-8"),
            ),
            (
                "DOT_AGENT_DECK_WHATS_NEW_STATE",
                whats_new_path
                    .to_str()
                    .expect("What's new state path is UTF-8"),
            ),
            ("DOT_AGENT_DECK_STARTUP_NOTICE", "0"),
            (
                "DOT_AGENT_DECK_STARTUP_NOTICE_STATE",
                startup_notice_path
                    .to_str()
                    .expect("startup notice path is UTF-8"),
            ),
            // M2.1 auditor S3: pin SHELL so portable-pty cannot leak
            // the parent password DB entry on Unix. /bin/sh is
            // sufficient for the deck's spawn paths.
            ("SHELL", "/bin/sh"),
            ("HOME", home.to_str().expect("HOME path is UTF-8")),
            (
                "DOT_AGENT_DECK_SOCKET",
                hook_socket.to_str().expect("hook sock path is UTF-8"),
            ),
            (
                "DOT_AGENT_DECK_ATTACH_SOCKET",
                attach_socket.to_str().expect("attach sock path is UTF-8"),
            ),
            // PRD #93 lazy-spawn writes a per-user lock dir. Pin it to
            // the tempdir so concurrent tests do not race on
            // `~/.cache/dot-agent-deck/spawn.lock`.
            (
                "DOT_AGENT_DECK_STATE_DIR",
                state_dir.to_str().expect("state dir is UTF-8"),
            ),
            // Disable the idle-shutdown so the daemon does not race the
            // test by exiting after a brief detach.
            ("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS", "0"),
            ("DOT_AGENT_DECK_NATIVE_CLIPBOARD", "0"), // PRD #385: not the real clipboard
            // Leaked-daemon safety net: the deck lazy-spawns its daemon
            // DETACHED (its own session → parent is PID 1 from birth), so the
            // orphan watchdog can't be enabled here (it would fire instantly).
            // The max-lifetime backstop is the right net for a detached daemon:
            // even if a test is SIGKILL'd / panics / times out before `Drop`
            // runs, the inherited cap makes the daemon self-exit gracefully
            // within 300s instead of leaking to PID 1 for hours/days. Idle
            // shutdown stays disabled (above) for determinism.
            ("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "300"),
        ];
        // PATH is required for the deck to spawn its own daemon
        // subcommand (it shells out via `current_exe`, but lookups like
        // git still need PATH).
        //
        // ANTHROPIC_API_KEY (issue #502/#785) has to cross `env_clear` too, or
        // the credential the run was authorised on never reaches the process
        // that needs it: the deck lazy-spawns the daemon, the daemon spawns the
        // agent, and each inherits this environment. Before this, only the pi
        // tests got a key at all — by threading it through `with_env`
        // themselves — so a `check_claude_available` widened to accept a key
        // would have passed a gate the agent could not then satisfy.
        //
        // Deliberately ANTHROPIC_API_KEY alone, not "every *_API_KEY". Codex
        // reads its credential from `~/.codex/auth.json`, which
        // `import_codex_credentials` copies into the test HOME (measured: codex
        // 0.149 answers 401 from an env key alone), and `check_opencode_available`
        // only offers its env-key path for an `anthropic/…` test model for
        // exactly this reason — so no other provider variable would be used by
        // anything the deck spawns, and each one added is another secret in the
        // recorded PTY's environment for no gain.
        let mut final_env: HashMap<String, String> = HashMap::new();
        for k in INHERIT_PASS {
            if let Ok(v) = std::env::var(k) {
                final_env.insert(k.into(), v);
            }
        }
        // PRD #2662: the long-lived Claude token crosses too, when this deck's
        // own Claude import authorised its run by it: the value that import
        // read and registered for redaction, not a second read of the host.
        // It is not an `INHERIT_PASS` entry, since it may come from a file.
        if let Some((name, value)) = imported.env() {
            final_env.insert(name.into(), value.into());
        }
        for (k, v) in pinned {
            final_env.insert((*k).into(), (*v).into());
        }
        // PRD #1258: the deck's lazy-spawn start bound, load-scaled (see
        // `daemon_start_timeout_for_launch`), and a tracing log for the deck and
        // its daemon in the test's own temp root. The log sits in `work`, not in
        // the state dir: the daemon creates that directory, and the TUI opens the
        // log before any daemon exists — a missing parent would fail the open and
        // print a warning into the very PTY the test reads. Both are layered
        // under `with_env`, so a test that sets its own log keeps it.
        final_env.insert(
            DAEMON_START_TIMEOUT_ENV.into(),
            daemon_start_timeout_for_launch().as_millis().to_string(),
        );
        final_env.insert(
            "DOT_AGENT_DECK_LOG".into(),
            work.join("deck.log")
                .to_str()
                .expect("deck log path is UTF-8")
                .to_string(),
        );
        // PRD #1487: `env_clear` above drops the test runner's own signal, so
        // pin the agent-config containment contract explicitly — every config
        // writer in the deck, its daemon and their children refuses a
        // destination outside these roots. A `with_env` that moves HOME
        // elsewhere is then refused at write time rather than trusted.
        for (k, v) in config_containment_env() {
            final_env.insert(k.into(), v);
        }
        if builder.suppress_endpoint_overrides {
            final_env.remove("DOT_AGENT_DECK_SOCKET");
            final_env.remove("DOT_AGENT_DECK_ATTACH_SOCKET");
        }
        // Point the deck's saved-session reader at our staged file so
        // auto-restore picks up exactly the chain-smoke pane and
        // nothing from the developer's real session.toml.
        if builder.continue_session.is_some() {
            final_env.insert(
                "DOT_AGENT_DECK_SESSION".into(),
                session_toml_path
                    .to_str()
                    .expect("session.toml path is UTF-8")
                    .to_string(),
            );
        }
        // Decision 20: NO_COLOR and CLICOLOR_FORCE must NOT leak in.
        // We set up `final_env` from scratch, so they are absent by
        // construction — the only path back in is the test's own
        // `with_env` override (which we honour).
        for (k, v) in builder.extra_env {
            final_env.insert(k, v);
        }
        if builder.suppress_agent_credentials {
            for k in AGENT_CREDENTIAL_ENV {
                final_env.remove(k);
            }
        }
        // After the `with_env` layer, because the tests that need the branch
        // build to win `PATH` put cargo's build directory there themselves.
        if !builder.launch_cargo_artifact
            && let Some(path) = final_env.get("PATH")
        {
            let contained = contain_path(path);
            final_env.insert("PATH".into(), contained);
        }
        // PRD #2050: a real-OpenCode deck runs the binary
        // `DOT_AGENT_DECK_OPENCODE_TEST_BIN` picks; unset, this changes nothing.
        if builder
            .credential_imports
            .iter()
            .any(|import| matches!(import, CredentialImport::OpenCode))
            && let Some(path) = final_env.get("PATH")
        {
            let chosen = path_with_opencode_test_bin(path);
            final_env.insert("PATH".into(), chosen);
        }
        // PRD #91: start from the deck's hooks already installed, so the TUI's
        // startup install finds nothing to change and puts no note over the
        // button bar. See `preinstall_deck_hooks`.
        if !builder.keep_startup_hook_install
            && final_env.get("HOME").map(PathBuf::from) == Some(home.clone())
            && final_env.get("XDG_CONFIG_HOME").map(PathBuf::from) == Some(xdg_config_home.clone())
        {
            preinstall_deck_hooks(&deck_binary, &launch_dir, &final_env);
        }
        // PRD #1885: start from the fixture's orchestrations approved, as a
        // user who has approved their project once does, so a test about
        // something else never meets the trust prompt. See
        // `approve_project_trust_with`.
        if !builder.skip_trust_preapproval && work.join(".dot-agent-deck.toml").is_file() {
            preapprove_project_trust(&deck_binary, &work, &final_env);
        }
        for dir in &builder.trusted_projects {
            approve_project_trust_with(&deck_binary, dir, &final_env);
        }
        // Read AFTER the `with_env` layer, so a test that moves the state dir
        // still gets its own daemon's log dumped rather than a missing path.
        let daemon_log_path = final_env
            .get("DOT_AGENT_DECK_STATE_DIR")
            .map(|dir| PathBuf::from(dir).join("daemon.log"));
        // Kept verbatim: teardown matches the daemon's own environment against
        // this value, and a relative one names no fixture, so teardown leaves
        // it alone rather than this resolving it.
        let teardown_attach_socket = final_env
            .get("DOT_AGENT_DECK_ATTACH_SOCKET")
            .map(PathBuf::from);
        let deck_log_path = final_env
            .get("DOT_AGENT_DECK_LOG")
            .filter(|value| !value.is_empty() && *value != "1")
            .map(PathBuf::from)
            .map(|path| {
                if path.is_absolute() {
                    path
                } else {
                    launch_dir.join(path)
                }
            });
        let effective_home = final_env
            .get("HOME")
            .map(PathBuf::from)
            .map(|path| {
                if path.is_absolute() {
                    path
                } else {
                    launch_dir.join(path)
                }
            })
            .unwrap_or_else(|| home.clone());
        for (k, v) in &final_env {
            cmd.env(k, v);
        }
        #[cfg(unix)]
        if builder.cluster_daemon {
            start_cluster_daemon(&deck_binary, &launch_dir, &final_env);
        }

        let child = pair.slave.spawn_command(cmd).expect("spawn dot-agent-deck");
        drop(pair.slave);

        let parser = Arc::new(Mutex::new(dot_agent_deck::vt_grid::parser(
            builder.rows,
            builder.cols,
            0,
        )));
        let last_byte_at = Arc::new(Mutex::new(Instant::now()));
        let cast_events = Arc::new(Mutex::new(Vec::<CastEvent>::new()));
        let byte_history = Arc::new(Mutex::new(Vec::<u8>::new()));
        let reader_stop = Arc::new(AtomicBool::new(false));
        let cast_started_at = Instant::now();

        // Take the PTY write side exactly once — `take_writer()` is
        // single-shot, so the per-call `take_writer()` the write helpers used
        // before panicked on their 2nd invocation (and dropped/closed the
        // write side after the 1st). Stored for all writes, and shared with
        // the reader thread so it can answer the deck's terminal-capability
        // queries inline (PRD #227 M2, see `answer_terminal_queries`).
        //
        // Poisoning is accepted, not handled: every `lock()` on this mutex
        // `unwrap()`s, so if a `send_bytes` on the test thread panics while
        // holding it (a closed PTY write side is the realistic case), the mutex
        // is poisoned and the reader thread's next `lock().unwrap()` panics too,
        // killing the reader — capability queries stop being answered and the
        // cast loses its tail. Deliberately left alone: the blast radius is one
        // already-failing test process, and the test thread's own panic is the
        // failure the developer sees. Recovering (`lock().unwrap_or_else(|e|
        // e.into_inner())`) would keep a reader alive to write through a PTY that
        // just proved unwritable, trading a clear failure for a confusing one.
        let writer: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(
            pair.master.take_writer().expect("take PTY master writer"),
        ));

        // Reader thread: pulls bytes off the PTY master, feeds the
        // parser, updates `last_byte_at`, appends to the cast log
        // plus the byte-history buffer (M4.6 P1, for race-free
        // `wait_for_strings_in_order`), and answers the deck's
        // terminal-capability queries.
        let mut reader = pair.master.try_clone_reader().expect("clone PTY reader");
        let parser_for_reader = Arc::clone(&parser);
        let last_for_reader = Arc::clone(&last_byte_at);
        let cast_for_reader = Arc::clone(&cast_events);
        let history_for_reader = Arc::clone(&byte_history);
        let stop_for_reader = Arc::clone(&reader_stop);
        let start_for_reader = cast_started_at;
        let writer_for_reader = Arc::clone(&writer);
        let reader_handle = std::thread::Builder::new()
            .name(format!("tui-deck-reader-{test_name}"))
            .spawn(move || {
                let mut buf = [0u8; 4096];
                let mut query_scan: Vec<u8> = Vec::new();
                while !stop_for_reader.load(Ordering::Relaxed) {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let chunk = &buf[..n];
                            parser_for_reader.lock().unwrap().process(chunk);
                            *last_for_reader.lock().unwrap() = Instant::now();
                            cast_for_reader.lock().unwrap().push(CastEvent {
                                offset_secs: start_for_reader.elapsed().as_secs_f64(),
                                data: chunk.to_vec(),
                            });
                            history_for_reader.lock().unwrap().extend_from_slice(chunk);
                            answer_terminal_queries(
                                chunk,
                                &mut query_scan,
                                &mut *writer_for_reader.lock().unwrap(),
                            );
                        }
                        Err(e)
                            if e.kind() == std::io::ErrorKind::Interrupted
                                || e.kind() == std::io::ErrorKind::WouldBlock =>
                        {
                            continue;
                        }
                        Err(_) => break,
                    }
                }
            })
            .expect("spawn reader thread");

        let record_on_success = std::env::var_os("DOT_AGENT_DECK_RECORD").is_some()
            && !builder.suppress_success_recording;

        Ok(TuiDeck {
            pty_master: pair.master,
            writer,
            parser,
            last_byte_at,
            cast_events,
            byte_history,
            cast_started_at,
            reader_stop,
            reader_handle: Some(reader_handle),
            child,
            tempdir,
            home,
            effective_home,
            hook_socket,
            attach_socket,
            teardown_attach_socket,
            fixture_path: work,
            test_name,
            cols: builder.cols,
            rows: builder.rows,
            record_on_success,
            record_claude_provenance: builder
                .credential_imports
                .contains(&CredentialImport::ClaudeCode),
            recording_redactions,
            daemon_log_path,
            deck_log_path,
            launch_env: final_env,
        })
    }

    /// Resize the PTY mid-run. Exercises the SIGWINCH path covered by
    /// the resize/* catalog area.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.cols = cols;
        self.rows = rows;
        // Grid first, then the PTY, under one parser lock: the reader thread
        // cannot parse a byte between the two, so a frame the deck draws for
        // the new size never lands on the old-size grid. It used to, when the
        // deck redrew fast enough, and the deck's later frames only send the
        // cells that changed, so the misplaced ones stayed on the grid.
        let mut parser = self.parser.lock().unwrap();
        dot_agent_deck::vt_grid::set_size(parser.screen_mut(), rows, cols);
        self.pty_master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("resize PTY");
    }

    /// Resize to `first`, wait until the reader has recorded the clear-screen
    /// (`ESC [2J`) that starts the deck's redraw for a new size, then resize
    /// to `second`. ratatui clears the whole screen when it finds the size
    /// changed and then writes every cell, so the second SIGWINCH is sent
    /// while that full-frame write is likely still under way; the deck's
    /// ordinary frames, which it draws every event-loop pass, send only the
    /// changed cells and the cursor and do not clear the screen. This is
    /// a race amplifier, not a guarantee: the redraw can finish before the
    /// second resize is sent. Nor is the clear it waits for proven to be the
    /// first resize's: the reader puts a chunk on the grid before it appends
    /// that chunk to the byte history, so a clear from an earlier resize that
    /// is still between those two steps when this reads its starting offset
    /// counts too, and the second resize then goes out early. What it amplifies is the moment
    /// `resize/sigwinch/004` needs, a key sent straight after the second
    /// resize arriving in the same readiness batch as its SIGWINCH. Decision
    /// 21: the wait is a poll on the reader's byte history, here rather than
    /// in a test body.
    pub fn resize_during_redraw(&mut self, first: (u16, u16), second: (u16, u16)) {
        const CLEAR_SCREEN: &[u8] = b"\x1b[2J";
        let mut scan_from = self.byte_history.lock().unwrap().len();
        self.resize(first.0, first.1);
        let deadline = Instant::now() + WAIT_TIMEOUT;
        loop {
            {
                let hist = self.byte_history.lock().unwrap();
                if hist[scan_from..]
                    .windows(CLEAR_SCREEN.len())
                    .any(|w| w == CLEAR_SCREEN)
                {
                    break;
                }
                // Keep the last bytes, which can be the start of a clear
                // whose end the reader has not recorded yet.
                scan_from = hist
                    .len()
                    .saturating_sub(CLEAR_SCREEN.len() - 1)
                    .max(scan_from);
            }
            assert!(
                Instant::now() < deadline,
                "the deck did not start a redraw within {WAIT_TIMEOUT:?} of a resize to {}x{}",
                first.0,
                first.1
            );
            std::thread::sleep(Duration::from_micros(200));
        }
        self.resize(second.0, second.1);
    }

    /// Quiescence wait: blocks until the deck has emitted no bytes for
    /// at least [`QUIESCENT_IDLE_MS`].
    pub fn wait_until_quiescent(&self) {
        let deadline = Instant::now() + WAIT_TIMEOUT;
        let idle = Duration::from_millis(QUIESCENT_IDLE_MS);
        loop {
            let since = {
                let last = *self.last_byte_at.lock().unwrap();
                Instant::now().duration_since(last)
            };
            if since >= idle {
                return;
            }
            if Instant::now() > deadline {
                panic!(
                    "deck did not become quiescent within {WAIT_TIMEOUT:?} \
                     (idle window {QUIESCENT_IDLE_MS}ms)"
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Deterministic wait until `pred` holds for the current rendered grid
    /// (one string, rows joined by '\n'), or panic after the timeout. Unlike
    /// [`wait_until_quiescent`], this does not depend on the PTY going idle —
    /// with a live daemon event stream the deck redraws often enough that a
    /// 50 ms idle window may never occur, so quiescence is unreliable for
    /// mouse specs. Use this to wait for a specific observable outcome (e.g.
    /// a row gaining the selection marker, or a modal/form closing) after a
    /// click or keystroke.
    pub fn wait_until_grid(&self, what: &str, pred: impl Fn(&str) -> bool) {
        let deadline = Instant::now() + WAIT_TIMEOUT;
        loop {
            let grid = self.snapshot_grid();
            if pred(&grid) {
                return;
            }
            if Instant::now() > deadline {
                panic!(
                    "did not reach grid state {what:?} within {WAIT_TIMEOUT:?}.\nFinal grid:\n{grid}"
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Issue #1322: wait until `capture` returns `Some` for the outer vt100
    /// screen, and return what it returned. `capture` runs under the parser
    /// lock, so the frame it inspects is the frame it captures — a blink or a
    /// redraw cannot land between deciding the screen is ready and reading it,
    /// which [`Self::wait_until_grid`] followed by a separate read cannot
    /// promise. Panics after the harness timeout, naming `what`.
    pub fn capture_screen_when<R>(
        &self,
        what: &str,
        capture: impl Fn(&vt100::Screen) -> Option<R>,
    ) -> R {
        install_credential_redaction();
        let deadline = Instant::now() + WAIT_TIMEOUT;
        loop {
            {
                let parser = self.parser.lock().unwrap();
                if let Some(captured) = capture(parser.screen()) {
                    return captured;
                }
            }
            if Instant::now() > deadline {
                panic!(
                    "did not reach screen state {what:?} within {WAIT_TIMEOUT:?}.\nFinal grid:\n{}",
                    self.snapshot_grid()
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Wait for an observable grid state, then keep asserting that it remains
    /// visible for `hold_for`. Recording-focused E2E scenarios use this for
    /// deliberate demo beats without putting raw sleeps in test bodies.
    pub fn wait_until_grid_then_hold(
        &self,
        what: &str,
        hold_for: Duration,
        pred: impl Fn(&str) -> bool,
    ) {
        self.wait_until_grid(what, |grid| pred(grid));
        let deadline = Instant::now() + hold_for;
        loop {
            let grid = self.snapshot_grid();
            assert!(
                pred(&grid),
                "grid state {what:?} changed during its {hold_for:?} demo hold.\nFinal grid:\n{grid}"
            );
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait until `needle` is ABSENT from the rendered grid, or panic after
    /// the timeout. For asserting a modal/overlay/form closed.
    pub fn wait_for_absence(&self, needle: &str) {
        self.wait_until_grid(&format!("absence of {needle:?}"), |g| !g.contains(needle));
    }

    /// Opt-in fast wait when the test knows the screen contents it is
    /// looking for. Decision 21: use sparingly.
    pub fn wait_for_string(&self, needle: &str) {
        let deadline = Instant::now() + WAIT_TIMEOUT;
        loop {
            {
                let parser = self.parser.lock().unwrap();
                if parser.screen().contents().contains(needle) {
                    return;
                }
            }
            if Instant::now() > deadline {
                let grid = self.snapshot_grid();
                panic!(
                    "did not see {needle:?} within {WAIT_TIMEOUT:?}.\n\
                     Final grid:\n{grid}"
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait until `needle` appears anywhere in the deck's cumulative
    /// byte stream since launch — including bytes emitted *before* this
    /// call. Unlike [`wait_for_string`] (which only sees the current
    /// vt100 grid) and [`wait_for_strings_in_order`] (which only
    /// considers bytes after the call), this scans the entire rolling
    /// history from offset 0. Used to assert on transient output the
    /// deck prints before taking over the alternate screen — e.g. a
    /// startup warning written to stderr (which, on a PTY, is merged
    /// into the same byte stream as stdout) before the TUI clears the
    /// screen. The warning text scrolls out of the visible grid but
    /// stays in the byte history, so this is the only primitive that
    /// can observe it.
    pub fn wait_for_stream_string(&self, needle: &str) {
        let deadline = Instant::now() + WAIT_TIMEOUT;
        loop {
            {
                let hist = self.byte_history.lock().unwrap();
                let text = String::from_utf8_lossy(&hist);
                if text.contains(needle) {
                    return;
                }
            }
            if Instant::now() > deadline {
                let grid = self.snapshot_grid();
                panic!(
                    "did not see {needle:?} anywhere in the byte stream within \
                     {WAIT_TIMEOUT:?}.\nFinal grid:\n{grid}"
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Like [`wait_for_stream_string`] but with a caller-supplied
    /// timeout instead of the fixed 10-second [`WAIT_TIMEOUT`]. Scans
    /// the entire rolling byte history (from offset 0) so a needle that
    /// already scrolled out of the visible vt100 grid is still found.
    /// Real-agent L2 tests (a daemon clone from live GitHub + a real
    /// cheap-model agent run) need a generous ceiling — minutes, not
    /// seconds — that the 10s default cannot express. Returns `true`
    /// once `needle` is seen, `false` if `timeout` elapses first (the
    /// caller decides whether a miss is a hard failure or a flaky-network
    /// observation to report).
    pub fn wait_for_stream_string_within(&self, needle: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            {
                let hist = self.byte_history.lock().unwrap();
                let text = String::from_utf8_lossy(&hist);
                if text.contains(needle) {
                    return true;
                }
            }
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The deck's cumulative raw OUTPUT byte stream since launch, lossily
    /// decoded — escape sequences included, exactly as written to the tty.
    ///
    /// [`wait_for_stream_string_within`](Self::wait_for_stream_string_within)
    /// answers "did this ever appear"; this is for the questions a `contains`
    /// cannot express — how MANY times a sequence appears, and in what ORDER
    /// relative to another. PRD #227 M2 needs both: the terminal-mode push must
    /// appear before its matching pop, and the pop must appear exactly once (a
    /// double pop would discard a flag set another program on the terminal's
    /// stack owns). Escape bytes survive the decode unharmed — `ESC` is 0x1b,
    /// valid UTF-8 — so a needle like `"\x1b[>1u"` matches literally.
    pub fn stream_text(&self) -> String {
        // Same invariant as `snapshot_grid`: raw for assertions, but not
        // obtainable before the diagnostic redaction is in place.
        install_credential_redaction();
        String::from_utf8_lossy(&self.byte_history.lock().unwrap()).into_owned()
    }

    /// Wait for the deck PROCESS to exit and for every byte it wrote on the way
    /// out to be drained into the rolling history, then report whether it exited
    /// successfully (`Some(true)`) or with a failure status (`Some(false)`).
    /// `None` means it was still alive when `timeout` elapsed.
    ///
    /// Required by any assertion that COUNTS or ORDERS bytes from the teardown
    /// path. [`wait_for_stream_string_within`](Self::wait_for_stream_string_within)
    /// returns the instant the FIRST match appears, which during a shutdown is
    /// before the process is actually gone — so a duplicate emitted a moment
    /// later (a second terminal-mode pop from an RAII `Drop`, say) lands after
    /// the snapshot, and an "exactly once" assertion passes against an
    /// implementation that in fact does it twice. Draining to exit first closes
    /// that window; the exit status additionally proves the quit path returned
    /// cleanly instead of dying on the way out.
    pub fn wait_for_exit_within(&mut self, timeout: Duration) -> Option<bool> {
        let deadline = Instant::now() + timeout;
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break status,
                // Unwaitable (already reaped elsewhere) — report it as "did not
                // observe a clean exit" rather than inventing a status.
                Err(_) => return None,
                Ok(None) => {}
            }
            if Instant::now() > deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        // The writer is dead, so no NEW bytes can appear — but the reader thread
        // may still be a poll cycle behind on what the PTY already buffered.
        // Quiescence is the drain signal, and it is reached promptly now.
        self.wait_until_quiescent();
        Some(status.success())
    }

    /// Like [`wait_for_string`] (scans the RECONSTRUCTED vt100 grid, so
    /// styled UI chrome — a bottom-bar affordance, a tab label, a card
    /// field — whose glyphs are written as separate styled runs is matched
    /// on its rendered text, not on the raw byte stream where the runs are
    /// interleaved with cursor-move escapes) but with a caller-supplied
    /// timeout instead of the fixed 10-second [`WAIT_TIMEOUT`]. Real-agent
    /// L2 tests need a generous ceiling (minutes) the default cannot
    /// express. Returns `true` once `needle` is on the rendered grid,
    /// `false` if `timeout` elapses first (the caller decides whether a
    /// miss is a hard failure or a soft observation). Use this for
    /// persistent on-screen state; use [`wait_for_stream_string_within`]
    /// for transient PLAIN-text agent output that may scroll off.
    pub fn wait_for_grid_string_within(&self, needle: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.snapshot_grid().contains(needle) {
                return true;
            }
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The retry (not just the wait) lives here, not in the test body. For a
    /// keystroke gated on a status update delivered over a SEPARATE async
    /// daemon round-trip (a hook-socket injection broadcast back to this
    /// attached client) there is no in-process signal a test can await instead
    /// — unlike an in-process state flip (e.g. toggling the split with
    /// `Ctrl+l`, which is synchronous), the client may not yet have applied
    /// the broadcast the instant after it was sent. Repeatedly (re-)sends
    /// `bytes` until `needle` lands on the rendered grid or `timeout` elapses,
    /// so a keystroke sent slightly too early is simply retried rather than
    /// lost — the same "wait for the needle, don't just snapshot" principle
    /// applied to the SEND side rather than the read side.
    ///
    /// Safe to retry against a `cat` stub, which just re-echoes; not
    /// appropriate where a duplicate keystroke would have a side effect.
    pub fn send_keys_until_grid_string_within(
        &self,
        bytes: &[u8],
        needle: &str,
        timeout: Duration,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            self.send_keys(bytes);
            if self.wait_for_grid_string_within(needle, Duration::from_millis(300)) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
        }
    }

    /// Like [`wait_for_grid_string_within`](Self::wait_for_grid_string_within)
    /// but for a predicate over the whole rendered grid — for the cases a single
    /// substring cannot express (a spatial relationship between two strings, a
    /// count, an ordering).
    ///
    /// Returns `true` as soon as `pred` holds, `false` if `timeout` elapses.
    /// Non-panicking on purpose: the caller re-checks the condition afterwards
    /// so the failure diagnostic is its own detailed assertion rather than a
    /// generic harness message. Prefer this over
    /// [`wait_until_quiescent`](Self::wait_until_quiescent) whenever a LIVE
    /// agent occupies a pane — an agent that animates a spinner never leaves the
    /// deck's byte stream idle, so quiescence never arrives.
    pub fn wait_for_grid_predicate_within(
        &self,
        timeout: Duration,
        pred: impl Fn(&str) -> bool,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if pred(&self.snapshot_grid()) {
                return true;
            }
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Wait for `needle` on this deck's rendered grid, or in the daemon-side
    /// scrollback of pane `agent_id` (wrap-insensitively, as
    /// [`wait_for_pane_text_on`]) for an agent whose output has already scrolled
    /// off the screen. Returns `true` as soon as either holds, `false` if
    /// `timeout` elapses.
    ///
    /// The grid is the screen a user is looking at, and it is the route that
    /// matters for an agent that redraws differentially (Claude Code moves the
    /// cursor over characters already on screen instead of rewriting them, so
    /// stripping the escapes out of its raw scrollback can drop characters —
    /// issue #1396). Decision 21: the polling lives here, never in an
    /// `e2e_*.rs` body. The grid is read every 50 ms; the scrollback, which
    /// pulls the pane's whole ring across the attach socket, at most every
    /// 750 ms.
    #[cfg(unix)]
    #[allow(dead_code)]
    pub fn wait_for_grid_or_pane_text_within(
        &self,
        socket: &Path,
        agent_id: &str,
        needle: &str,
        timeout: Duration,
    ) -> bool {
        const PANE_READ_EVERY: Duration = Duration::from_millis(750);
        let key = search_key(needle);
        let next_pane_read = std::cell::Cell::new(Instant::now());
        self.wait_for_grid_predicate_within(timeout, |grid| {
            if grid.contains(needle) {
                return true;
            }
            let now = Instant::now();
            if now < next_pane_read.get() {
                return false;
            }
            next_pane_read.set(now + PANE_READ_EVERY);
            pane_search_key_on(socket, agent_id).contains(&key)
        })
    }

    /// Wait for `needles` to appear, in order, in the cumulative
    /// byte stream the deck has emitted since this call started.
    ///
    /// Unlike [`wait_for_string`], which asserts against the *current*
    /// rendered grid, this primitive walks a rolling history of every
    /// byte the PTY reader thread has captured. Two transitions
    /// rendered in the same ~20 ms polling window (e.g. Thinking →
    /// Working on a fast Haiku response) both land in the history,
    /// so a later poll still finds the earlier substring rather than
    /// spinning past it (M4.6 P1 / Decision 9: flake = bug).
    ///
    /// Semantics:
    /// - History is snapshotted from the byte-history buffer at call
    ///   time; bytes the deck emitted before this call are NOT
    ///   considered.
    /// - Each substring must be observed AFTER its predecessor was
    ///   observed (strictly increasing offsets).
    /// - Single 10-second total ceiling — internal poll cadence is
    ///   ~20 ms.
    /// - Substrings are matched against a lossy UTF-8 decode of the
    ///   raw bytes; status labels like `Thinking` / `Working` / `Bash`
    ///   / `Idle` are plain ASCII and unaffected by interleaved ANSI
    ///   control sequences.
    pub fn wait_for_strings_in_order(&self, needles: &[&str]) {
        if needles.is_empty() {
            return;
        }
        let start_idx = self.byte_history.lock().unwrap().len();
        let deadline = Instant::now() + WAIT_TIMEOUT;
        loop {
            let snapshot: Vec<u8> = {
                let hist = self.byte_history.lock().unwrap();
                if hist.len() > start_idx {
                    hist[start_idx..].to_vec()
                } else {
                    Vec::new()
                }
            };
            let matched = match_needles_in_order(&snapshot, needles);
            if matched == needles.len() {
                return;
            }
            if Instant::now() > deadline {
                let grid = self.snapshot_grid();
                let so_far = needles[..matched].join(", ");
                let next = needles[matched];
                panic!(
                    "did not see `{next}` (needle #{} of {} — already \
                     matched in order: [{so_far}]) within {WAIT_TIMEOUT:?}.\n\
                     Final grid:\n{grid}",
                    matched + 1,
                    needles.len(),
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Like [`wait_for_strings_in_order`], but tolerant of a one-shot
    /// agent that completes and exits before a stable terminal frame is
    /// ever rendered.
    ///
    /// `prefix` needles are matched STRICTLY in order against the
    /// rolling byte history (so the test still proves the live
    /// lifecycle ran); then ANY one of `terminal_alternatives`,
    /// appearing AFTER the last prefix needle, satisfies the terminal
    /// condition.
    ///
    /// This exists for the chain-smoke path. A `claude -p` print-mode
    /// agent COMPLETES and EXITS the instant it finishes responding, so
    /// the pane can jump from `Working`/`Bash` straight to the stable
    /// "No agent" / "Launch an agent to get started" placeholder before
    /// a rendered `Idle` frame survives a ~20 ms poll (a pre-existing
    /// PRD #77 timing fragility — the agent demonstrably reaches
    /// Thinking → Working → Bash, only the terminal `Idle` observation
    /// races the exit). Accepting that clean exit as equivalent to a
    /// captured `Idle` keeps the terminal assertion robust to the
    /// print-mode lifecycle without weakening the strict prefix that
    /// proves the agent traversed the working lifecycle.
    ///
    /// Searching the terminal alternatives only after the prefix cursor
    /// is deliberate: a restored session renders a default `Idle` (and
    /// may render the placeholder) *before* the agent starts, so an
    /// early occurrence must not count — only a terminal state reached
    /// AFTER the working lifecycle does.
    ///
    /// `timeout` is caller-supplied (rather than the shared
    /// `WAIT_TIMEOUT`) so a real-agent test can grant a generous
    /// settling budget for the terminal observation — the working
    /// lifecycle is fast, but the terminal `Idle`/exit races real-agent
    /// variance (Design Decision #7: real-agent tests use generous
    /// timeouts).
    ///
    /// The terminal condition is settled by [`terminal_reached`], which
    /// accepts EITHER the post-prefix byte stream or the currently
    /// rendered grid. The byte stream alone was a flake source: it is
    /// not a faithful record of the screen (differential rendering
    /// emits nothing for an unchanged region), so a terminal state the
    /// user was plainly looking at could go unobserved until the
    /// timeout — the assertion failed while printing a final grid that
    /// contained the very needle it said it had not seen.
    pub fn wait_for_strings_in_order_then_any_within(
        &self,
        prefix: &[&str],
        terminal_alternatives: &[&str],
        timeout: Duration,
    ) {
        let start_idx = self.byte_history.lock().unwrap().len();
        let deadline = Instant::now() + timeout;
        // Latched by `terminal_reached` the first time the prefix completes
        // with the stream unsatisfied — see its docs for why the grid arm
        // needs a "what was already there" reference.
        let mut baseline_grid: Option<String> = None;
        loop {
            let snapshot: Vec<u8> = {
                let hist = self.byte_history.lock().unwrap();
                if hist.len() > start_idx {
                    hist[start_idx..].to_vec()
                } else {
                    Vec::new()
                }
            };
            let (matched, terminal_found) = terminal_reached(
                &snapshot,
                prefix,
                terminal_alternatives,
                &mut baseline_grid,
                || self.snapshot_grid(),
            );
            if matched == prefix.len() && terminal_found {
                return;
            }
            if Instant::now() > deadline {
                let grid = self.snapshot_grid();
                if matched < prefix.len() {
                    let so_far = prefix[..matched].join(", ");
                    let next = prefix[matched];
                    panic!(
                        "did not see prefix needle `{next}` (#{} of {} — already \
                         matched in order: [{so_far}]) within {timeout:?}.\n\
                         Final grid:\n{grid}",
                        matched + 1,
                        prefix.len(),
                    );
                } else {
                    let alts = terminal_alternatives.join("` | `");
                    let pfx = prefix.join(", ");
                    panic!(
                        "matched the full prefix [{pfx}] but saw none of the \
                         terminal alternatives [`{alts}`] after it within \
                         {timeout:?}.\nFinal grid:\n{grid}"
                    );
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Send raw bytes to the deck as if typed at the terminal. Writes
    /// to the PTY master so the spawned binary reads them on stdin and
    /// `crossterm` decodes them into key events. Callers pass the
    /// terminal byte encoding of the keypress — e.g. `b"\x03"` for
    /// Ctrl+C, `b"\x0e"` for Ctrl+n, `b"?"` for a literal `?`,
    /// `b"\x1bOP"` for F1, or an ESC-prefixed sequence like `b"\x1bL"`
    /// for Alt+Shift+L. The whole slice is written in one syscall so a
    /// multi-byte sequence is decoded as a single chord, not as
    /// separate keys.
    pub fn send_keys(&self, bytes: &[u8]) {
        let mut writer = self.writer.lock().unwrap();
        writer.write_all(bytes).expect("write keys to PTY master");
        writer.flush().expect("flush keys to PTY master");
    }

    /// Subscribe to the daemon's broadcast event stream used by this attached
    /// deck. Wrapper e2es use it to inspect the typed event and schema version
    /// while separately asserting the same transition on the rendered grid.
    ///
    /// PRD #42 M8: returns the Unix-only `EventSub` (attach stream over a UDS),
    /// so this accessor is Unix-gated like the harness it exposes.
    #[cfg(unix)]
    pub fn subscribe_events(&self) -> EventSub {
        EventSub::open(&self.attach_socket, false).expect("open SubscribeEvents stream")
    }

    /// Issue #701: type `prompt` into a real interactive Claude Code pane that
    /// has painted `? for shortcuts`, submit it, and return the `Thinking`
    /// event (Claude Code's `UserPromptSubmit` hook) that proves it landed.
    ///
    /// **Why Enter is its own step, retried on the outcome.** Sent in one burst
    /// with the text, the `\r` can reach Claude Code inside the same read as the
    /// tail of the prompt, and is then taken as part of a paste — a newline in
    /// the input rather than a submit. Measured on `shell_activity_005` under 48
    /// busy-loops on 16 CPUs: 3 of 3 runs ended with the whole prompt sitting
    /// unsubmitted in the input box, nothing but `SessionStart` in the event
    /// stream, and a 120 s `ToolStart` timeout that read as the model declining
    /// to use Bash. So this waits until `probe` — a space-free substring of
    /// `prompt`, so line wrapping cannot split it — is on screen and followed by
    /// the prompt's last word before the first Enter, and the same load then passed 3 of 3 with that first Enter
    /// submitting every time. Enter is repeated until the hook fires as a
    /// backstop for a `\r` that still lands inside the burst; a repeat on an
    /// input that already submitted lands on an empty prompt.
    /// `e2e_codex_wrapper.rs` retries Codex's Enter on the same outcome-based
    /// reasoning.
    ///
    /// **A prompt over [`CLAUDE_TYPED_PROMPT_MAX_CHARS`] is pasted, not typed,
    /// and submitted with an instruction to follow it.** Claude Code takes a
    /// single read of more than 800 characters as a paste, and whether a long
    /// typed prompt's keystrokes arrive in one read is up to the machine's
    /// load. Measured on `background_008` (a ~900-character prompt, typed)
    /// on Claude Code 2.1.296, three outcomes: the text rendered; the input
    /// read `[Pasted text #1]` and nothing else for 46 s (io-full 56%), which
    /// the probe wait could never see; and, on a quiet machine, the input held
    /// only the prompt's last 53 characters, starting mid-word, under a
    /// "paste again to expand" hint — the head taken as a paste and then lost
    /// when the tail was typed straight after it. The last is a lost prompt no
    /// reading of the screen can recover. A bracketed paste marks its own end
    /// rather than leaving Claude Code to infer it from how the bytes were
    /// read, so a long prompt is sent as one, and every run since has ended in
    /// the second outcome (four, on `harness/claude-prompt/001` and
    /// `background_008`). A paste that long is drawn as
    /// [`CLAUDE_PASTE_PLACEHOLDER`] instead of its text, so a placeholder that
    /// was not on screen before the prompt was sent is read as the prompt
    /// sitting in the input. Submitting it sends the whole text, but as pasted
    /// content, and Haiku declines instructions that arrive only inside a
    /// paste: measured with `harness/claude-prompt/001`, it echoed all of the
    /// text and then asked what to do with it. So the helper types
    /// [`CLAUDE_PASTE_DIRECTIVE`] after the placeholder, waits for it to render,
    /// and then presses Enter, which is what a user who pasted a task would
    /// type. That the submission carried the prompt's text and not the
    /// placeholder's is what the hook-text match below checks, as it does for
    /// a rendered prompt.
    ///
    /// Only a `Thinking` event that carries prompt text and arrives AFTER the
    /// prompt is typed counts, so an earlier turn on the same agent — or a
    /// prompt-less `Thinking` such as `PostCompact`'s — cannot satisfy it, and
    /// its reported prompt must match what was typed. On failure the panic starts with
    /// `PROMPT NOT DELIVERED` or `PROMPT PARTIALLY DELIVERED` and names which
    /// step failed,
    /// so a lost prompt is never read as a regression in what the calling test
    /// asserts about the agent's behaviour.
    #[cfg(unix)]
    pub fn submit_claude_prompt(
        &self,
        events: &EventSub,
        agent_id: &str,
        prompt: &str,
        probe: &str,
    ) -> dot_agent_deck::event::AgentEvent {
        self.submit_claude_prompt_shown(events, agent_id, prompt, probe)
            .0
    }

    /// [`TuiDeck::submit_claude_prompt`], also returning how the input showed
    /// the prompt before it was submitted.
    #[cfg(unix)]
    pub fn submit_claude_prompt_shown(
        &self,
        events: &EventSub,
        agent_id: &str,
        prompt: &str,
        probe: &str,
    ) -> (dot_agent_deck::event::AgentEvent, ClaudePromptShown) {
        assert!(
            prompt.contains(probe) && !probe.contains(char::is_whitespace) && !probe.is_empty(),
            "submit_claude_prompt: the probe {probe:?} must be a non-empty, space-free \
             substring of the prompt"
        );
        let tail = prompt
            .split_whitespace()
            .last()
            .expect("submit_claude_prompt: an empty prompt");
        // Only a `Thinking` that carries prompt text is a submission. Claude
        // Code's `UserPromptSubmit` always reports the prompt; the other hooks
        // mapped to `Thinking` (`PostCompact`, for one) report none, and must
        // not be read as "our prompt landed" (PR #1408 review).
        let is_submit = |e: &dot_agent_deck::event::AgentEvent| {
            e.agent_id.as_deref() == Some(agent_id)
                && e.event_type == dot_agent_deck::event::EventType::Thinking
                && e.user_prompt.is_some()
        };
        let before = events.snapshot().iter().filter(|e| is_submit(e)).count();
        let placeholders = |grid: &str| grid.matches(CLAUDE_PASTE_PLACEHOLDER).count();
        let placeholders_before = placeholders(&self.snapshot_grid());
        if prompt.chars().count() > CLAUDE_TYPED_PROMPT_MAX_CHARS {
            let mut pasted = b"\x1b[200~".to_vec();
            pasted.extend_from_slice(prompt.as_bytes());
            pasted.extend_from_slice(b"\x1b[201~");
            self.send_keys(&pasted);
        } else {
            self.send_keys(prompt.as_bytes());
        }
        // ONE deadline for both halves, so the helper reports its own failure
        // well inside a test's nextest kill window instead of being killed
        // between two back-to-back ceilings.
        let budget = load_scaled(CLAUDE_PROMPT_SUBMIT_BASE);
        let deadline = Instant::now() + budget;
        // The probe proves the text up to it rendered; the prompt's LAST word
        // appearing after it proves the rest did. Word-wrap moves a whole word
        // to the next row rather than splitting it, so a space-free token is
        // matchable on one row.
        let rendered = |grid: &str| {
            let Some(at) = grid.find(probe) else {
                return false;
            };
            let after = &grid[at + probe.len()..];
            probe.ends_with(tail) || after.contains(tail)
        };
        let shown = loop {
            let grid = self.snapshot_grid();
            if rendered(&grid) {
                break ClaudePromptShown::Text;
            }
            if placeholders(&grid) > placeholders_before {
                eprintln!(
                    "[harness] submit_claude_prompt: Claude Code shows the prompt as \
                     {CLAUDE_PASTE_PLACEHOLDER}N]; typing \
                     {CLAUDE_PASTE_DIRECTIVE:?} after it and submitting that"
                );
                break ClaudePromptShown::PastePlaceholder;
            }
            if Instant::now() >= deadline {
                panic!(
                    "PROMPT NOT DELIVERED: the prompt never finished rendering in Claude \
                     Code's input — no {probe:?} followed by its last word {tail:?}, and no new \
                     {CLAUDE_PASTE_PLACEHOLDER}N] placeholder, within {budget:?} — so nothing \
                     after this point was exercised.\nFinal grid:\n{}",
                    self.snapshot_grid()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        if shown == ClaudePromptShown::PastePlaceholder {
            self.send_keys(CLAUDE_PASTE_DIRECTIVE.as_bytes());
            let directive_tail = CLAUDE_PASTE_DIRECTIVE
                .split_whitespace()
                .last()
                .expect("a non-empty directive");
            let directive_typed = |grid: &str| {
                grid.rfind(CLAUDE_PASTE_PLACEHOLDER)
                    .is_some_and(|at| grid[at..].contains(directive_tail))
            };
            while !directive_typed(&self.snapshot_grid()) {
                if Instant::now() >= deadline {
                    panic!(
                        "PROMPT NOT DELIVERED: Claude Code shows the prompt as a paste, but the \
                         {CLAUDE_PASTE_DIRECTIVE:?} typed after its placeholder never rendered \
                         within {budget:?} — so nothing after this point was exercised.\n\
                         Final grid:\n{}",
                        self.snapshot_grid()
                    );
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        // The hook reports the submitted text truncated to 200 bytes, so the
        // match catches a prefix submitted short of that and a garbled one; a
        // longer prefix is what the tail wait above exists to prevent. The
        // report is passed unchanged: the matcher already ignores exactly the
        // trailing `\n`/`\r`/space/tab a `\r`-taken-as-newline would leave, and
        // no wider (a trailing NBSP stays significant) (PR #1408 review).
        let is_ours = |e: &dot_agent_deck::event::AgentEvent| {
            e.user_prompt.as_deref().is_some_and(|reported| {
                dot_agent_deck::submitted_prompt::prompt_submission_matches(prompt, reported)
            })
        };
        // Submissions reported since typing began. The FIRST one carrying THIS
        // prompt is the answer, rather than the first by position: an earlier
        // turn's event delivered late — after the count above, before the
        // keystrokes — then cannot stand in for ours, and cannot fail the
        // helper either, because its text does not match (PR #1408 review).
        let since_typing = || -> Vec<dot_agent_deck::event::AgentEvent> {
            events
                .snapshot()
                .into_iter()
                .filter(|e| is_submit(e))
                .skip(before)
                .collect()
        };
        let mut enters = 0_usize;
        loop {
            self.send_keys(b"\r");
            enters += 1;
            let attempt_end = (Instant::now() + CLAUDE_SUBMIT_RETRY).min(deadline);
            while Instant::now() < attempt_end {
                if let Some(ev) = since_typing().into_iter().find(|e| is_ours(e)) {
                    if enters > 1 {
                        eprintln!(
                            "[harness] submit_claude_prompt: Claude Code accepted the prompt \
                             only after Enter #{enters}"
                        );
                    }
                    return (ev, shown);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if Instant::now() >= deadline {
                let others: Vec<String> = since_typing()
                    .into_iter()
                    .filter_map(|e| e.user_prompt)
                    .collect();
                if !others.is_empty() {
                    panic!(
                        "PROMPT PARTIALLY DELIVERED: within {budget:?} Claude Code submitted \
                         {others:?}, none of which is the prompt the test typed ({prompt:?}), \
                         so what the agent does next is not evidence about the calling test's \
                         assertions.\nFinal grid:\n{}",
                        self.snapshot_grid()
                    );
                }
                panic!(
                    "PROMPT NOT DELIVERED: the prompt is on screen but {enters} Enter(s) within \
                     {budget:?} of typing it produced no UserPromptSubmit (Thinking) event for \
                     agent {agent_id:?}. The keystrokes never became a submitted prompt, so \
                     nothing after this point was exercised — this is not a regression in what \
                     the calling test asserts; the load context below says whether the machine \
                     was starved at the time.\nObserved events: {:#?}\nFinal grid:\n{}",
                    events.snapshot(),
                    self.snapshot_grid()
                );
            }
        }
    }

    /// The spawned deck's process id, when the PTY backend reports one. For a
    /// test that inspects what the process was launched with, such as issue
    /// #1322's check that a credential-free launch really is one.
    pub fn child_pid(&self) -> Option<u32> {
        self.child.process_id()
    }

    /// Returns the deck's per-test hook socket path. Synthetic-event
    /// L2 tests connect to this directly to inject hook payloads.
    pub fn hook_socket_path(&self) -> &Path {
        &self.hook_socket
    }

    /// Returns the deck's per-test attach socket path.
    pub fn attach_socket_path(&self) -> &Path {
        &self.attach_socket
    }

    /// The deck's working directory (the copied fixture root, and the deck's
    /// cwd). Tests use it to drop runtime files (agent scripts, record files)
    /// the spawned agent can reach via a cwd-relative path.
    pub fn workdir(&self) -> &Path {
        &self.fixture_path
    }

    /// The deck's per-test `HOME` — the same one the lazily-spawned daemon and
    /// every agent it spawns inherit. Tests that must seed HOME-relative agent
    /// config for a directory only known AFTER launch (e.g. Claude's per-folder
    /// trust for the tempdir fixture root, which
    /// [`TuiDeckBuilder::with_claude_project_trust`] cannot know in advance)
    /// write into it via [`seed_claude_trust_in_home`] before opening the pane.
    pub fn home_dir(&self) -> &Path {
        &self.home
    }

    /// PRD #1885: approve every orchestration of the project at `dir` through
    /// the real `dot-agent-deck trust approve <dir> --yes`, in this deck's
    /// environment (so into its store). For a test that edits a running
    /// orchestration's config as setup and then needs the edit to count as
    /// approved. Panics when the approval fails.
    pub fn approve_project_trust(&self, dir: &Path) {
        approve_project_trust_with(contained_deck_binary(), dir, &self.launch_env);
    }

    /// PRD #1885: run `dot-agent-deck <args…>` in this deck's environment from
    /// `cwd`, without a terminal, and return its output. The `trust` CLI is
    /// what the `config-trust/*` tests drive through it.
    pub fn run_deck_cli(&self, cwd: &Path, args: &[&str]) -> std::process::Output {
        deck_cli_output(contained_deck_binary(), cwd, &self.launch_env, args)
    }

    /// Return the parsed grid contents — used by `wait_for_string`
    /// internally and by tests that want to assert on full-screen
    /// state.
    pub fn snapshot_grid(&self) -> String {
        // Issue #502/#785 audit S1. Deliberately NOT a redaction of the return
        // value — assertions must keep matching on real content. This is the
        // invariant that makes the output-seam redaction sound: no test can
        // hold a grid without the redacting panic hook already being installed,
        // whatever route it took to get here.
        install_credential_redaction();
        self.parser.lock().unwrap().screen().contents()
    }

    /// Return the real terminal's current hardware-cursor visibility, position,
    /// and cell styling as parsed from the deck's PTY output.
    pub fn terminal_cursor_snapshot(&self) -> TerminalCursorSnapshot {
        let parser = self.parser.lock().unwrap();
        let screen = parser.screen();
        let (row, col) = screen.cursor_position();
        TerminalCursorSnapshot {
            hidden: screen.hide_cursor(),
            row,
            col,
            cell: screen.cell(row, col).map(GridCellStyle::from),
        }
    }

    /// Wait for the real terminal's hardware cursor visibility to match the
    /// requested state. Live agent TUIs can repaint their prompt one frame
    /// after their final output, so cursor assertions need the same bounded
    /// observable-state wait as grid assertions.
    pub fn wait_for_terminal_cursor_hidden_within(&self, hidden: bool, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.terminal_cursor_snapshot().hidden == hidden {
                return true;
            }
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Debounced cursor read: poll
    /// [`terminal_cursor_snapshot`](Self::terminal_cursor_snapshot) until
    /// `STABLE_SAMPLES` consecutive reads — position AND cell styling, both
    /// fields of `TerminalCursorSnapshot`'s `PartialEq` — come back identical,
    /// or `timeout` elapses, whichever is first.
    ///
    /// On its own this only proves "nothing changed for ~60ms," which a
    /// snapshot taken the INSTANT a keystroke is sent trivially satisfies — the
    /// write hasn't even reached the PTY yet, so the first several reads all
    /// agree on the stale pre-keystroke value and this returns immediately
    /// without ever observing the keystroke's effect. Calling this directly
    /// right after `send_bytes`/`send_keys` is that trap; use
    /// [`wait_for_terminal_cursor_change_then_settle`](Self::wait_for_terminal_cursor_change_then_settle)
    /// instead whenever a prior snapshot is available to diverge from. This
    /// primitive is for the complementary case — settling on the FINAL frame
    /// once some external wait (e.g. `wait_for_grid_string_within`) has already
    /// established that change is underway or done, where a bare
    /// `terminal_cursor_snapshot()` could still land one frame early.
    pub fn wait_for_settled_terminal_cursor(&self, timeout: Duration) -> TerminalCursorSnapshot {
        const STABLE_SAMPLES: u32 = 3;
        const POLL_INTERVAL: Duration = Duration::from_millis(20);

        let deadline = Instant::now() + timeout;
        let mut last = self.terminal_cursor_snapshot();
        let mut stable_count = 1;
        loop {
            if stable_count >= STABLE_SAMPLES || Instant::now() >= deadline {
                return last;
            }
            std::thread::sleep(POLL_INTERVAL);
            let current = self.terminal_cursor_snapshot();
            if current == last {
                stable_count += 1;
            } else {
                last = current;
                stable_count = 1;
            }
        }
    }

    /// Two-phase cursor wait for "this keystroke should move the cursor away
    /// from `from`": first a coarse, cheap `(row, col)` divergence check
    /// (catches "did anything move at all", bounded by `timeout`), then a
    /// hand-off to
    /// [`wait_for_settled_terminal_cursor`](Self::wait_for_settled_terminal_cursor)
    /// (bounded by whatever of `timeout` remains) so the returned snapshot
    /// reflects the FINAL frame rather than the first one where the coarse
    /// check happened to pass.
    ///
    /// Collapsing this into a single stability-only wait (poll
    /// `terminal_cursor_snapshot()` until N consecutive reads agree, with no
    /// divergence check) is flaky in the OPPOSITE direction on a loaded runner:
    /// called right after `send_bytes`, before the keystroke has propagated
    /// through the PTY round trip at all, the first several reads all agree on
    /// the unchanged pre-keystroke value — which is trivially "stable" — so it
    /// returns that stale snapshot within one poll interval instead of waiting
    /// for the real change. Requiring an actual `(row, col)` change from a
    /// known `from` baseline before settling closes that gap.
    ///
    /// If the cursor never diverges from `from` within `timeout`, returns the
    /// last (still-`from`-equal) snapshot observed — the caller's own assertion
    /// on the returned value produces the diagnostic, exactly as it would for a
    /// real product regression.
    pub fn wait_for_terminal_cursor_change_then_settle(
        &self,
        from: TerminalCursorSnapshot,
        timeout: Duration,
    ) -> TerminalCursorSnapshot {
        const POLL_INTERVAL: Duration = Duration::from_millis(20);
        let deadline = Instant::now() + timeout;
        loop {
            let snap = self.terminal_cursor_snapshot();
            if (snap.row, snap.col) != (from.row, from.col) {
                let remaining = deadline.saturating_duration_since(Instant::now());
                return self.wait_for_settled_terminal_cursor(remaining);
            }
            if Instant::now() >= deadline {
                return snap;
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }

    /// Return the styling at one cell of the real terminal grid.
    pub fn grid_cell_style(&self, row: u16, col: u16) -> Option<GridCellStyle> {
        self.parser
            .lock()
            .unwrap()
            .screen()
            .cell(row, col)
            .map(GridCellStyle::from)
    }

    /// Locate visible ASCII text and return the style of each occupied cell.
    /// The mode-indication L2 tests use unique ASCII sentinels, so one character
    /// maps to one terminal cell and the returned vector aligns with `needle`.
    pub fn visible_text_cell_styles(&self, needle: &str) -> Option<Vec<GridCellStyle>> {
        assert!(
            needle.is_ascii(),
            "visible text style lookup requires ASCII"
        );
        let parser = self.parser.lock().unwrap();
        let screen = parser.screen();
        let grid = screen.contents();
        for (row, line) in grid.lines().enumerate() {
            let Some(byte_col) = line.find(needle) else {
                continue;
            };
            let col = line[..byte_col].chars().count() as u16;
            let styles = (0..needle.len() as u16)
                .map(|offset| {
                    screen
                        .cell(row as u16, col + offset)
                        .map(GridCellStyle::from)
                })
                .collect::<Option<Vec<_>>>()?;
            return Some(styles);
        }
        None
    }

    /// Write raw bytes to the deck's PTY master — the input side of the
    /// terminal. Lets L2 tests drive the deck the way a user's keyboard or
    /// mouse would (key bytes, SGR mouse reports). Flushes so the deck sees
    /// the input promptly.
    pub fn send_bytes(&self, bytes: &[u8]) {
        let mut writer = self.writer.lock().unwrap();
        writer.write_all(bytes).expect("write to PTY master");
        writer.flush().expect("flush PTY master");
    }

    /// Send a left-button mouse click at the given 0-based grid cell
    /// (`col`, `row`) as an SGR (1006) extended mouse report — press then
    /// release — matching what crossterm's `EnableMouseCapture` makes the
    /// deck decode. SGR coordinates are 1-based, so each is offset by one.
    pub fn click(&self, col: u16, row: u16) {
        let cx = col + 1;
        let cy = row + 1;
        // \x1b[<0;cx;cyM = left-button press; trailing `m` = release.
        self.send_bytes(format!("\x1b[<0;{cx};{cy}M").as_bytes());
        self.send_bytes(format!("\x1b[<0;{cx};{cy}m").as_bytes());
    }

    /// Left-button drag from one 0-based cell to another as SGR reports:
    /// press at `from`, motion with the button held (code 32) to `to`, then
    /// release at `to`.
    pub fn drag(&self, from: (u16, u16), to: (u16, u16)) {
        let ((fx, fy), (tx, ty)) = ((from.0 + 1, from.1 + 1), (to.0 + 1, to.1 + 1));
        self.send_bytes(
            format!("\x1b[<0;{fx};{fy}M\x1b[<32;{tx};{ty}M\x1b[<0;{tx};{ty}m").as_bytes(),
        );
    }

    /// Send a mouse wheel scroll at the given 0-based grid cell as an SGR
    /// (1006) report (button code 64 = wheel up, 65 = wheel down), matching
    /// what crossterm decodes to `MouseEventKind::ScrollUp`/`ScrollDown`.
    /// Lets tests assert that scroll events reach the scroll path rather than
    /// being intercepted by the button hit-test layer.
    pub fn scroll(&self, col: u16, row: u16, down: bool) {
        let cb = if down { 65 } else { 64 };
        let cx = col + 1;
        let cy = row + 1;
        self.send_bytes(format!("\x1b[<{cb};{cx};{cy}M").as_bytes());
    }

    /// Send `count` mouse wheel notches at the given 0-based grid cell.
    /// Keeps repeated input emission in the harness so E2E test bodies can
    /// describe the intended interaction without fixed-count polling loops.
    pub fn scroll_n(&self, col: u16, row: u16, down: bool, count: usize) {
        for _ in 0..count {
            self.scroll(col, row, down);
        }
    }

    /// Locate the first occurrence of `needle` in the current rendered
    /// grid, returning its 0-based `(col, row)` start cell, or `None` if it
    /// is not on screen.
    ///
    /// **This reads the grid exactly once**, so it answers "is the needle on
    /// screen *right now*" and nothing more. That makes it the right tool for
    /// asserting ABSENCE, and for an `if let` where `None` is a legitimate
    /// branch — and the wrong tool for locating something an input event was
    /// supposed to paint. Use [`wait_for_in_grid`](Self::wait_for_in_grid)
    /// for that; the reasoning is on its doc comment.
    pub fn find_in_grid(&self, needle: &str) -> Option<(u16, u16)> {
        grid_find(&self.snapshot_grid(), needle)
    }

    /// Poll [`find_in_grid`] until `needle` is on screen, returning its
    /// 0-based `(col, row)` start cell, or panic (dumping the final grid)
    /// after [`WAIT_TIMEOUT`].
    ///
    /// Prefer this over a bare `find_in_grid(..).expect(..)` whenever the
    /// lookup follows an input event (a click, a keystroke) rather than a
    /// wait that already proved the target is painted. A single-shot read
    /// landing mid-repaint sees a transiently cleared region and the
    /// `expect` fires — a load-sensitive flake, not a real failure. A
    /// `wait_for_string` in front narrows that window but does not close
    /// it: the wait and the subsequent `find_in_grid` take two separate
    /// snapshots, and the clear can land between them. Polling the lookup
    /// itself means the coordinates always come from a grid that actually
    /// contained the needle.
    ///
    /// **The discriminator, applied across the suite by issues #807/#395.**
    /// A lookup is racy when the preceding wait proved a *different* string
    /// than the one being located — `wait_for_string("New Schedule")` then
    /// `find_in_grid("[Submit]")`, where the schedule form paints its button
    /// row in a second pass (`render_modal_button_row` drawing over the
    /// blank line the `Paragraph` reserved), so the title can be on screen
    /// while the button is not. It is NOT racy when the wait proved the same
    /// target, and it is not this bug at all when the `None` is meaningful —
    /// an absence assertion, or an `if let` with a real else-branch. Waiting
    /// for something that should be absent hangs to [`WAIT_TIMEOUT`], so do
    /// not convert those.
    pub fn wait_for_in_grid(&self, needle: &str) -> (u16, u16) {
        match poll_grid_for(
            || self.snapshot_grid(),
            needle,
            WAIT_TIMEOUT,
            GRID_POLL_INTERVAL,
        ) {
            Ok(found) => found,
            Err(grid) => panic!(
                "did not find {needle:?} in the grid within {WAIT_TIMEOUT:?}.\n\
                 Final grid:\n{grid}"
            ),
        }
    }
}

/// How long [`poll_grid_for`] sleeps between reads of the grid.
pub(crate) const GRID_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Scan one already-captured grid for `needle`, returning the 0-based
/// `(col, row)` of its first occurrence.
///
/// Split out of [`TuiDeck::find_in_grid`] so the scan and the polling around
/// it (see [`poll_grid_for`]) can be unit-tested without a PTY — the two
/// halves are what issue #807 is about, and only a test that can hand them a
/// scripted sequence of frames can show they differ.
pub(crate) fn grid_find(grid: &str, needle: &str) -> Option<(u16, u16)> {
    for (row, line) in grid.lines().enumerate() {
        if let Some(byte_idx) = line.find(needle) {
            let col = line[..byte_idx].chars().count();
            return Some((col as u16, row as u16));
        }
    }
    None
}

/// Re-read the grid via `read_grid` until [`grid_find`] locates `needle`, or
/// `timeout` elapses — in which case the last grid read is returned as `Err`
/// for the caller's failure message.
///
/// This is the whole difference between a bare `find_in_grid(..).expect(..)`
/// and [`TuiDeck::wait_for_in_grid`]: ratatui flushes a frame as a byte
/// stream and the harness reader thread consumes it in chunks, so under PTY
/// contention a single read can land mid-repaint and see a region that is
/// transiently cleared. One read has no way to tell that apart from a real
/// absence; re-reading does.
///
/// Generic over the grid source rather than taking `&TuiDeck` so the harness
/// unit tests can drive it with a scripted frame sequence.
pub(crate) fn poll_grid_for(
    mut read_grid: impl FnMut() -> String,
    needle: &str,
    timeout: Duration,
    poll_interval: Duration,
) -> Result<(u16, u16), String> {
    let deadline = Instant::now() + timeout;
    loop {
        let grid = read_grid();
        if let Some(found) = grid_find(&grid, needle) {
            return Ok(found);
        }
        if Instant::now() > deadline {
            return Err(grid);
        }
        std::thread::sleep(poll_interval);
    }
}

impl Drop for TuiDeck {
    fn drop(&mut self) {
        // Decision 28: dump recordings when the test panicked (failure),
        // or unconditionally when `DOT_AGENT_DECK_RECORD=1` (developer
        // opt-in for capturing successful runs).
        let panicking = std::thread::panicking();
        // Issue #808: the outcome the provenance sidecar records. See
        // [`RecordingOutcome`] for what this observation is and is not — it is
        // "the harness was not unwinding a panic when the deck was dropped",
        // which is narrower than "nextest reported this test as passed".
        let outcome = if panicking {
            RecordingOutcome::Failed
        } else {
            RecordingOutcome::Passed
        };

        // Stop the reader, then kill the child. Order matters: if we
        // kill first the reader sees EOF mid-buffer and the cast loses
        // its tail. Stop the reader instead so the partial buffer
        // already lives in `cast_events`.
        self.reader_stop.store(true, Ordering::Relaxed);
        // Reap the whole process tree, not just the deck itself. portable-pty
        // makes the spawned deck a session/process-group leader (pgid == pid),
        // so a negative-pid `kill` signals every non-detached descendant in its
        // group (best-effort; ignore errors). Then the normal child kill+wait
        // as the fallback. The lazy-spawned daemon has its own session, so it
        // is identified and stopped separately below.
        #[cfg(unix)]
        if let Some(pid) = self.child.process_id() {
            // SAFETY: kill(2) with a negative pid signals the process group;
            // SIGKILL has no failure mode beyond ESRCH/EPERM, which we ignore.
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();

        // Stop after the TUI so it cannot lazily respawn a daemon, and before
        // TempDir deletes the agents' working directories. The daemon's
        // SIGTERM shutdown drains its managed agent trees. Keep the lifetime
        // cap as the backstop for SIGKILL or a refused or hung stop: Drop
        // cannot run after a killed test process.
        self.stop_sandbox_daemon();

        if let Some(h) = self.reader_handle.take() {
            let _ = h.join();
        }

        let has_claude_sessions = recording_evidence::has_claude_sessions(&self.effective_home);
        let should_dump = panicking || self.record_on_success;
        if should_dump {
            // The flat files are the current recording. The
            // next launch archives them before clearing; later reruns cannot
            // overwrite the archived evidence (#1815).
            let recordings_dir =
                workspace_recordings_root().join(sanitize_test_name(&self.test_name));
            if let Err(e) = self.dump_recordings(&recordings_dir, outcome) {
                eprintln!("[tui-harness] failed to write recordings to {recordings_dir:?}: {e}");
            }
            // PRD #77 Decision 30 / M4: regenerate the paired `.md`
            // for this test so a `DOT_AGENT_DECK_RECORD=1` run keeps
            // the doc next to the freshly-written cast in sync with
            // the test source. Best-effort — a generator error is
            // surfaced to stderr but does NOT poison the test result,
            // because rule 7 already catches drift in CI.
            //
            // Issue #1566: NOT on the panic path. The generator
            // syn-parses every `#[spec]`-bearing source file in a debug
            // build, measured at 8–24s on a loaded 16-core box
            // (2026-10-04) against 0.4s for the dump above, and on CI's
            // starved 4-CPU runners it kept a test that panicked 5s in
            // alive past nextest's 180s timeout, so the run reported a
            // timeout instead of the panic. Nothing that reads a failure
            // needs the doc: CI uploads no recordings, and
            // `cargo xtask docs --tests` rebuilds it on demand.
            // `harness/teardown/001` pins this.
            if !panicking {
                regenerate_paired_doc(&self.test_name);
            }
        } else if self.record_claude_provenance || has_claude_sessions {
            // Successful real-Claude runs retain metadata even without an
            // opt-in cast. Missing transcript observations remain explicit.
            let dir = workspace_recordings_root().join(sanitize_test_name(&self.test_name));
            if let Err(error) = recording_evidence::publish_recording(&dir, || {
                self.write_provenance(&dir, outcome, &self.artifact_redactions())
            }) {
                eprintln!("[tui-harness] failed to write Claude provenance to {dir:?}: {error}");
            }
        }
    }
}

impl TuiDeck {
    fn stop_sandbox_daemon(&self) {
        let Some(socket) = &self.teardown_attach_socket else {
            return;
        };
        match stop_fixture_daemon(self.tempdir.path(), socket) {
            // A test that points the deck at a daemon it spawned elsewhere
            // (`DaemonProc`) owns that daemon's teardown; nothing to say.
            FixtureDaemonStop::OutsideFixture
            | FixtureDaemonStop::NoDaemon
            | FixtureDaemonStop::Stopped { .. } => {}
            outcome => eprintln!("[tui-harness] sandbox daemon at {socket:?}: {outcome:?}"),
        }
    }
}

/// [`TuiDeckBuilder::with_cluster_daemon`]: start the daemon the TUI will find
/// at its attach socket, detached as one the TUI starts is, with its output in
/// the same log. The deck's teardown stops it by that socket.
#[cfg(unix)]
fn start_cluster_daemon(bin: &Path, cwd: &Path, env: &HashMap<String, String>) {
    let var = |name: &str| PathBuf::from(env.get(name).expect("the harness pins it"));
    let state = var("DOT_AGENT_DECK_STATE_DIR");
    std::fs::create_dir_all(&state).expect("create the daemon's state dir");
    let log = std::fs::File::create(state.join("daemon.log")).expect("create the daemon's log");
    let mut command = std::process::Command::new(bin);
    command
        .args(["daemon", "serve", "--cluster"])
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().expect("share the daemon's log"))
        .stderr(log);
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    let mut child = command.spawn().expect("spawn `daemon serve --cluster`");
    let attach = var("DOT_AGENT_DECK_ATTACH_SOCKET");
    let deadline = Instant::now() + load_scaled(DAEMON_START_POLL_TIMEOUT);
    while std::os::unix::net::UnixStream::connect(&attach).is_err() {
        assert!(
            Instant::now() < deadline && matches!(child.try_wait(), Ok(None)),
            "the cluster daemon did not come up; its log:\n{}",
            std::fs::read_to_string(state.join("daemon.log")).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Reaped when it exits, so the teardown sees it gone.
    std::thread::spawn(move || child.wait());
}

/// What [`stop_fixture_daemon`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FixtureDaemonStop {
    /// The attach socket is not an absolute path inside the fixture, so no
    /// daemon there is the fixture's to stop. Nothing was connected to.
    OutsideFixture,
    /// Nothing listens at the socket: no file, a stale inode, or a listener
    /// that exited before it could be identified.
    NoDaemon,
    /// The listener carrying the fixture's marker exited after `SIGTERM`.
    Stopped { pid: u32 },
    /// It was still running when the grace window ended, and was sent
    /// `SIGKILL`.
    Killed { pid: u32 },
    /// The listener did not carry the fixture's marker, or could not be
    /// checked, so it was not signalled.
    Refused(String),
    /// The listener carried the marker, but stopping it failed.
    Failed(String),
}

/// Stop the daemon that a fixture rooted at `fixture_root` launched with
/// `DOT_AGENT_DECK_ATTACH_SOCKET=<attach_socket>` (audit A2-1). What it
/// signals is the listener connected at `attach_socket` when that listener
/// carries the fixture's marker, that variable set to exactly
/// `attach_socket` — a check of the marker, not proof that this fixture
/// launched the process. The platform notes below say where the check is
/// weaker than that.
///
/// The path only says where to look. A name inside the fixture can still reach
/// an outside daemon — a symlink or a same-filesystem hard link to another
/// deck's socket, put there before or after any check of the path — so the
/// listener is identified by what it is rather than where it was found: the
/// peer of a connection to the socket is signalled only when its own
/// environment carries `DOT_AGENT_DECK_ATTACH_SOCKET` set to exactly
/// `attach_socket`. That value must be an absolute path lexically inside
/// `fixture_root`, a fresh temp directory, so a daemon started outside this
/// fixture does not carry it unless it was given this fixture's environment.
/// (A process the fixture's daemon spawned inherits the value too, and is the
/// fixture's own.) A listener that fails the check is refused; there is no
/// fallback to a pattern, a pidfile or endpoint discovery. The marker is an
/// environment value, not a launch identity: a same-user process that
/// knows the fixture's socket path can start a listener carrying it, and the
/// check accepts that listener. What it separates is the fixture's daemon
/// from an ordinary daemon started elsewhere, such as the developer's own.
///
/// The stop is the daemon's own graceful path — `SIGTERM`, which stops its
/// managed agents — then `SIGKILL` after `daemon stop --force`'s windows.
///
/// * **Linux:** the environment is read from `/proc/<pid>/environ` and the
///   marker must be one exact entry. The pidfd that both signals go through
///   is opened from the connection's peer pid and held from before that read,
///   so a pid reused after the read is not signalled. It is opened after the
///   peer pid is read, so in that interval the pid can name a new process;
///   that process is signalled only if it carries the marker.
/// * **macOS:** `ps -E` prints the arguments and the environment as one
///   space-separated text, so the marker is accepted as any
///   whitespace-separated word of it: an environment entry, an argument
///   spelling the same assignment, or a word inside some other argument or
///   value. The
///   signals go by numeric pid with the marker re-checked before each, so a
///   pid reused between a check and its signal is signalled without that
///   process being shown to carry the marker.
/// * **Other platforms** stop nothing and refuse, leaving the daemon to its
///   `DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS` cap.
pub fn stop_fixture_daemon(fixture_root: &Path, attach_socket: &Path) -> FixtureDaemonStop {
    use std::path::Component;
    let inside = attach_socket.is_absolute()
        && attach_socket != fixture_root
        && attach_socket.starts_with(fixture_root)
        && attach_socket
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)));
    if !inside {
        return FixtureDaemonStop::OutsideFixture;
    }
    stop_identified_daemon(attach_socket)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn stop_identified_daemon(attach_socket: &Path) -> FixtureDaemonStop {
    let stream = match std::os::unix::net::UnixStream::connect(attach_socket) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return FixtureDaemonStop::NoDaemon;
        }
        Err(error) => return FixtureDaemonStop::Refused(format!("connect: {error}")),
    };
    let pid = match socket_peer_pid(&stream) {
        Ok(pid) if pid != 0 && pid != std::process::id() => pid,
        Ok(pid) => return FixtureDaemonStop::Refused(format!("peer pid {pid} is not a daemon")),
        Err(error) => return FixtureDaemonStop::Refused(format!("peer pid: {error}")),
    };
    let mut expected = b"DOT_AGENT_DECK_ATTACH_SOCKET=".to_vec();
    expected.extend_from_slice(std::os::unix::ffi::OsStrExt::as_bytes(
        attach_socket.as_os_str(),
    ));
    signal_identified_daemon(pid, &expected, stream)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn stop_identified_daemon(_attach_socket: &Path) -> FixtureDaemonStop {
    FixtureDaemonStop::Refused("this platform cannot identify the socket's listener".into())
}

/// The pid of the process listening on the other end of `stream`.
#[cfg(target_os = "linux")]
fn socket_peer_pid(stream: &std::os::unix::net::UnixStream) -> std::io::Result<u32> {
    use std::os::fd::AsRawFd;
    // SAFETY: a zeroed `ucred` is a valid out-buffer; `len` is its size, and
    // `getsockopt` writes at most that many bytes. The fd is borrowed from
    // `stream` for the duration of the call.
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(cred.pid as u32)
}

#[cfg(target_os = "macos")]
fn socket_peer_pid(stream: &std::os::unix::net::UnixStream) -> std::io::Result<u32> {
    use std::os::fd::AsRawFd;
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: `pid` is a stack `pid_t` and `len` its size; `getsockopt` writes
    // at most that many bytes. The fd is borrowed from `stream`.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(pid as u32)
}

/// Linux: hold `pid` as a pidfd, then check that `/proc/<pid>/environ` holds
/// `expected` as one exact entry, then signal it through the pidfd.
#[cfg(target_os = "linux")]
fn signal_identified_daemon(
    pid: u32,
    expected: &[u8],
    stream: std::os::unix::net::UnixStream,
) -> FixtureDaemonStop {
    use std::os::fd::{FromRawFd, OwnedFd};
    let flags: libc::c_uint = 0;
    // SAFETY: pidfd_open(2) reads its two scalar arguments and returns a new
    // fd or -1.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, flags) };
    if raw < 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            return FixtureDaemonStop::NoDaemon;
        }
        return FixtureDaemonStop::Refused(format!("pidfd_open({pid}): {error}"));
    }
    // SAFETY: `raw` is a fresh fd that nothing else owns.
    let pidfd = unsafe { OwnedFd::from_raw_fd(raw as std::os::fd::RawFd) };
    // The connection named the pid; from here on the pidfd holds it.
    drop(stream);
    let launched_with = std::fs::read(format!("/proc/{pid}/environ"))
        .map(|environ| environ.split(|b| *b == 0).any(|entry| entry == expected));
    // A pid is reused only after its process exits, and an exit is permanent
    // on the pidfd: still running after the read means the read was of the
    // process the pidfd holds.
    if pidfd_exited(&pidfd, Duration::ZERO) {
        return FixtureDaemonStop::NoDaemon;
    }
    match launched_with {
        Ok(true) => {}
        Ok(false) => {
            return FixtureDaemonStop::Refused(format!(
                "pid {pid} was not launched with this fixture's attach socket"
            ));
        }
        Err(error) => {
            return FixtureDaemonStop::Refused(format!("read pid {pid}'s environment: {error}"));
        }
    }
    if let Err(error) = pidfd_signal(&pidfd, libc::SIGTERM) {
        return FixtureDaemonStop::Failed(format!("SIGTERM pid {pid}: {error}"));
    }
    if pidfd_exited(&pidfd, dot_agent_deck::daemon_stop::STOP_GRACE_TIMEOUT) {
        return FixtureDaemonStop::Stopped { pid };
    }
    if let Err(error) = pidfd_signal(&pidfd, libc::SIGKILL) {
        return FixtureDaemonStop::Failed(format!("SIGKILL pid {pid}: {error}"));
    }
    if pidfd_exited(&pidfd, dot_agent_deck::daemon_stop::STOP_FORCE_KILL_TIMEOUT) {
        FixtureDaemonStop::Killed { pid }
    } else {
        FixtureDaemonStop::Failed(format!("pid {pid} still running after SIGKILL"))
    }
}

#[cfg(target_os = "linux")]
fn pidfd_signal(pidfd: &std::os::fd::OwnedFd, signal: libc::c_int) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let flags: libc::c_uint = 0;
    // SAFETY: pidfd_send_signal(2) with a null `siginfo` and no flags reads
    // only its scalar arguments; the fd is borrowed for the call.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            pidfd.as_raw_fd(),
            signal,
            std::ptr::null::<libc::siginfo_t>(),
            flags,
        )
    };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Whether the process `pidfd` holds exits within `within` (a pidfd polls
/// readable once it has).
#[cfg(target_os = "linux")]
fn pidfd_exited(pidfd: &std::os::fd::OwnedFd, within: Duration) -> bool {
    use std::os::fd::AsRawFd;
    let deadline = Instant::now() + within;
    loop {
        let mut entry = libc::pollfd {
            fd: pidfd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let left = deadline.saturating_duration_since(Instant::now());
        let timeout = left.as_millis().min(libc::c_int::MAX as u128) as libc::c_int;
        // SAFETY: one valid `pollfd`, alive for the duration of the call.
        let rc = unsafe { libc::poll(&mut entry, 1, timeout) };
        if rc >= 0 {
            return rc > 0;
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return false;
        }
    }
}

/// macOS: check that `pid`'s `ps -E` text — its arguments and environment
/// together — holds `expected` as a whitespace-separated word, then signal
/// it by pid, re-checking before the escalation.
#[cfg(target_os = "macos")]
fn signal_identified_daemon(
    pid: u32,
    expected: &[u8],
    stream: std::os::unix::net::UnixStream,
) -> FixtureDaemonStop {
    let launched_with = || -> std::io::Result<bool> {
        let out = std::process::Command::new("/bin/ps")
            .args(["-E", "-ww", "-o", "command=", "-p", &pid.to_string()])
            .env_clear()
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()?;
        // `ps` prints the arguments and then the environment, space-separated,
        // so an argument spelling the same assignment, or the same word inside
        // any argument or value, would also match.
        Ok(out
            .stdout
            .split(u8::is_ascii_whitespace)
            .any(|word| word == expected))
    };
    let confirmed = launched_with();
    drop(stream);
    match confirmed {
        Ok(true) => {}
        Ok(false) if !process_running(pid as i32) => return FixtureDaemonStop::NoDaemon,
        Ok(false) => {
            return FixtureDaemonStop::Refused(format!(
                "pid {pid} was not launched with this fixture's attach socket"
            ));
        }
        Err(error) => {
            return FixtureDaemonStop::Refused(format!("read pid {pid}'s environment: {error}"));
        }
    }
    let wait_gone = |within: Duration| wait_until(within, || !process_running(pid as i32));
    if let Err(error) = signal_pid(pid, libc::SIGTERM) {
        if error.raw_os_error() == Some(libc::ESRCH) {
            return FixtureDaemonStop::NoDaemon;
        }
        return FixtureDaemonStop::Failed(format!("SIGTERM pid {pid}: {error}"));
    }
    if wait_gone(dot_agent_deck::daemon_stop::STOP_GRACE_TIMEOUT) {
        return FixtureDaemonStop::Stopped { pid };
    }
    if !matches!(launched_with(), Ok(true)) {
        return FixtureDaemonStop::Refused(format!(
            "pid {pid} no longer matches the fixture's daemon; not sending SIGKILL"
        ));
    }
    if let Err(error) = signal_pid(pid, libc::SIGKILL) {
        if error.raw_os_error() == Some(libc::ESRCH) {
            return FixtureDaemonStop::Stopped { pid };
        }
        return FixtureDaemonStop::Failed(format!("SIGKILL pid {pid}: {error}"));
    }
    if wait_gone(dot_agent_deck::daemon_stop::STOP_FORCE_KILL_TIMEOUT) {
        FixtureDaemonStop::Killed { pid }
    } else {
        FixtureDaemonStop::Failed(format!("pid {pid} still running after SIGKILL"))
    }
}

#[cfg(target_os = "macos")]
fn signal_pid(pid: u32, signal: libc::c_int) -> std::io::Result<()> {
    // SAFETY: kill(2) reads its two scalar arguments; the caller confirmed
    // `pid`'s identity immediately before.
    if unsafe { libc::kill(pid as libc::pid_t, signal) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// How much of a failed run's `daemon.log` [`eprint_daemon_log_tail`] echoes.
const DAEMON_LOG_TAIL_LINES: usize = 40;

/// Echo the tail of an already-redacted daemon log to stderr (issue #692).
///
/// The dumped file is enough on a developer machine, but CI uploads nextest's
/// JUnit report and not the recordings directory, and the report carries the
/// test's captured stderr — so this is what puts a dispatch failure's reason in
/// front of whoever reads a red `e2e-deterministic` run. Bounded, because a
/// chatty daemon must not bury the assertion that failed.
fn eprint_daemon_log_tail(redacted: &[u8], where_the_rest_is: &str) {
    eprint_log_tail("daemon.log", redacted, where_the_rest_is);
}

/// [`eprint_daemon_log_tail`] for any dumped log, labelled `name`.
fn eprint_log_tail(name: &str, redacted: &[u8], where_the_rest_is: &str) {
    let text = String::from_utf8_lossy(redacted);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(DAEMON_LOG_TAIL_LINES);
    eprintln!(
        "[tui-harness] {name} (last {} of {} lines; {where_the_rest_is}):",
        lines.len() - start,
        lines.len(),
    );
    for line in &lines[start..] {
        eprintln!("[{name}] {line}");
    }
}

/// Best-effort: regenerate the paired `.md` for the currently-running
/// test. Looks up the test by its Rust thread-name (which is the fn
/// name in cargo test), maps that to a spec id via the discovered
/// `#[spec]` set, and writes the resulting doc. Any error is logged
/// to stderr without panicking — CI's linkage-check rule 7 is the
/// load-bearing enforcement.
fn regenerate_paired_doc(test_name: &str) {
    let workspace_root = checkout_root().to_path_buf();
    let config = xtask_docs::DocsConfig::from_workspace(&workspace_root);
    let generated = match xtask_docs::generate_all(&config) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("[tui-harness] regenerate paired .md failed: {e}");
            return;
        }
    };
    let target = generated.into_iter().find(|d| d.fn_name == test_name);
    match target {
        Some(g) => {
            if let Err(e) = xtask_docs::write_all(std::slice::from_ref(&g)) {
                eprintln!(
                    "[tui-harness] regenerate paired .md write failed for `{test_name}`: {e}"
                );
            }
        }
        None => {
            eprintln!(
                "[tui-harness] no #[spec(...)] test matches fn name `{test_name}` — skipping doc regeneration"
            );
        }
    }
}

impl TuiDeck {
    /// The values the persisted artifacts are redacted against: this deck's own
    /// set UNION the process-global diagnostic store.
    ///
    /// The union exists because the two sets drifted, and the drift was silent
    /// in the direction that matters. `recording_redactions` is assembled once,
    /// during `try_launch_inner`, so anything registered AFTER the launch — and
    /// `seed_claude_trust_in_home` is called after the launch by nine live tests,
    /// deliberately, because the trusted directory is only known then — reached
    /// the panic seam and never the `.cast`. That is backwards: the `.cast` is
    /// the artifact most likely to be shared. Every value in the global store is
    /// a credential or identity value some harness path registered, and the
    /// per-deck set is already a subset of it in practice.
    ///
    /// **Enlarging the set is monotonic AGAIN — but only since issue #810, and
    /// the history is worth keeping because this comment once claimed it while
    /// it was false.** "The union can only add redactions" did not hold under
    /// the greedy scan: put a value whose start lay INSIDE an earlier value in
    /// the per-deck set, and only that earlier value in the global store, and
    /// adding the earlier value made the scan match it first, resume at the end
    /// of its first fragment, step over the deck value's interior start and
    /// leave the deck value's tail in the artifact. So a UNION could REMOVE a
    /// redaction. [`credential_redaction_scan`] now searches every registered
    /// value independently over the whole artifact and unions the results, which
    /// gives monotonicity for free, and
    /// `enlarging_the_registered_set_never_removes_a_redaction` asserts it
    /// rather than leaving it to this paragraph. Nextest's process-per-test
    /// model bounded the blast radius of the old behaviour to one test, but it
    /// never bounded two credential or identity paths interacting INSIDE the
    /// same test — which, with nine live tests registering identity after
    /// launch, is exactly the shape this union creates.
    ///
    /// The one thing the union still buys is cost, and #810 bounded that too. A
    /// value that never appears can still drive continuation search wherever it
    /// shares a prefix with rendered bytes, and the union enlarges the set that
    /// can do so — so the step budget is per ARTIFACT rather than per value, and
    /// a scan that exhausts it withholds the artifact whole.
    fn artifact_redactions(&self) -> Vec<String> {
        let mut values = self.recording_redactions.clone();
        values.extend(lock_diagnostic_redactions().iter().cloned());
        normalise_redactions(&mut values);
        values
    }

    fn dump_recordings(&self, dir: &Path, outcome: RecordingOutcome) -> std::io::Result<()> {
        recording_evidence::publish_recording(dir, || self.dump_recording_files(dir, outcome))
    }

    fn dump_recording_files(&self, dir: &Path, outcome: RecordingOutcome) -> std::io::Result<()> {
        let redactions = self.artifact_redactions();

        // The caller holds the per-test lock across this entire publication;
        // atomic writes also keep each artifact complete for unlocked readers.

        // final-grid.txt
        let grid = redact_known_credentials_text(&self.snapshot_grid(), &redactions);
        atomic_write(&dir.join("final-grid.txt"), grid.as_bytes())?;

        // final-grid.svg — minimal monospace render. Not pixel-perfect,
        // but valid SVG that opens in any browser.
        let svg = render_grid_to_svg(&grid, self.cols, self.rows);
        atomic_write(&dir.join("final-grid.svg"), svg.as_bytes())?;

        // full-stream.cast — asciinema v2 format (header + one JSON
        // array per event). Inline encoder, ~20 lines.
        let cast = self.encode_asciinema_cast(&redactions);
        atomic_write(&dir.join("full-stream.cast"), cast.as_bytes())?;

        // fixture.toml — copy of the deck's .dot-agent-deck.toml so a
        // reviewer can replay against the same config.
        let fixture_src = self.fixture_path.join(".dot-agent-deck.toml");
        if fixture_src.exists() {
            let bytes = std::fs::read(&fixture_src)?;
            let redacted = redact_known_credentials_bytes(&bytes, &redactions);
            atomic_write(&dir.join("fixture.toml"), &redacted)?;
        }

        // daemon.log — issue #692. The detached daemon's stdout+stderr, which is
        // where every dispatch outcome's reason lands (`StderrNotifier`); the
        // tracing log carries nothing for the dispatch prologue, so this is the
        // only record of why a dispatch test saw no agents. It lives in the
        // per-test tempdir and is deleted with it, so it is copied out here.
        // Absent when the run never spawned a daemon (or reused an external
        // one), which is not an error. Redacted like every other artifact,
        // because the daemon echoes `gh`'s stderr verbatim.
        if let Some(src) = self.daemon_log_path.as_deref() {
            match recording_evidence::sandbox_log(src) {
                Ok(Some(bytes)) => {
                    let redacted = redact_known_credentials_bytes(&bytes, &redactions);
                    atomic_write(&dir.join("daemon.log"), &redacted)?;
                    if outcome == RecordingOutcome::Failed {
                        let copy = dir.join("daemon.log");
                        eprint_daemon_log_tail(
                            &redacted,
                            &format!("full copy at {}", copy.display()),
                        );
                    }
                }
                Ok(None) => {}
                Err(e) => return Err(e),
            }
        }

        // deck.log — PRD #1258. The TUI's and the daemon's tracing log, which
        // `daemon.log` (stdout and stderr only) does not carry: it is where the
        // daemon's pre-bind timing lands, so a start that timed out says whether
        // the login-shell capture or the installers took the time. Redacted like
        // the rest; its tail goes to stderr on a failure for the same reason.
        if let Some(src) = self.deck_log_path.as_deref() {
            match recording_evidence::sandbox_log(src) {
                Ok(Some(bytes)) => {
                    let redacted = redact_known_credentials_bytes(&bytes, &redactions);
                    atomic_write(&dir.join("deck.log"), &redacted)?;
                    if outcome == RecordingOutcome::Failed {
                        let copy = dir.join("deck.log");
                        eprint_log_tail(
                            "deck.log",
                            &redacted,
                            &format!("full copy at {}", copy.display()),
                        );
                    }
                }
                Ok(None) => {}
                Err(e) => return Err(e),
            }
        }

        // provenance.json — issue #808. Written LAST on purpose: a dump that
        // dies partway (a full disk, a `?` on any write above) leaves a cast
        // with no sidecar rather than one a sidecar vouches for.
        // `provenance.json` is FIRST in
        // [`RECORDING_ARTIFACTS`] for the mirror-image reason, so the
        // launch-time discard removes the vouching sidecar before the artifact
        // it vouches for.
        self.write_provenance(dir, outcome, &redactions)?;
        Ok(())
    }

    /// Write the `provenance.json` sidecar that says which run produced a cast
    /// (issue #808).
    ///
    /// # What each field is FOR, and what it does not establish
    ///
    /// Every field is recorded for whoever reads a recording later — to tell a
    /// failure diagnostic from a passing run, and to know which revision drew
    /// it:
    ///
    /// * `schema` — lets a reader refuse a sidecar shape it does not understand
    ///   instead of misreading it. Bump it when a field's meaning changes.
    /// * `outcome` — `passed` means **the harness was not unwinding a panic when
    ///   `TuiDeck` was dropped**, which is narrower than "nextest reported this
    ///   test as passed". A test that panics after its deck has already been
    ///   dropped, or that is killed outright (no `Drop`, so no dump at all),
    ///   is not observed here. What it does cover is the common case by far: the
    ///   dump that fires *because* the test panicked, which is a failure
    ///   diagnostic.
    /// * `commit` — the short sha the binary under test was BUILT from, parsed
    ///   out of the compile-time `DAD_BUILD_ID` rather than read from the tree
    ///   at dump time. That choice matters: a tree-time `git rev-parse HEAD`
    ///   would name the revision the run was *launched* against, which a stale
    ///   binary makes a lie, and there would then be two commit facts that can
    ///   disagree. One fact, sourced from the artifact's own producer.
    /// * `dirty` — `DAD_BUILD_ID`'s `-dirty` suffix. Recorded because it bounds
    ///   what `commit` proves: with a dirty tree, two different working states
    ///   share one commit.
    /// * `build_id` — the whole `DAD_BUILD_ID` string, so the audit trail keeps
    ///   the version segment and the `-unknown` sentinel that `commit` drops.
    /// * `run_id` — `NEXTEST_RUN_ID`, which is one value for a whole nextest
    ///   run, so recordings made together share it. `unknown` when the
    ///   recording was not made under nextest.
    /// * `redaction_version` — bump [`RECORDING_REDACTION_VERSION`] whenever the
    ///   recording redaction changes materially. It gates nothing today because
    ///   `commit` already pins the redaction implementation to the one at that
    ///   revision; it is here for the case `commit` cannot pin, which is a
    ///   `dirty` tree.
    /// * `recorded_at_unix` — epoch seconds. Archive retention uses this to
    ///   protect recent failures.
    /// * `claude_sessions` — session-transcript observations of permission mode,
    ///   Claude version and model; unknown observations remain null/empty.
    ///
    /// **This is not a defence against a local author.** Every field is written
    /// into a gitignored directory by this process, so whoever can write the
    /// cast can write the sidecar that vouches for it. It establishes which
    /// revision and which outcome produced an artifact that the harness itself
    /// wrote; it is not a signature.
    fn write_provenance(
        &self,
        dir: &Path,
        outcome: RecordingOutcome,
        redactions: &[String],
    ) -> std::io::Result<()> {
        let (commit, dirty) = recording_build_commit(test_crate_build_id());
        let recorded_at_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let provenance = serde_json::json!({
            "schema": RECORDING_PROVENANCE_SCHEMA,
            "test": self.test_name,
            "outcome": outcome.as_str(),
            "commit": commit.unwrap_or(""),
            "dirty": dirty,
            "build_id": test_crate_build_id(),
            "run_id": std::env::var("NEXTEST_RUN_ID").unwrap_or_else(|_| "unknown".to_string()),
            "redaction_version": RECORDING_REDACTION_VERSION,
            "recorded_at_unix": recorded_at_unix,
            "claude_sessions": recording_evidence::claude_session_provenance(&self.effective_home),
        });
        let mut bytes = serde_json::to_vec_pretty(&provenance)?;
        bytes.push(b'\n');
        // Session metadata is agent-produced. Apply the same registered-value
        // redactor as the other artifacts rather than assuming these fields
        // cannot carry a credential. A match that corrupts the JSON leaves a
        // sidecar no reader can parse, which claims nothing.
        let bytes = redact_known_credentials_bytes(&bytes, redactions);
        atomic_write(&dir.join("provenance.json"), &bytes)
    }

    fn encode_asciinema_cast(&self, redactions: &[String]) -> String {
        let mut s = String::new();
        // Header — minimum required fields for asciinema v2.
        let header = serde_json::json!({
            "version": 2,
            "width": self.cols,
            "height": self.rows,
            "env": {
                "TERM": "xterm-256color",
            },
        });
        s.push_str(&header.to_string());
        s.push('\n');
        let events = self.cast_events.lock().unwrap();
        let redacted_events = redact_cast_events(&events, redactions);
        for (ev, redacted) in events.iter().zip(redacted_events) {
            // Lossy UTF-8 decoding is what asciinema players expect:
            // raw bytes that are valid UTF-8 round-trip, invalid bytes
            // are replaced rather than dropped.
            let data = String::from_utf8_lossy(&redacted);
            let line = serde_json::json!([ev.offset_secs, "o", data]);
            s.push_str(&line.to_string());
            s.push('\n');
        }
        s
    }
}

pub(crate) const RECORDING_CREDENTIAL_REDACTION: &[u8] = b"[REDACTED-CREDENTIAL]";

/// What replaces a WHOLE artifact when [`credential_redaction_scan`] refuses.
///
/// Distinct from [`RECORDING_CREDENTIAL_REDACTION`] on purpose: the two mean
/// different things, and reading a refusal as an ordinary redaction would hide
/// the one case where the harness deliberately threw an artifact away. It names
/// the issue because whoever finds it in a recording needs to know it is a
/// budget, not a crash.
pub(crate) const RECORDING_CREDENTIAL_SCAN_REFUSAL: &[u8] =
    b"[WITHHELD-ARTIFACT: the credential scan exhausted its cost budget, so this \
artifact was replaced whole rather than written with bytes nothing examined \
(issue #810)]\n";

// ---------------------------------------------------------------------------
// Matching a credential a TERMINAL WRAPPED (issue #502/#785 blocker A,
// rewritten as an all-match search by issue #810)
// ---------------------------------------------------------------------------
//
// Byte-exact matching is not enough, and the arithmetic says so precisely. An
// Anthropic API key is 108 characters. The harness renders at 120 columns. An
// `ANTHROPIC_API_KEY=` line therefore starts the value at column 19 and breaks
// it 102 / 6 — and the key's last-20 response id, the derivative Claude Code's
// approval prompt paints and the one GitHub's masking never covers, is itself
// split 14 / 6. Neither registered pattern matches either piece, while the whole
// value is sitting there in two adjacent rows for anyone to concatenate.
//
// It is not the grid alone. The same value is split the same way in
// `full-stream.cast`, one layer lower: what separates two rows there is the
// deck's own cursor-position escape, not a newline. And it is not always as
// tidy as one newline in between — a deck grid has a pane border and usually a
// neighbouring column, so the bytes between two fragments of one wrapped value
// are arbitrary rendered content, not padding.
//
// So the matcher bridges GAPS. Every hop has to cross a row transition and then
// reproduce `MIN_WRAP_FRAGMENT` more bytes of the value exactly; the bytes in
// between are left in place, because they are the newline, the border and the
// neighbouring column that make the artifact readable at all.
//
// AND THEN IT READS THEM ANYWAY. Left in place is a statement about the OUTPUT,
// not about what the scan looked at, and conflating the two is what issue #785
// had to be reopened for. A gap is arbitrary rendered content, so on a real
// grid it holds whatever else was on screen — including the other registered
// value, because the key and the response id Claude Code's approval prompt
// paints are always registered together and the id is a suffix of the key.
//
// WHY THIS IS AN ALL-MATCH SEARCH RATHER THAN A GREEDY SCAN, which is the
// whole of issue #810. What stood here before was a greedy left-to-right scan
// with a single committed continuation chain, and it was point-fixed four times
// — contiguous-only matching; skipping the bytes a fragmented match preserved;
// redacting only the first place a hop could resume; keeping one match per
// position by length — with a leak of the same ordering-dependent shape turning
// up after each one. PR #805's second security audit then reproduced two more,
// with fabricated values:
//
//   1. A registered value that STARTED INSIDE an earlier match survived. The
//      scan resumed at the smallest first-fragment end among the matches at a
//      position, which still skipped every offset inside that fragment — so
//      `first-value-ABCDEFGH` and `ABCDEFGH-second-value-tail`, scanned over
//      their concatenation, left `[REDACTED-CREDENTIAL]-second-value-tail`.
//   2. A DECOY continuation suppressed a real one and then NOTHING was redacted
//      at all, because the chain followed `candidates.first()` and gave up if
//      that path dead-ended.
//
// Collecting candidates is not the same as searching exhaustively while one
// candidate still decides whether any result exists. So the search below has no
// cursor and no committed chain:
//
//   * NO OFFSET IS SKIPPED. `OccurrenceIndex` walks every byte offset of the
//     artifact once and records every position of every `MIN_WRAP_FRAGMENT`-byte
//     window any registered value needs, so a start is never missed because an
//     earlier match consumed the offset.
//   * Every non-empty registered value is searched INDEPENDENTLY over the whole
//     input, so the result is a union over the registered set. That is what
//     makes it MONOTONIC: for registered sets `A ⊆ B`, every byte redacted under
//     `A` is redacted under `B` — and if `B` exhausts the budget where `A` did
//     not, the artifact is withheld whole, which redacts more rather than less.
//     The greedy scan did not have the property — a value added to the set could
//     take the chain and step over another value's interior start — and
//     `TuiDeck::artifact_redactions` unions two sets, so the absence was
//     reachable inside one test.
//     `enlarging_the_registered_set_never_removes_a_redaction` asserts it.
//   * Continuations are explored as a bounded DAG over states
//     `(bytes consumed, cursor)`, DEDUPLICATED on that pair, so two paths that
//     arrive at the same place are explored once. Ranges are emitted only from
//     states that lie on a COMPLETE path — one that reproduces the whole value
//     — plus every alternate candidate at such a state, for the reason
//     `hop_candidates` gives.
//   * The search FAILS CLOSED, on all three of the things that can grow.
//     `match_step_budget` bounds the search, `MAX_INDEX_OCCURRENCES` bounds the
//     artifact side of the index and `MAX_INDEX_NEEDLES` the registered-set
//     side; when any is exhausted the scan refuses, and the callers replace the
//     WHOLE artifact with `RECORDING_CREDENTIAL_SCAN_REFUSAL` rather than
//     writing bytes nothing looked at. The step budget is charged INSIDE the
//     candidate enumeration rather than after it, so a refusal cannot be
//     preceded by one call spending most of an artifact's allowance.
//
// WHY THIS IS NOT A SUBSEQUENCE SEARCH, which is the failure mode a naive
// version of this has: "match, skip anything, match again" finds almost any
// string in almost any text. The two constants below are what keep it honest —
// a minimum of eight exact bytes per hop, and a hard ceiling on how far one hop
// may look. A contiguous occurrence still produces exactly one range, so this is
// a strict superset of the byte-exact matcher it replaces.
//
// WHAT THIS DOES NOT CLAIM. Start with the framing, because every doc that
// described this as "the last thing between a key and a published video" was
// overstating it: **this is a BLOCKLIST and it is best-effort.** It can only
// remove values something registered. The named limits that survive the rewrite
// are about the FLOOR and the BOUNDS rather than about ordering:
//
//   * A run of credential bytes shorter than `MIN_WRAP_FRAGMENT` can survive
//     when it is not itself the tail of a complete path — the six-byte
//     remainder of a 102 / 6 break is the measured case.
//   * A run that IS at least `MIN_WRAP_FRAGMENT` bytes but sits on no complete
//     path is not redacted either, because nothing reproduced the whole value
//     through it. Eight bytes of a 108-character key is not the leak this seam
//     exists to stop, and the alternative — redacting every occurrence of every
//     eight-byte window of every registered value — would replace unrelated
//     rendered text wherever a human-readable registered value shares a window
//     with it. See `MIN_WRAP_FRAGMENT` on how wide the registered population
//     actually is.
//   * A value whose fragments are separated by something OTHER than a row
//     transition, or by more than `MAX_WRAP_GAP` bytes, is not bridged. Both
//     bounds are deliberate and are what keep this from degenerating into a
//     subsequence search (below); they are limits all the same.
//   * A registered value longer than `MAX_CHAINED_VALUE` is matched
//     CONTIGUOUSLY ONLY. That bounds the continuation search's recursion depth,
//     and at 8 KiB it is three orders of magnitude past any credential this
//     harness registers.
//
// What else stands between a credential and whoever receives a shared artifact
// is the judgement of the person sharing it.
//
// WHAT IT DOES GUARANTEE, verified rather than argued. Every range constructed
// here reproduces registered credential bytes exactly — a start range is a
// common prefix of the value, every hop range is an exact run of the value's
// remaining bytes — and `merge_redaction_ranges` merges only strict overlaps and
// never fills gaps. So it OVER-redacts rather than mis-redacts: it can obscure a
// coincidental fragment of a panic, it cannot replace arbitrary bytes it did not
// match — with the one exception it announces, a refused scan, which replaces
// the artifact whole and says so. And it removes the realistic geometries a
// terminal produces, which is what it was built for.
//
// COST. The greedy scan re-read up to `MAX_WRAP_GAP` bytes per hop, which made a
// realistic 2.1 MB artifact holding one rendered credential document cost
// ~162 ms and 1.6 MB of repeated shared eight-byte prefixes cost ~25 SECONDS —
// an availability problem on an artifact dump, since `.cast` history is not
// size-bounded. The index replaces those sweeps with one linear pass over the
// artifact plus a binary search per hop with a full-length continuation — a
// SHORT TAIL still walks the gap, stopping at the first place it resumes.
// `credential_redaction_scan` carries the re-measured figures.

/// The shortest run of credential bytes a wrapped match accepts as a fragment,
/// other than the final one.
///
/// This is the whole safety bound. A false positive would need eight
/// consecutive bytes of a real credential to appear by chance AND then chain
/// into the rest of it across a row transition, which is not something that
/// happens to base64-shaped secrets.
///
/// The final fragment is exempt because the tail is exactly what wrapping
/// leaves short — the 102 / 6 break above. By the time the matcher is looking at
/// those six bytes it has already reproduced 102, so the coincidence argument is
/// already spent.
///
/// "Base64-shaped secrets" is the honest scope of that argument, and the
/// registered population is wider than that. [`collect_credential_values`]
/// registers every auth-document string of 16 characters or more, sensitive
/// field name or not, so human-readable values — a URL, an account label, a
/// model name — are registered too, and those genuinely can share an eight-byte
/// prefix with unrelated rendered text. Kept at eight deliberately: the cost of
/// the false positive is bounded and diagnostic-only, because the matcher
/// replaces the matching runs and leaves the layout between them, so the damage
/// is an obscured fragment of a panic rather than a destroyed one — whereas the
/// cost of raising the floor is a missed 102 / 6 tail, which is the leak this
/// whole seam exists to stop. Narrowing what `collect_credential_values`
/// registers would be the fix if this ever bites; it is deliberately not made
/// here for AUTH documents, because a registered value that stops being
/// registered stops being redacted, and that trade wants a measurement rather
/// than a guess. It IS narrowed for `~/.claude/settings.json`, and that is not
/// an exception to the reasoning but the same reasoning with a different input:
/// a configuration document is mostly long strings that are not secrets
/// (`permissions.allow` rules, a model id, a `statusLine` command), so there the
/// floor buys nothing and charges a scan pass per string plus the readability of
/// every grid. See [`CredentialScope`].
pub(crate) const MIN_WRAP_FRAGMENT: usize = 8;

/// The longest run of bytes one hop will bridge, and therefore the bound on how
/// far this scan can wander.
///
/// One hop is "the rest of this row, plus the next row up to where the value
/// resumes" — at most two rows. Four kibibytes covers two rows of a 500-column
/// terminal even when every cell is a three-byte box-drawing character, and one
/// frame's worth of the deck's escape traffic in a `.cast`. It is a bound rather
/// than a measurement: the point is that the scan cannot go quadratic on a
/// multi-megabyte stream.
const MAX_WRAP_GAP: usize = 4096;

/// How much search one artifact may buy before the scan REFUSES: a floor, plus
/// [`MATCH_STEPS_PER_BYTE`] per input byte.
///
/// A step is one candidate examined, one start considered, or eight bytes
/// compared. Making the budget proportional to the input states the property
/// being defended rather than a number someone liked: **the scan may do a
/// constant amount of work per byte of artifact and no more.** That is exactly
/// what the greedy scan lost — every occurrence of a shared prefix paid a full
/// [`MAX_WRAP_GAP`] sweep, so 1.6 MB of them cost 25 seconds — and it is what a
/// fixed ceiling would fail to express, since it would refuse a large ordinary
/// artifact and accept a small quadratic one.
///
/// One budget covers the WHOLE registered set rather than one per value, so a
/// set that grows cannot buy more search. That is the direction that keeps the
/// bound honest, and it is why the per-byte allowance has room in it:
/// [`credential_redaction_scan`] records the densest shape measured — a 2 MB
/// artifact packed with a rendered credential document every 140 bytes — at
/// 1.19 M steps for a two-value set, against a budget of 8.4 M.
///
/// The floor is what keeps a SMALL artifact scannable: a panic message is a few
/// hundred bytes, and per-byte alone would refuse it for doing any work at all.
pub(crate) fn match_step_budget(len: usize) -> usize {
    MIN_MATCH_STEPS.saturating_add(len.saturating_mul(MATCH_STEPS_PER_BYTE))
}

/// How much work one byte of artifact buys. See [`match_step_budget`].
const MATCH_STEPS_PER_BYTE: usize = 4;

/// The longest registered value whose fragments are CHAINED across rows.
/// Anything longer is matched contiguously only.
///
/// The continuation search recurses once per hop and a hop consumes at least
/// [`MIN_WRAP_FRAGMENT`] bytes, so its depth is bounded by
/// `value.len() / MIN_WRAP_FRAGMENT` — around a thousand frames at this limit,
/// which is a few hundred kibibytes of stack. Without a bound, a registered
/// value of a few hundred kibibytes would overflow the stack inside the panic
/// seam, which is the one place in this harness that must not itself crash.
///
/// Eight kibibytes is three orders of magnitude above any credential this
/// harness registers (an Anthropic key is 108 bytes, a Claude OAuth token 128),
/// so what it actually catches is a MIS-REGISTRATION — a whole configuration
/// blob picked up as one JSON string by [`collect_credential_values`], which has
/// no upper length filter. Such a value keeps byte-exact redaction, which is all
/// that was ever realistic for it: a value this long is broken into hundreds of
/// pieces by any terminal that renders it, and chaining across them is not a
/// geometry anyone has seen.
const MAX_CHAINED_VALUE: usize = 8192;

/// The floor of [`match_step_budget`] — so a small artifact is not refused
/// merely for being small. A panic message, a `fixture.toml` and a single grid
/// are all in the hundreds-to-thousands of bytes, where the per-byte allowance
/// alone would buy almost no search.
const MIN_MATCH_STEPS: usize = 1 << 16;

/// How many windows the REGISTERED SET may contribute to the index before the
/// scan REFUSES.
///
/// [`MAX_INDEX_OCCURRENCES`] bounds the artifact side of the index and nothing
/// bounded the pattern side: [`collect_credential_values`] accepts an unbounded
/// number of values with no upper length filter, so a large registration could
/// build a huge map and walk it before either the search budget or the
/// occurrence cap was consulted — including on a two-hundred-byte panic message,
/// where the seam is supposed to be cheap. Checked BEFORE anything is inserted,
/// so the refusal is reached rather than raced.
///
/// A quarter of a million windows is a quarter of a megabyte of registered
/// credential material. The set a real lane-2 run registers is under two
/// thousand.
const MAX_INDEX_NEEDLES: usize = 1 << 18;

/// How many index entries one artifact may hold before the scan REFUSES.
///
/// The index records a position for every occurrence of every
/// [`MIN_WRAP_FRAGMENT`]-byte window any registered value contains, so its size
/// is bounded by the input for a credential-shaped value and unbounded only if a
/// registered value's windows are ubiquitous in the artifact. Refusing there is
/// the right direction: a "credential" whose eight-byte windows appear a million
/// times in one recording is either an adversarial artifact or a registration
/// mistake, and both are cases for withholding the artifact rather than
/// writing it.
const MAX_INDEX_OCCURRENCES: usize = 1 << 21;

/// Bytes that mean "the writer moved to another row" — the only thing that
/// licenses bridging a gap at all.
///
/// `\n` is the grid case. `vt100::Screen::contents()` joins rows with it EXCEPT
/// for a row the terminal itself auto-wrapped, which it deliberately leaves
/// unbroken — and that exception is why this is needed rather than why it is
/// not. ratatui never lets a terminal auto-wrap; it positions the cursor per
/// row. Measured both ways at 120 columns: an auto-wrapped render leaves a
/// 108-character key contiguous, and the same content painted row by row, the
/// way the deck paints it, splits it 102 / 6.
///
/// `0x1b` is that same event one layer down, in `full-stream.cast`, where the
/// row change is a cursor-position CSI.
fn is_row_transition(byte: u8) -> bool {
    matches!(byte, b'\n' | b'\r' | 0x1b)
}

/// How many leading bytes of `wanted` `data[cursor..]` reproduces.
///
/// Written over slice iterators rather than over an index range because it is
/// the innermost loop of the whole scan and these tests build unoptimised, where
/// the bounds check per indexed access is not free.
fn common_prefix_len(data: &[u8], cursor: usize, wanted: &[u8]) -> usize {
    data.get(cursor..)
        .unwrap_or_default()
        .iter()
        .zip(wanted)
        .take_while(|(here, there)| here == there)
        .count()
}

/// The fixed-size window the multi-pattern index is keyed by.
type Needle = [u8; MIN_WRAP_FRAGMENT];

/// Every position of every window the registered set can ask about, plus every
/// row transition — the overlap-preserving multi-pattern scan issue #810 asks
/// for, built once per artifact.
///
/// Overlap-preserving is the load-bearing word: an occurrence is recorded at
/// EVERY offset where a window matches, so nothing is hidden because a longer
/// match covered the offset. That is the property the greedy scan lacked, and
/// the one that lets the search examine every byte offset without paying the
/// [`MAX_WRAP_GAP`] re-read per hop that made the adversarial shape cost 25
/// seconds.
struct OccurrenceIndex {
    /// Ascending positions, per window. A window with no entry never occurs.
    positions: HashMap<Needle, Vec<usize>>,
    /// Ascending positions of every [`is_row_transition`] byte, so "where does
    /// the next row start" is a binary search rather than a scan.
    transitions: Vec<usize>,
}

/// A 64 Kibit superset filter over the needles' first FOUR bytes, so the index
/// build hashes almost nothing.
///
/// This is not an optimisation looking for a problem. The build walks every byte
/// of the artifact, and a per-BYTE prefilter is far too coarse for base64-shaped
/// material: the 242 windows of one fabricated token pair open with several
/// dozen distinct bytes, most of them ordinary letters and digits, so most of a
/// rendered artifact passed it and paid a `HashMap` probe. Measured on a 2.1 MB
/// realistic artifact in the unoptimised profile the tests run in, that was
/// **3.5 s** — worse than the greedy scan this replaces, for a search whose own
/// cost is 51 steps. Four bytes takes the false-positive rate to roughly
/// `needles / 65536`, and the same artifact to the tens of milliseconds.
///
/// A superset filter can only cost time, never coverage: a set bit means "probe
/// the map", and a clear bit means those four bytes open no needle at all.
struct NeedleFilter {
    bits: Vec<u64>,
}

impl NeedleFilter {
    const SLOTS: usize = 1 << 16;

    fn new() -> Self {
        Self {
            bits: vec![0u64; Self::SLOTS / 64],
        }
    }

    /// The four bytes as the build loop carries them: little-endian, so the
    /// EARLIEST of the four is the low byte and a rolling `>> 8` keeps it that
    /// way without re-reading the input.
    fn window_of(bytes: &[u8]) -> u32 {
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    }

    fn slot(window: u32) -> usize {
        // Bits 16..32 of a Fibonacci-hashed product: the cheapest mixing that
        // does not leave consecutive four-byte windows in adjacent slots.
        ((window.wrapping_mul(0x9E37_79B1) >> 16) as usize) & (Self::SLOTS - 1)
    }

    fn insert(&mut self, window: u32) {
        let slot = Self::slot(window);
        self.bits[slot >> 6] |= 1 << (slot & 63);
    }

    fn may_open_a_needle(&self, window: u32) -> bool {
        let slot = Self::slot(window);
        self.bits[slot >> 6] >> (slot & 63) & 1 == 1
    }
}

impl OccurrenceIndex {
    /// `None` when the artifact would need more than [`MAX_INDEX_OCCURRENCES`]
    /// entries — the fail-closed direction.
    fn build(data: &[u8], patterns: &[&[u8]]) -> Option<Self> {
        // A value past `MAX_CHAINED_VALUE` never hops, so `hop_candidates` is
        // never asked about any window of it but the first — indexing the rest
        // would be pure cost.
        let windows_of = |pattern: &[u8]| match pattern.len() > MAX_CHAINED_VALUE {
            true => 1,
            false => pattern.len().saturating_sub(MIN_WRAP_FRAGMENT - 1),
        };
        let needles: usize = patterns.iter().map(|pattern| windows_of(pattern)).sum();
        if needles > MAX_INDEX_NEEDLES {
            return None;
        }

        let mut positions: HashMap<Needle, Vec<usize>> = HashMap::new();
        let mut filter = NeedleFilter::new();
        for pattern in patterns {
            for window in pattern.windows(MIN_WRAP_FRAGMENT).take(windows_of(pattern)) {
                let key: Needle = window.try_into().expect("windows() yields exact chunks");
                filter.insert(NeedleFilter::window_of(&key));
                positions.entry(key).or_default();
            }
        }

        // ONE pass, with the four-byte window rolled rather than re-read. Both
        // are here because this loop is the artifact's per-byte cost and the
        // tests build unoptimised: a second pass for the transitions, or a fresh
        // four-byte read per offset, each cost a few hundred milliseconds on a
        // 2.1 MB artifact whose search itself is 51 steps.
        let mut transitions = Vec::new();
        let mut window: u32 = 0;
        let mut recorded = 0usize;
        let last_start = data.len().saturating_sub(MIN_WRAP_FRAGMENT);
        for (index, byte) in data.iter().enumerate() {
            if is_row_transition(*byte) {
                transitions.push(index);
            }
            window = (window >> 8) | ((*byte as u32) << 24);
            // The window now spans `index - 3 ..= index`, so it opens at
            // `index - 3` — and a needle needs `MIN_WRAP_FRAGMENT` bytes after
            // that.
            let Some(start) = index
                .checked_sub(3)
                .filter(|at| data.len() >= MIN_WRAP_FRAGMENT && *at <= last_start)
            else {
                continue;
            };
            if !filter.may_open_a_needle(window) {
                continue;
            }
            let key: Needle = data[start..start + MIN_WRAP_FRAGMENT]
                .try_into()
                .expect("the slice is exactly one needle wide");
            if let Some(list) = positions.get_mut(&key) {
                list.push(start);
                recorded += 1;
                if recorded > MAX_INDEX_OCCURRENCES {
                    return None;
                }
            }
        }
        Some(Self {
            positions,
            transitions,
        })
    }

    /// Every position of `needle`, ascending.
    fn occurrences(&self, needle: &Needle) -> &[usize] {
        self.positions.get(needle).map_or(&[], Vec::as_slice)
    }

    /// Positions of `needle` in `lo..hi`, ascending.
    fn occurrences_in(&self, needle: &Needle, lo: usize, hi: usize) -> &[usize] {
        let all = self.occurrences(needle);
        let from = all.partition_point(|at| *at < lo);
        let to = all.partition_point(|at| *at < hi);
        &all[from..to]
    }

    /// The first row transition at or after `from`, if there is one.
    fn next_transition(&self, from: usize) -> Option<usize> {
        let at = self
            .transitions
            .partition_point(|position| *position < from);
        self.transitions.get(at).copied()
    }
}

/// Every place after a row transition, within [`MAX_WRAP_GAP`] of `gap_start`,
/// where `remaining` resumes — as `(position, run length)`, ascending.
///
/// ALL of them, not the first: the search explores every one as its own
/// continuation, which is what stops a decoy from suppressing a real
/// continuation (issue #810's leak 2). And all of them are REDACTED when the
/// state they leave is on a complete path, for a reason that is a property of
/// the registered set rather than a hypothetical: a registered value can be a
/// SUFFIX of another registered value. An Anthropic key and the 20-character
/// response id Claude Code's approval prompt paints are exactly that pair, and
/// [`api_key_recording_redactions`] always registers them together — so the run
/// that resumes the key on the next row ALSO occurs, a few characters earlier,
/// inside a response id rendered on that row. Whichever one a path follows, both
/// are runs that reproduce credential bytes exactly, so both are redacted. There
/// is no way to tell them apart and no need to.
///
/// A candidate is recorded only when it reproduces a FULL
/// [`MIN_WRAP_FRAGMENT`]. A SHORT TAIL — fewer than that many bytes left, the
/// 102 / 6 break's six-byte remainder — is exempt from the floor, because the
/// coincidence argument was already spent on the 102 bytes before it. It is not
/// evidence on its own though, so a short tail yields only the FIRST place it
/// resumes: every such place completes the value by construction, so taking one
/// loses no match, while taking all of them would redact every occurrence of a
/// six- or one-byte string in the artifact.
fn hop_candidates(
    data: &[u8],
    index: &OccurrenceIndex,
    gap_start: usize,
    remaining: &[u8],
    spent: &mut usize,
    budget: usize,
) -> Option<Vec<(usize, usize)>> {
    let limit = data.len().min(gap_start.saturating_add(MAX_WRAP_GAP));
    let Some(crossed) = index.next_transition(gap_start).filter(|at| *at < limit) else {
        return Some(Vec::new());
    };
    // The transition byte itself is never a candidate, and a candidate must sit
    // after one — so the window opens one byte past the first transition.
    let from = crossed + 1;
    let mut found = Vec::new();
    if remaining.len() >= MIN_WRAP_FRAGMENT {
        let needle: Needle = remaining[..MIN_WRAP_FRAGMENT]
            .try_into()
            .expect("the slice is exactly one needle wide");
        for at in index.occurrences_in(&needle, from, limit) {
            *spent += 1;
            if *spent > budget {
                return None;
            }
            if is_row_transition(data[*at]) {
                continue;
            }
            let run = common_prefix_len(data, *at, remaining);
            *spent += run / MIN_WRAP_FRAGMENT;
            if *spent > budget {
                return None;
            }
            found.push((*at, run));
        }
    } else {
        // Below the index's window width, so this walks the gap — but it stops
        // at the first hit, which is the only one a short tail contributes.
        for at in from..limit {
            *spent += 1;
            if *spent > budget {
                return None;
            }
            if is_row_transition(data[at]) {
                continue;
            }
            if common_prefix_len(data, at, remaining) == remaining.len() {
                found.push((at, remaining.len()));
                break;
            }
        }
    }
    Some(found)
}

/// One state of the continuation search, memoised so a value that can be
/// reached two ways is explored once.
struct HopState {
    /// Every place this state can resume at, and how much of the value each
    /// reproduces. Cached rather than recomputed because both passes over the
    /// DAG — "can this complete" and "write the ranges" — need the same list,
    /// and recomputing it charged the budget three times for one hop.
    candidates: Vec<(usize, usize)>,
    /// Whether some path from here reproduces the rest of the value.
    completes: bool,
}

/// The exhaustive continuation search for ONE registered value over one
/// artifact.
///
/// States are `(bytes consumed, cursor)` and are deduplicated on that pair, so
/// the exponential blow-up a backtrack-free chain used to avoid by GUESSING is
/// avoided by memoisation instead. `completes` answers "can the whole value be
/// reproduced from here"; `emit` then walks only the states that can, so a range
/// is written because some path reproduced the ENTIRE value through it.
struct ValueSearch<'a> {
    data: &'a [u8],
    index: &'a OccurrenceIndex,
    value: &'a [u8],
    states: HashMap<(usize, usize), HopState>,
    /// The RUNNING TOTAL for this artifact, including the values searched before
    /// this one — the budget is shared across the whole registered set, so a set
    /// of a hundred values cannot buy a hundred budgets.
    spent: usize,
}

impl<'a> ValueSearch<'a> {
    fn new(data: &'a [u8], index: &'a OccurrenceIndex, value: &'a [u8], spent: usize) -> Self {
        Self {
            data,
            index,
            value,
            states: HashMap::new(),
            spent,
        }
    }

    fn budget(&self) -> usize {
        match_step_budget(self.data.len())
    }

    /// `None` once the artifact's [`match_step_budget`] is gone, which
    /// propagates to a refusal rather than being read as "nothing found".
    fn spend(&mut self, steps: usize) -> Option<()> {
        self.spent += steps;
        (self.spent <= self.budget()).then_some(())
    }

    /// The memoised state at `(consumed, cursor)`, computing it if new.
    ///
    /// Inserted BEFORE the recursion with `completes: false`, so a state still
    /// in flight answers "no" rather than recursing forever. A hop always
    /// advances the cursor, so no path can revisit a state — the insert is what
    /// keeps that from being a claim nothing enforces.
    fn state(&mut self, consumed: usize, cursor: usize) -> Option<bool> {
        if consumed == self.value.len() {
            return Some(true);
        }
        if let Some(state) = self.states.get(&(consumed, cursor)) {
            return Some(state.completes);
        }
        // Charged and stopped INSIDE the enumeration rather than after it: a
        // dense candidate window is where the work is, so a budget consulted
        // only on the way out would let one call do most of an artifact's
        // allowance before the refusal it is supposed to trigger. The overshoot
        // that remains is one `common_prefix_len` — at most `MAX_CHAINED_VALUE`
        // byte comparisons — because a run is measured before it is charged.
        self.spend(1)?;
        let budget = self.budget();
        let candidates = hop_candidates(
            self.data,
            self.index,
            cursor,
            &self.value[consumed..],
            &mut self.spent,
            budget,
        )?;
        let count = candidates.len();
        self.states.insert(
            (consumed, cursor),
            HopState {
                candidates,
                completes: false,
            },
        );
        let mut completes = false;
        for position in 0..count {
            let (at, run) = self.states[&(consumed, cursor)].candidates[position];
            let next = consumed + run;
            if next < self.value.len() && run < MIN_WRAP_FRAGMENT {
                continue;
            }
            if self.state(next, at + run)? {
                completes = true;
            }
        }
        if let Some(state) = self.states.get_mut(&(consumed, cursor)) {
            state.completes = completes;
        }
        Some(completes)
    }

    /// Write every range reachable from a state that lies on a complete path.
    ///
    /// Alternates are written even when they dead-end: the caller has already
    /// established that this state completes, and every candidate at it
    /// reproduces the value's next bytes exactly — `hop_candidates` explains why
    /// telling the real continuation from the coincidental one is neither
    /// possible nor necessary. Recursion, unlike emission, follows only
    /// completing states, which is what bounds the walk.
    fn emit(&mut self, consumed: usize, cursor: usize, out: &mut Vec<(usize, usize)>) {
        let Some(state) = self.states.get(&(consumed, cursor)) else {
            return;
        };
        if !state.completes {
            return;
        }
        let candidates = state.candidates.clone();
        // Marked spent so a diamond in the DAG is written once. `completes` is
        // left as it is: it is the answer, and nothing re-reads the flag below.
        if let Some(state) = self.states.get_mut(&(consumed, cursor)) {
            state.candidates = Vec::new();
        }
        for (at, run) in candidates {
            let next = consumed + run;
            if next < self.value.len() && run < MIN_WRAP_FRAGMENT {
                continue;
            }
            out.push((at, at + run));
            if next < self.value.len() {
                self.emit(next, at + run, out);
            }
        }
    }

    /// Every range this value contributes, over every start the index offers.
    fn scan(&mut self, out: &mut Vec<(usize, usize)>) -> Option<()> {
        for start in self.starts()? {
            let head = common_prefix_len(self.data, start, self.value);
            self.spend(1 + head / MIN_WRAP_FRAGMENT)?;
            if head == self.value.len() {
                // A contiguous occurrence is one range, which is what makes
                // this a strict superset of byte-exact matching.
                out.push((start, start + head));
                continue;
            }
            if head < MIN_WRAP_FRAGMENT {
                continue;
            }
            if self.value.len() > MAX_CHAINED_VALUE {
                // Contiguous-only past this length — see `MAX_CHAINED_VALUE`.
                continue;
            }
            let cursor = start + head;
            if self.state(head, cursor)? {
                out.push((start, cursor));
                self.emit(head, cursor, out);
            }
        }
        Some(())
    }

    /// Every offset the value could begin at, ascending.
    ///
    /// A value at least one needle wide comes from the index, which records
    /// EVERY offset its opening window occurs at — the "examine every byte
    /// offset" requirement, paid for once per artifact instead of once per
    /// position. A shorter value cannot chain at all (a first fragment has to be
    /// a full [`MIN_WRAP_FRAGMENT`] or the whole value), so only its contiguous
    /// occurrences matter and a direct walk finds them.
    fn starts(&mut self) -> Option<Vec<usize>> {
        if self.value.len() >= MIN_WRAP_FRAGMENT {
            let needle: Needle = self.value[..MIN_WRAP_FRAGMENT]
                .try_into()
                .expect("the slice is exactly one needle wide");
            // Charged before the copy, so an artifact dense enough to blow the
            // budget refuses instead of allocating the list first.
            self.spend(self.index.occurrences(&needle).len())?;
            return Some(self.index.occurrences(&needle).to_vec());
        }
        self.spend(self.data.len() / MIN_WRAP_FRAGMENT)?;
        let mut starts = Vec::new();
        for at in 0..self.data.len() {
            if self.data[at] == self.value[0]
                && common_prefix_len(self.data, at, self.value) == self.value.len()
            {
                starts.push(at);
            }
        }
        Some(starts)
    }
}

/// Sort and coalesce, so the ranges come back ascending and non-overlapping —
/// what both consumers rely on.
///
/// Overlaps are ordinary rather than a defect: the same bytes can be claimed by
/// two registered values, or by a value and an alternate candidate inside it.
/// Strictly overlapping ranges coalesce; two that merely TOUCH are left as two,
/// which is what a scan that found two adjacent credentials always produced.
fn merge_redaction_ranges(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match merged.last_mut() {
            Some(last) if start < last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// What one scan produced: the ranges to replace, or a REFUSAL.
///
/// The refusal is the fail-closed half of issue #810. A budget that returned the
/// ranges it had found so far would write the bytes it never looked at, which is
/// exactly the failure the budget exists to prevent — so it is a separate
/// outcome the callers must handle, not an empty result they can mistake for
/// "nothing to redact".
pub(crate) enum RedactionScan {
    /// Ascending, non-overlapping.
    Ranges(Vec<(usize, usize)>),
    /// The search cost budget was exhausted. Replace the WHOLE artifact.
    Refused,
}

/// Locate the byte ranges to replace: an ALL-MATCH search over every registered
/// value, independently, at every offset.
///
/// Matching bytes before JSON/asciinema encoding also catches secrets that
/// contain characters the artifact format would escape.
///
/// One value can contribute SEVERAL ranges — see the block above. The bytes
/// between them are deliberately left in the artifact: in a grid they are the
/// newline, the pane border and the neighbouring column, and in a `.cast` they
/// are the escape sequences that keep it replayable. LEFT IN THE ARTIFACT IS NOT
/// LEFT UNREAD: the index walks every byte offset, so a value rendered inside
/// another value's gap — or inside its match — is looked for at that offset like
/// any other. Issue #785's second round and issue #810's leak 1 were both that
/// distinction going wrong under a cursor, and there is no cursor here to get it
/// wrong.
///
/// COST, measured on this build in the unoptimised profile the tests run in,
/// with the fabricated 128-byte `accessToken`/`refreshToken` pair registered —
/// two values sharing an eight-byte prefix, which is the pair that made the
/// greedy scan's numbers what they were. Two runs of each on an otherwise idle
/// 16-core box:
///
/// | shape | greedy scan | this search | steps |
/// | --- | --- | --- | --- |
/// | realistic 2.1 MB artifact, one rendered credential document | 162 ms | 0.35–0.59 s | 51 |
/// | 2 MB packed with that document every 140 bytes | 3.61 s | 5.5–6.0 s | 1 185 748 |
/// | 1.6 MB of repeated shared eight-byte prefixes that never chain | 25.30 s | 2.3–2.7 s | 400 000 |
///
/// Read the first two rows honestly: they got SLOWER, by roughly 2x and 1.6x.
/// Both are the price of exhaustiveness — every offset is a start for every
/// value now, and the packed row emits 15 720 ranges where the greedy scan
/// emitted a fraction of that. The realistic row's cost is almost entirely
/// [`OccurrenceIndex::build`]'s single pass over the artifact, since the search
/// on it is 51 steps; `NeedleFilter` is what keeps that pass in this range
/// rather than at the 3.5 s a per-byte prefilter cost.
///
/// The third row is the one issue #810 called unacceptable as a general
/// artifact-dump cost, and it is where the design pays for itself: an agent that
/// can render the prefix can produce far more than 1.6 MB, and `.cast` history
/// is not size-bounded. The index is what removes it — a hop is a binary search
/// into a precomputed occurrence list rather than a [`MAX_WRAP_GAP`] re-read —
/// and [`match_step_budget`] is what bounds whatever the index does not.
pub(crate) fn credential_redaction_scan(data: &[u8], credentials: &[String]) -> RedactionScan {
    match credential_redaction_search(data, credentials).0 {
        Some(ranges) => RedactionScan::Ranges(ranges),
        None => RedactionScan::Refused,
    }
}

/// What one scan of this artifact SPENDS, against its [`match_step_budget`] —
/// reported whether or not the scan refused.
///
/// Exposed because a step count is deterministic and a wall time is not: the
/// cost regression this guards — a hop that goes back to re-reading
/// [`MAX_WRAP_GAP`] bytes — shows up as an order-of-magnitude change in steps on
/// a machine of any speed, under any load, in a test that can therefore assert
/// on it. Reported on a REFUSAL too, because the other thing worth asserting is
/// how far a refused scan overshot before it stopped, which is the difference
/// between charging the budget inside the candidate enumeration and charging it
/// after. `the_measured_artifact_shapes_scan_inside_the_budget` and
/// `a_refused_scan_stops_inside_the_candidate_enumeration` respectively.
pub(crate) fn credential_scan_spend(data: &[u8], credentials: &[String]) -> usize {
    credential_redaction_search(data, credentials).1
}

/// The search itself: the ranges (or `None` on a refusal), and what it spent.
fn credential_redaction_search(
    data: &[u8],
    credentials: &[String],
) -> (Option<Vec<(usize, usize)>>, usize) {
    let mut patterns: Vec<&[u8]> = Vec::new();
    for value in credentials {
        let bytes = value.as_bytes();
        if !bytes.is_empty() && !patterns.contains(&bytes) {
            patterns.push(bytes);
        }
    }
    if patterns.is_empty() || data.is_empty() {
        return (Some(Vec::new()), 0);
    }
    let Some(index) = OccurrenceIndex::build(data, &patterns) else {
        return (None, 0);
    };
    let mut ranges = Vec::new();
    let mut steps = 0;
    for pattern in &patterns {
        let mut search = ValueSearch::new(data, &index, pattern, steps);
        let outcome = search.scan(&mut ranges);
        steps = search.spent;
        if outcome.is_none() {
            return (None, steps);
        }
    }
    (Some(merge_redaction_ranges(ranges)), steps)
}

/// The ranges view of [`credential_redaction_scan`], with a refusal spelled as
/// "every byte" — which is what the callers do with it.
pub(crate) fn credential_redaction_ranges(
    data: &[u8],
    credentials: &[String],
) -> Vec<(usize, usize)> {
    match credential_redaction_scan(data, credentials) {
        RedactionScan::Ranges(ranges) => ranges,
        RedactionScan::Refused if data.is_empty() => Vec::new(),
        RedactionScan::Refused => vec![(0, data.len())],
    }
}

/// Replace every registered credential in `data`, or — when the scan refuses —
/// replace `data` ENTIRELY.
///
/// The refusal branch is the fail-closed half of issue #810: a partial scan's
/// ranges would be written alongside the bytes it never reached, which is the
/// leak the budget exists to stop rather than a degraded version of avoiding it.
pub(crate) fn redact_known_credentials_bytes(data: &[u8], credentials: &[String]) -> Vec<u8> {
    let ranges = match credential_redaction_scan(data, credentials) {
        RedactionScan::Ranges(ranges) => ranges,
        RedactionScan::Refused => return RECORDING_CREDENTIAL_SCAN_REFUSAL.to_vec(),
    };
    if ranges.is_empty() {
        return data.to_vec();
    }
    let mut redacted = Vec::with_capacity(data.len());
    let mut copied = 0;
    for (start, end) in ranges {
        redacted.extend_from_slice(&data[copied..start]);
        redacted.extend_from_slice(RECORDING_CREDENTIAL_REDACTION);
        copied = end;
    }
    redacted.extend_from_slice(&data[copied..]);
    redacted
}

pub fn redact_known_credentials_text(text: &str, credentials: &[String]) -> String {
    String::from_utf8_lossy(&redact_known_credentials_bytes(
        text.as_bytes(),
        credentials,
    ))
    .into_owned()
}

/// Redact against the concatenated PTY stream, then project the result back onto
/// the original timestamped events. A provider can split a token across two PTY
/// reads, so redacting each event independently would leave that token intact in
/// `full-stream.cast`.
pub(crate) fn redact_cast_events(events: &[CastEvent], credentials: &[String]) -> Vec<Vec<u8>> {
    let stream: Vec<u8> = events
        .iter()
        .flat_map(|event| event.data.iter().copied())
        .collect();
    let ranges = match credential_redaction_scan(&stream, credentials) {
        RedactionScan::Ranges(ranges) => ranges,
        // Fail closed across the WHOLE cast, not per event: the scan ran over
        // the concatenated stream, so there is no event it can vouch for. The
        // first event carries the notice and the rest come back empty, which
        // keeps the file a replayable asciinema v2 cast.
        RedactionScan::Refused => {
            return events
                .iter()
                .enumerate()
                .map(|(position, _)| match position {
                    0 => RECORDING_CREDENTIAL_SCAN_REFUSAL.to_vec(),
                    _ => Vec::new(),
                })
                .collect();
        }
    };
    if ranges.is_empty() {
        return events.iter().map(|event| event.data.clone()).collect();
    }

    let mut projected = Vec::with_capacity(events.len());
    let mut event_start = 0;
    let mut range_index = 0;
    for event in events {
        let event_end = event_start + event.data.len();
        while range_index < ranges.len() && ranges[range_index].1 <= event_start {
            range_index += 1;
        }
        let mut out = Vec::with_capacity(event.data.len());
        let mut copied = event_start;
        let mut index = range_index;
        while index < ranges.len() && ranges[index].0 < event_end {
            let (secret_start, secret_end) = ranges[index];
            if copied < secret_start {
                out.extend_from_slice(&stream[copied..secret_start.min(event_end)]);
            }
            if secret_start >= event_start {
                out.extend_from_slice(RECORDING_CREDENTIAL_REDACTION);
            }
            copied = secret_end.min(event_end).max(copied);
            index += 1;
        }
        if copied < event_end {
            out.extend_from_slice(&stream[copied..event_end]);
        }
        projected.push(out);
        event_start = event_end;
    }
    projected
}

// ---------------------------------------------------------------------------
// Diagnostic credential redaction (issue #502/#785 — audit finding S1)
// ---------------------------------------------------------------------------
//
// The redaction above covers every PERSISTED recording — `final-grid.txt`, its
// SVG, `fixture.toml` and the cross-event `full-stream.cast`. It does not cover
// the other place a rendered credential goes: CAPTURED TEST OUTPUT.
//
// That is not a theoretical second sink, it is the SAME sink reached by the
// same failure. `seed_claude_api_key_response` exists because an interactive
// Claude Code with a key in its environment stops on an approval prompt that
// renders the key's last 20 characters. If that seeding is absent, stale, or
// incompatible with a future Claude Code version, the prompt paints the suffix
// onto the grid — AND the agent then sits on the prompt forever, so the test
// dies at a PTY wait whose panic interpolates that same grid. The leak path and
// the panic path are one path. nextest renders that panic to the live console
// (which `--success-output=final` and failure output both surface) and stores it
// in the raw JUnit report — the first landing in the developer's own terminal
// scrollback, the second a file on that same machine, because lane 2 runs on no
// runner. So there is no masking layer downstream of either, and the one that
// exists where logs are rendered covers a registered secret's exact value,
// never a 20-character substring of it.
//
// WHY A PROCESS-GLOBAL PANIC HOOK rather than redaction on the accessors.
//
//   * The messages are built by the TESTS, in dozens of files, as
//     `assert!(cond, "…{grid}")` over a grid they already hold. No change to
//     `snapshot_grid()` reaches them, and redacting AT THE SOURCE would break
//     every assertion that legitimately matches on real content.
//   * The in-process worker paths have no `TuiDeck` at all, so no per-deck
//     redaction object can reach them BY CONSTRUCTION. `e2e_pi_orchestrator.rs`,
//     `e2e_delegate_work_done_chain.rs` and `e2e_codex_worker.rs` drive an
//     in-process daemon and read pane bytes straight off
//     `daemon.registry.snapshot(&agent_id)`, then interpolate those into
//     `assert!` messages. Those are exactly the paths `seed_claude_worker_home`
//     serves, and they are the ones the audit singled out as having no
//     redaction of any kind. A process-global store reaches them for free.
//
// So: raw snapshots stay raw for assertions, and the redaction happens at the
// OUTPUT SEAM — the one place every panic message in the process passes
// through on its way to stderr.
//
// IT REPLACES THE PREVIOUS HOOK RATHER THAN CHAINING TO IT, and that is the
// only correct choice: the hook it replaces is std's default, whose entire job
// is to print the UNREDACTED payload. Chaining would defeat the seam. Two
// consequences follow. First, the default hook honours libtest's output
// capture and this one does not — it writes to stderr unconditionally — so a
// panic message is no longer grouped under `---- <test> stdout ----`. That
// costs nothing here because every alias in `.cargo/config.toml` runs nextest,
// which is process-per-test and captures the process's stderr (verified: the
// message lands in nextest's `stderr ───` section and in the raw JUnit report,
// redacted, with thread, `file:line` and message shape intact). Second, a test
// that installs its own hook AFTER this one would silently un-install the seam;
// none does, and `no_test_installs_a_competing_panic_hook` below keeps it that
// way. Spawned threads need no special handling — `set_hook` is process-global.
//
// WHAT THIS DOES NOT COVER, stated plainly. A test that writes terminal content
// to stdout with `println!` bypasses the hook entirely. None does — and
// `no_test_prints_terminal_content_outside_the_redacting_panic_seam` in the unit
// tests below is a standing guard that keeps it that way, naming
// [`redact_credentials_for_output`] as the remedy for the day one legitimately
// needs to. It cannot cover a credential the harness never learns about: only
// values registered here are redacted, which is why every importer registers
// what it copied.
//
// A value the vt100 grid WRAPPED across a row boundary USED to be outside it
// too, on the reasoning that two substrings are not one. That was measured
// wrong for the case that matters and is fixed: at 120 columns an
// `ANTHROPIC_API_KEY=` line breaks a 108-character key 102 / 6 and its response
// id 14 / 6, so the whole credential was reconstructable out of a panic grid
// while neither registered pattern matched. `credential_redaction_scan` now
// bridges row transitions — see the block above it — and the same change covers
// `final-grid.txt`, its SVG and `full-stream.cast`, because all three go through
// that one function.

/// Every credential value this test PROCESS could render, in the exact form it
/// would be rendered in. Process-global because the sinks it protects are
/// (see above), and `OnceLock` rather than a `lazy_static` dependency.
static DIAGNOSTIC_REDACTIONS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

fn diagnostic_redaction_store() -> &'static Mutex<Vec<String>> {
    DIAGNOSTIC_REDACTIONS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Poison-tolerant lock. A poisoned mutex here means some thread panicked while
/// holding it; the contents are still a valid list of strings, and refusing to
/// redact because of it is the one outcome that must never happen.
fn lock_diagnostic_redactions() -> std::sync::MutexGuard<'static, Vec<String>> {
    diagnostic_redaction_store()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Longest first, then de-duplicated. The secondary sort by value is what makes
/// `dedup` exact: `dedup` only removes ADJACENT equals, so sorting by length
/// alone leaves two copies of the same string unmerged whenever a different
/// value of the same length sorts between them.
///
/// The ordering itself is now cosmetic. It was load-bearing while
/// `credential_redaction_ranges` kept one match per position and preferred the
/// longest value at a shared start; since issue #810 every registered value is
/// searched INDEPENDENTLY over the whole artifact and the results are unioned,
/// so no value can shadow another and the order they arrive in changes nothing.
/// De-duplication still earns its place — it keeps a repeated value from being
/// searched twice.
fn normalise_redactions(values: &mut Vec<String>) {
    values.retain(|value| !value.is_empty());
    values.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    values.dedup();
}

/// Install the redacting panic hook and register everything the AMBIENT
/// ENVIRONMENT already carries. Idempotent, cheap (an atomic load once
/// installed) and safe to call from anywhere — which is the point: it is called
/// from every harness entry that can either obtain terminal content or handle a
/// credential, so "a grid exists in this process" implies "the hook is
/// installed".
pub fn install_credential_redaction() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        // Collected BEFORE the lock is taken: nothing that can panic may run
        // inside the critical section, or a panic there would deadlock against
        // the very hook being installed.
        let mut ambient = Vec::new();
        if let Some(key) = anthropic_api_key() {
            ambient.extend(api_key_recording_redactions(&key));
        }
        if let Some(key) = openai_api_key() {
            ambient.push(key);
        }
        // The long-lived Claude token, from the variable only (MD1 fix round
        // 2, audit L2-1): its file is read by the explicit Claude import,
        // which registers the token before it writes it anywhere, so a test
        // that never imports Claude credentials never reads the file.
        if let Some(token) = claude_oauth_token_from_env() {
            ambient.push(token);
        }
        if let Ok(key) = std::env::var("GEMINI_API_KEY")
            && !key.trim().is_empty()
        {
            ambient.push(key);
        }
        {
            let mut store = lock_diagnostic_redactions();
            store.append(&mut ambient);
            normalise_redactions(&mut store);
        }
        // Issue #701: the baseline the panic-time load report is measured from.
        load_context::arm();
        std::panic::set_hook(Box::new(|info| {
            let payload = panic_payload_text(info.payload());
            let location = info
                .location()
                .map(ToString::to_string)
                .unwrap_or_else(|| "<unknown location>".to_string());
            let thread = std::thread::current()
                .name()
                .unwrap_or("<unnamed>")
                .to_string();
            let mut rendered = format_redacted_panic(&thread, &location, &payload);
            // Issue #701: machine-wide numbers only, nothing a test rendered, so
            // it carries no credential and needs no redaction pass.
            rendered.push_str(&load_context::failure_report());
            // Same shape the default hook produces, so a failure still reads
            // the way a contributor expects. A backtrace carries symbol names
            // rather than data, but it is redacted too — free, and one less
            // path to reason about.
            let backtrace = std::backtrace::Backtrace::capture();
            if backtrace.status() == std::backtrace::BacktraceStatus::Captured {
                rendered.push_str("\nstack backtrace:\n");
                rendered.push_str(&redact_credentials_for_output(&backtrace.to_string()));
            } else {
                rendered.push_str(
                    "\nnote: run with `RUST_BACKTRACE=1` environment variable to display a \
                     backtrace",
                );
            }
            eprintln!("{rendered}");
        }));
    });
}

/// Register credential values discovered at RUNTIME — the ones read out of an
/// imported auth document rather than out of the environment. Every importer
/// calls this with what it copied, so the coverage does not depend on the
/// caller being a `TuiDeck`.
pub fn register_diagnostic_redactions<I: IntoIterator<Item = String>>(values: I) {
    install_credential_redaction();
    // Drained outside the lock for the deadlock reason on the installer: the
    // iterator is caller-supplied and may run arbitrary code.
    let mut incoming: Vec<String> = values.into_iter().filter(|v| !v.is_empty()).collect();
    if incoming.is_empty() {
        return;
    }
    let mut store = lock_diagnostic_redactions();
    store.append(&mut incoming);
    normalise_redactions(&mut store);
}

/// Redact every registered credential out of text bound for stdout, stderr or a
/// panic message. Public so the one legitimate future `println!` of terminal
/// content has a correct way to exist; the guard test names it.
pub fn redact_credentials_for_output(text: &str) -> String {
    let values = lock_diagnostic_redactions().clone();
    if values.is_empty() {
        return text.to_string();
    }
    redact_known_credentials_text(text, &values)
}

/// The payload of a panic as a string, matching what the default hook renders.
fn panic_payload_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "Box<dyn Any>".to_string()
    }
}

/// The first line(s) of the hook's output, split out as a pure function so the
/// redaction of a panic message is unit-testable without panicking.
pub(crate) fn format_redacted_panic(thread: &str, location: &str, payload: &str) -> String {
    format!(
        "thread '{thread}' panicked at {location}:\n{}",
        redact_credentials_for_output(payload)
    )
}

// ---------------------------------------------------------------------------
// Terminal-capability query answering (PRD #227 M2)
// ---------------------------------------------------------------------------

/// Query the deck emits to detect the enhanced (kitty) keyboard protocol:
/// `ESC [ ? u` (report current progressive-enhancement flags). Written by
/// `crossterm::terminal::supports_keyboard_enhancement()`.
const QUERY_KITTY_FLAGS: &[u8] = b"\x1b[?u";
/// The second half of that probe: `ESC [ c` (primary device attributes, DA1).
const QUERY_DA1: &[u8] = b"\x1b[c";
/// Reply to [`QUERY_KITTY_FLAGS`]: `CSI ? 1 u` — "the terminal currently has
/// DISAMBIGUATE_ESCAPE_CODES set". crossterm treats ANY flags reply (even
/// `0`) as "the protocol is supported", so this is what makes the deck's
/// `supports_keyboard_enhancement()` return `Ok(true)` and push its flag.
const REPLY_KITTY_FLAGS: &[u8] = b"\x1b[?1u";
/// Reply to [`QUERY_DA1`]: a plain VT220-class DA1 response. crossterm parses
/// any `CSI ? … c` as `PrimaryDeviceAttributes` without inspecting the
/// attributes, and drains it from its queue right after the flags reply.
const REPLY_DA1: &[u8] = b"\x1b[?62;22c";
/// Longest query pattern above, in bytes — how much trailing context the
/// scan buffer must retain so a query split across two PTY reads still
/// matches.
const LONGEST_QUERY_LEN: usize = 4;

/// Answer the terminal-capability queries the deck writes to its tty, so its
/// startup probe returns immediately instead of blocking.
///
/// PRD #227 M2 made the deck call
/// `crossterm::terminal::supports_keyboard_enhancement()` at TUI startup. That
/// writes `ESC[?u ESC[c` to the tty and then blocks for up to **2000 ms**
/// waiting for a reply. A PTY that never answers costs every L2 test ~2 s of
/// its 10 s [`WAIT_TIMEOUT`] budget before the first frame paints — and leaves
/// the enhanced protocol disabled, so no e2e test could exercise the
/// modifier-aware forwarding path the PRD is about. Answering both halves
/// makes the probe return in milliseconds AND models a kitty-capable terminal,
/// which is the configuration the fix targets.
///
/// `scan` carries state across calls: unmatched bytes are consumed, and up to
/// `LONGEST_QUERY_LEN - 1` trailing bytes are retained so a query straddling
/// two reads is still found. Retained bytes are always match-free (the scan
/// below runs to exhaustion), so no query is ever answered twice.
pub(crate) fn answer_terminal_queries(chunk: &[u8], scan: &mut Vec<u8>, writer: &mut dyn Write) {
    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|w| w == needle)
            .filter(|_| !needle.is_empty())
    }

    scan.extend_from_slice(chunk);
    let mut reply: Vec<u8> = Vec::new();
    loop {
        // Answer in the order the queries appear on the wire, so the deck's
        // crossterm sees the flags reply before the DA1 terminator.
        let hit = [
            (
                find(scan, QUERY_KITTY_FLAGS),
                QUERY_KITTY_FLAGS,
                REPLY_KITTY_FLAGS,
            ),
            (find(scan, QUERY_DA1), QUERY_DA1, REPLY_DA1),
        ]
        .into_iter()
        .filter_map(|(pos, q, r)| pos.map(|p| (p, q.len(), r)))
        .min_by_key(|(pos, _, _)| *pos);
        let Some((pos, qlen, r)) = hit else { break };
        reply.extend_from_slice(r);
        scan.drain(..pos + qlen);
    }
    if scan.len() > LONGEST_QUERY_LEN - 1 {
        let cut = scan.len() - (LONGEST_QUERY_LEN - 1);
        scan.drain(..cut);
    }
    if !reply.is_empty() {
        let _ = writer.write_all(&reply);
        let _ = writer.flush();
    }
}

// ---------------------------------------------------------------------------
// L1 buffer-render helpers
// ---------------------------------------------------------------------------
//
// Shared by the in-process `TestBackend` render tests (`tests/render_*.rs`),
// which assert on a `ratatui::buffer::Buffer` rather than a PTY grid. Kept here
// so the button-bar and layout suites read a single copy (PRD #144 DRY).

/// Count the rows of `buffer` that carry any non-blank cell — i.e. how many
/// rows the rendered bar actually occupies. One row means the bar fit on a
/// single line; two or more means it wrapped (each extra row is one row the
/// dashboard must cede from its height budget for the bottom bar).
pub fn nonblank_rows(buffer: &ratatui::buffer::Buffer) -> usize {
    let area = buffer.area();
    (0..area.height)
        .filter(|&y| (0..area.width).any(|x| !buffer[(x, y)].symbol().trim().is_empty()))
        .count()
}

/// Join every row of a (possibly multi-row) bar buffer into one `\n`-separated
/// string, for a readable failure message. A wrapped button bar spreads its
/// full-label buttons across more than one row; each label stays contiguous
/// within a single row, so a `\n`-joined `.contains(label)` finds it without
/// crossing the boundary.
pub fn joined_rows(buffer: &ratatui::buffer::Buffer) -> String {
    let area = buffer.area();
    (0..area.height)
        .map(|y| {
            (0..area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------
// Box-drawing grid helpers
// ---------------------------------------------------------------------------
//
// Shared by every suite that reads a RENDERED grid (a vt100 PTY snapshot or a
// `joined_rows` buffer) and has to find, crop or bound a drawn box. Kept here
// as ONE copy because the alternative was measured and cost us: `a861c8d`
// promoted the selected deck card from a plain to a thick border and `eff6256`
// did the same to the focused pane, and each presentation change red-lined a
// different test file that had hardcoded the old glyph — issue #460. Two files
// had already grown near-identical copies of the pane-column scan below, which
// would have made the next such change a two-site edit where only one site got
// edited (review of #465, S1/S2).

/// One border weight's corner, horizontal and vertical glyphs — everything
/// needed to find a box's span on a row, to recognise its verticals, and to
/// bound the title fused into its top edge.
#[derive(Clone, Copy, Debug)]
pub struct BorderWeight {
    pub top_left: char,
    pub top_right: char,
    pub horizontal: char,
    pub vertical: char,
    pub bottom_left: char,
    pub bottom_right: char,
}

/// Every border weight a rendered box may use, in ratatui `BorderType` order.
///
/// The product paints only `Plain` and `Thick` today — `card_border_glyph`
/// (`src/ui.rs`) and `TerminalWidget::render` (`src/terminal_widget.rs`) both
/// return exactly those two, and `BorderType::Double` appears nowhere in
/// `src/`. `Double` is listed ANYWAY, deliberately, because every consumer of
/// this table is either a LOCATOR (find the box's column) or a
/// weight-AGNOSTIC extractor (require the same weight top and bottom), and for
/// both of those a weight they fail to recognise is a silent false negative,
/// not a caught defect. That is not hypothetical: the pane-column scan below
/// once pinned a single corner glyph and failed a mode switch that was working
/// correctly. Listing an unreachable weight costs one table row and never
/// weakens a same-weight coherence check — a card with a plain top and a thick
/// bottom is still rejected.
pub const BORDER_WEIGHTS: [BorderWeight; 3] = [
    BorderWeight {
        top_left: '┌',
        top_right: '┐',
        horizontal: '─',
        vertical: '│',
        bottom_left: '└',
        bottom_right: '┘',
    },
    BorderWeight {
        top_left: '┏',
        top_right: '┓',
        horizontal: '━',
        vertical: '┃',
        bottom_left: '┗',
        bottom_right: '┛',
    },
    BorderWeight {
        top_left: '╔',
        top_right: '╗',
        horizontal: '═',
        vertical: '║',
        bottom_left: '╚',
        bottom_right: '╝',
    },
];

/// Whether `ch` is any border weight's vertical glyph — the characters a
/// wrap-tolerant grid search has to drop, since a box's own left/right edges
/// are interposed into every row of text it contains.
pub fn is_box_vertical(ch: char) -> bool {
    BORDER_WEIGHTS.iter().any(|weight| weight.vertical == ch)
}

/// Whether `ch` is any border weight's horizontal glyph — the fill a box's top
/// and bottom edges are drawn with, and therefore what TERMINATES a title fused
/// into the top edge (`┏orchestrator [Z]━━━…┓`).
pub fn is_box_horizontal(ch: char) -> bool {
    BORDER_WEIGHTS.iter().any(|weight| weight.horizontal == ch)
}

/// Drop every whitespace run and box-drawing vertical from `text`, so a needle
/// that WRAPPED across rows still matches once the rows are joined.
///
/// A long line rendered into a box breaks at whatever column the box happens to
/// sit at, and each continuation row re-enters through the box's own left edge. A
/// needle straddling that wrap column is therefore absent from the row-joined
/// snapshot even though every character of it is on screen. Squeezing BOTH
/// haystack and needle makes the match independent of where the wrap fell, and of
/// whether the renderer re-flowed at a word boundary or hard-broke mid-token.
///
/// Squeezing alone is NOT sufficient on a split layout — see
/// [`orchestration_pane_column`] for the sidebar-splicing trap it leaves open.
pub fn squeeze_wrapped_text(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_whitespace() && !is_box_vertical(*ch))
        .collect()
}

/// Whether `label` appears inside ONE box's top-border span on some row.
///
/// Stronger than `grid.lines().any(|l| l.contains('┌') && l.contains(label))`:
/// on an Orchestration tab the sidebar's cards and the focused role's live
/// terminal share rows, so a label printed by the AGENT, to the right of a
/// card's own right corner, satisfied the loose form. Cropping to the span
/// between one weight's matching corners is what makes this specific to a card
/// TITLE. `tests/grid_box_helpers.rs` guards that in the fast tier.
pub fn label_in_box_top_border(grid: &str, label: &str) -> bool {
    grid.lines().any(|line| {
        let chars: Vec<char> = line.chars().collect();
        BORDER_WEIGHTS.iter().any(|weight| {
            chars
                .iter()
                .enumerate()
                .filter(|(_, ch)| **ch == weight.top_left)
                .any(|(start, _)| {
                    let Some(end) = chars
                        .iter()
                        .enumerate()
                        .skip(start + 1)
                        .find_map(|(index, ch)| (*ch == weight.top_right).then_some(index))
                    else {
                        return false;
                    };
                    chars[start..=end]
                        .iter()
                        .collect::<String>()
                        .contains(label)
                })
        })
    })
}

/// Column of the orchestration tab's pane-column LEFT edge, in Unicode
/// scalars, or `None` when no expanded orchestrator box is drawn.
///
/// The role-pane box drawn for the fixture's `start = true` role fuses its
/// title into the top border as `┌orchestrator───…`, so that corner's column
/// is exactly `panes_area.x` — the sidebar/pane boundary that
/// `orchestration_split_percents` controls. The sidebar's own truncated
/// `orchestrat…` card label carries no corner, so there is no collision.
///
/// Two preconditions, both of which return `None` rather than a wrong column,
/// and which callers must therefore report on separately (see the `Result`
/// returned by `e2e_idle_worker_detector.rs`'s wait helper — review S4):
///
/// 1. The fixture's start role must be named literally `orchestrator`.
/// 2. Its pane must render EXPANDED. A collapsed `Stacked` pane draws a
///    `Block` with `Borders::TOP` and a padded title — no corner glyph at all
///    (see `tests/e2e_orchestration_pane_column.rs`) — so there is no anchor.
///
/// The returned index counts scalars, which equals the terminal column only
/// while every cell left of the boundary is width-1. Fixtures keep it so.
pub fn orchestration_pane_left_edge(grid: &str) -> Option<usize> {
    role_pane_left_edge(grid, "orchestrator")
}

/// Column of the role pane box drawn for `role`, in Unicode scalars, or `None`
/// when no such expanded box is on the grid.
///
/// The general form of [`orchestration_pane_left_edge`], which is just this
/// with `"orchestrator"`. Only the FOCUSED role's
/// pane is drawn, so a test that has jumped focus to a non-start role has no
/// `orchestrator` box to anchor on and needs to name the role it focused
/// (PRD #313's zoom coverage does exactly that). Kept as ONE scan rather than a
/// second copy in a test file, for the reason recorded above the table: the
/// glyph set has already had to change once, and two copies is one copy too
/// many for that.
///
/// Same two preconditions as the wrapper: the box must be drawn EXPANDED (a
/// collapsed `Stacked` pane draws no corner glyph at all), and the returned
/// index counts scalars, which equals the terminal column only while every cell
/// to its left is width-1.
pub fn role_pane_left_edge(grid: &str, role: &str) -> Option<usize> {
    grid.lines().find_map(|line| {
        BORDER_WEIGHTS
            .iter()
            .filter_map(|weight| {
                let header = format!("{}{role}", weight.top_left);
                line.find(&header)
                    .map(|byte_index| line[..byte_index].chars().count())
            })
            .min()
    })
}

/// The title text fused into the TOP BORDER of the expanded box drawn for
/// `role` — every character on that row between the corner glyph and the first
/// border-fill glyph. `┏orchestrator [Z]━━━…┓` yields `orchestrator [Z]`.
/// `None` under the same two preconditions as [`role_pane_left_edge`], whose
/// scan this shares; when several boxes for `role` are on one row the LEFTMOST
/// wins, matching that function's `.min()`.
///
/// **Why a positional read rather than `grid.contains("[Z]")`.** PRD #313's
/// zoom indicator is ordinary title text on a rendered grid — a vt100 snapshot
/// carries characters, not style — and a pane's title is its *display name*,
/// which is agent-reachable: names arrive over the hook socket and
/// `sanitize_display_name` strips control characters and bidi overrides but NOT
/// brackets. So an agent may call itself `worker [Z]`, and that token then sits
/// on an UNZOOMED pane's border (or, truncated, on a sidebar card) and
/// satisfies any whole-grid `contains`. Reading the title of the box the
/// geometry actually expanded is the strongest lever a text-only grid gives:
/// the marker must ride on the pane zoom widened, not merely appear somewhere
/// on screen. The remaining case — the focused pane's own display name
/// spelling the marker — is indistinguishable in text by construction, which
/// is why the product draws the real marker in its own
/// `terminal_widget::zoom_marker_style` span; `render/layout/006` asserts that
/// style side against a real `Buffer`, where the styling survives.
pub fn role_pane_border_title(grid: &str, role: &str) -> Option<String> {
    grid.lines().find_map(|line| {
        BORDER_WEIGHTS
            .iter()
            .filter_map(|weight| {
                let header = format!("{}{role}", weight.top_left);
                let byte_index = line.find(&header)?;
                let title: String = line[byte_index..]
                    .chars()
                    .skip(1) // the corner glyph the scan anchored on
                    .take_while(|ch| !is_box_horizontal(*ch) && *ch != weight.top_right)
                    .collect();
                Some((line[..byte_index].chars().count(), title))
            })
            .min_by_key(|(column, _)| *column)
            .map(|(_, title)| title)
    })
}

/// Crop every row of `grid` to the orchestration pane column, dropping the
/// sidebar to its left.
///
/// Needed because a needle that wraps across pane rows is only contiguous once
/// the rows are joined, and joining the FULL grid splices the sidebar's
/// role-card text between them: `card1·pane1·card2·pane2…` breaks a needle
/// spanning `pane1`+`pane2`. Returns `None` on the same two preconditions as
/// [`orchestration_pane_left_edge`].
pub fn orchestration_pane_column(grid: &str) -> Option<String> {
    role_pane_column(grid, "orchestrator")
}

/// Crop every row of `grid` to the pane column of the role pane drawn for
/// `role`, dropping the sidebar to its left. The general form of
/// [`orchestration_pane_column`], for the same reason
/// [`role_pane_left_edge`] is the general form of its wrapper:
/// only the FOCUSED role's pane is drawn, so a test that
/// jumped focus to a non-start role has no `orchestrator` box to crop on.
/// Returns `None` on the same two preconditions as [`role_pane_left_edge`].
pub fn role_pane_column(grid: &str, role: &str) -> Option<String> {
    let left_edge = role_pane_left_edge(grid, role)?;
    Some(
        grid.lines()
            .map(|line| line.chars().skip(left_edge).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// Poll `path` until its contents contain `needle`, or panic after the
/// harness wait ceiling ([`WAIT_TIMEOUT`]). Lives in the harness (not an
/// `e2e_*` test file) because it sleeps between reads — Decision 21 forbids
/// `std::thread::sleep` inside e2e test bodies, but the harness's wait
/// primitives are exempt, exactly like [`TuiDeck::wait_for_string`].
///
/// Restart tests use this to wait for the deck to flush a disk artifact (the
/// persisted `session.toml`) before the NEXT launch reads it. The deck writes
/// that file atomically (temp file + rename), so a read here always sees either
/// the previous or the new complete file — never a half-written one.
pub fn wait_for_file_contains(path: &Path, needle: &str) {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    loop {
        if let Ok(contents) = std::fs::read_to_string(path)
            && contents.contains(needle)
        {
            return;
        }
        if Instant::now() > deadline {
            let dump =
                std::fs::read_to_string(path).unwrap_or_else(|e| format!("<unreadable: {e}>"));
            panic!(
                "file {} did not contain {needle:?} within {WAIT_TIMEOUT:?}.\nContents:\n{dump}",
                path.display()
            );
        }
        std::thread::sleep(Duration::from_millis(QUIESCENT_IDLE_MS));
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Walk `needles` against `haystack` in order, returning how many
/// elements of `needles` matched. The N-th element must be found at
/// an offset strictly greater than the offset that matched the
/// (N-1)-th element. Used by [`TuiDeck::wait_for_strings_in_order`]
/// and exercised by the unit tests below — extracted so the polling
/// logic stays trivial and the matching invariant is testable
/// without spawning a PTY.
pub fn match_needles_in_order(haystack: &[u8], needles: &[&str]) -> usize {
    let text = String::from_utf8_lossy(haystack);
    let mut cursor = 0usize;
    let mut matched = 0usize;
    for needle in needles {
        match text[cursor..].find(needle) {
            Some(rel_idx) => {
                let abs_end = cursor + rel_idx + needle.len();
                cursor = abs_end;
                matched += 1;
            }
            None => break,
        }
    }
    matched
}

/// Match `prefix` needles strictly in order against `haystack`, then
/// check whether ANY of `terminals` appears AFTER the matched prefix.
///
/// Returns `(prefix_matched, terminal_found)`:
/// - `prefix_matched` — how many prefix needles were found in order,
///   advancing a cursor past each (the exact in-order semantics of
///   [`match_needles_in_order`]). A value below `prefix.len()` means
///   the prefix is incomplete, and `terminal_found` is then `false`.
/// - `terminal_found` — once the full prefix matched, whether at least
///   one terminal alternative occurs in the bytes AFTER the prefix's
///   end cursor. Searching only after the prefix is what stops a stale
///   pre-lifecycle status (e.g. a restored session's default `Idle`
///   rendered *before* `Thinking`) from satisfying the terminal check.
pub(crate) fn match_prefix_then_terminal(
    haystack: &[u8],
    prefix: &[&str],
    terminals: &[&str],
) -> (usize, bool) {
    let text = String::from_utf8_lossy(haystack);
    let mut cursor = 0usize;
    let mut matched = 0usize;
    for needle in prefix {
        match text[cursor..].find(needle) {
            Some(rel_idx) => {
                cursor += rel_idx + needle.len();
                matched += 1;
            }
            None => return (matched, false),
        }
    }
    let terminal_found = terminals.iter().any(|t| text[cursor..].contains(t));
    (matched, terminal_found)
}

/// Whether the terminal condition is satisfied, weighing BOTH available
/// sources of evidence: the rolling byte stream (which catches a transient
/// state already overwritten by the time anyone looks) and the CURRENTLY
/// rendered grid (which catches a state plainly on screen whose bytes were
/// never re-emitted).
///
/// The grid arm exists because the byte stream is NOT a faithful record of
/// what is on screen. ratatui renders DIFFERENTIALLY — a cell region that does
/// not change between frames emits no bytes at all — and it can split one
/// visible line across several writes when styling changes mid-line. Either is
/// enough for a terminal state the user is plainly looking at to be missing
/// from the post-prefix stream, which is exactly how
/// `claude_001_thinking_working_idle` flaked: its panic printed a final grid
/// containing `Launch an agent to get started` while reporting it had seen
/// none of the terminal alternatives.
///
/// The grid arm carries the SAME ordering rule as the stream arm, and needs it
/// for the same reason. The stream is searched only after the prefix cursor;
/// the grid is a whole screen with no cursor, so "is the needle on screen" is
/// far too loose — the needle may have been sitting in some unrelated region
/// since boot. `delegate_014` is the proof: its worker command is
/// `claude --model … --allowedTools Bash Read Write`, the deck renders a role's
/// command on its card, and the terminal alternatives there are
/// `["Bash", "bash"]`. A bare `grid.contains` would match that command string
/// the instant `Thinking → Working` completed and pass the test without the
/// worker ever running a Bash tool (Greptile P2 on #585).
///
/// So the grid must show the needle ARRIVING: `baseline` latches the screen at
/// the moment the prefix first completes with the stream still unsatisfied,
/// and only a needle present now and ABSENT from that baseline counts. That is
/// the grid-dimension equivalent of "after the cursor", and it keeps the
/// property the byte stream had — a state that was already true before the
/// working lifecycle finished can never satisfy the terminal condition.
///
/// `grid` is a closure because [`Deck::snapshot_grid`] renders the whole
/// screen and this is polled every 20 ms — it must not be paid for on the
/// common path where the cheap stream check already settled the question.
pub(crate) fn terminal_reached(
    haystack: &[u8],
    prefix: &[&str],
    terminals: &[&str],
    baseline: &mut Option<String>,
    grid: impl FnOnce() -> String,
) -> (usize, bool) {
    let (matched, in_stream) = match_prefix_then_terminal(haystack, prefix, terminals);
    if matched < prefix.len() || in_stream {
        return (matched, in_stream);
    }
    let grid = grid();
    // First poll past the gate establishes what was ALREADY on screen; nothing
    // can have arrived yet, so this poll never matches by construction.
    let baseline = baseline.get_or_insert_with(|| grid.clone());
    (
        matched,
        terminals
            .iter()
            .any(|t| grid.contains(t) && !baseline.contains(t)),
    )
}

/// PRD #381: seed `<home>/.local/bin/dot-agent-deck` as a **symlink to the
/// binary under test** (`target`, which the deck itself runs as), so the deck's
/// durable-path resolver lands inside the sandbox instead of on the host.
///
/// Without this, every e2e test that relies on installed hooks would silently
/// exercise the wrong binary. The resolver looks for an installed copy before
/// it falls back on the running binary, and this harness passes the HOST `PATH`
/// through (`inherit_pass`, below), where a developer box commonly has a real
/// installed deck: hooks would then point at the host's deck and the tier would
/// test stale code. Seeding `~/.local/bin` makes the resolution order run for
/// real and land on this build.
///
/// A **symlink**, not a copy: the resolver deliberately does not canonicalize
/// its 2a candidate, so the durable symlink path is what gets written while the
/// bytes executed are the freshly-built ones. A copy would go stale on the next
/// `cargo build` and cost the binary's size per test. Pointed at the file the
/// deck runs as — [`contained_deck_binary`] for every launch that did not opt
/// out — so the daemon recognises the hooks this symlink is written into as its
/// own (`hook_binary::DeckIdentity`), as it did when both were cargo's build
/// artifact, and the resolver pins this same `~/.local/bin` path, now through
/// its "an installed name for the running binary" step rather than its install
/// fallback.
///
/// `#[cfg(unix)]` because the L2 tier is Unix-only, and best-effort because a
/// failure here can only degrade a test to the pre-#381 host-`PATH` behaviour,
/// never corrupt anything.
#[cfg(unix)]
fn seed_durable_binary(home: &Path, target: &Path) {
    let bin_dir = home.join(".local").join("bin");
    if std::fs::create_dir_all(&bin_dir).is_err() {
        return;
    }
    // `DEFAULT_BINARY_NAME`'s value, spelled out: the resolver looks for the
    // crate's package name, not whatever the test binary happens to be called.
    let link = bin_dir.join("dot-agent-deck");
    let _ = std::os::unix::fs::symlink(target, link);
}

/// PRD #91: run `hooks refresh` from `binary`, in the environment the deck is
/// about to launch with, so the per-test HOME starts with the deck's hooks
/// installed for every agent the startup install would touch.
///
/// **Why.** The TUI's startup install puts a note on the status line when it
/// changes any agent's hooks, and the note replaces the button bar for the
/// status-message TTL. `PATH` crosses into the deck from the host, so on a
/// developer machine with an agent CLI installed, every launch into a fresh
/// HOME installs hooks and every test that waits for the bar waits out the
/// note. CI runners have no agent installed, so there the startup install
/// usually finds nothing to do; this makes local runs start from the same
/// state.
///
/// `hooks refresh` runs each agent's `refresh_install`, the same function the
/// startup install runs, so the HOME ends up as that install would leave it
/// rather than as a hand-written copy of it. Run last, after everything the
/// harness seeds into the HOME, so it sees what the deck would. Best-effort:
/// a refresh that fails leaves the startup install to do, and report, what it
/// always did.
///
/// Skipped for a test that passes its own `HOME` or `XDG_CONFIG_HOME`, which
/// owns what is in it, and for one that asks for
/// [`TuiDeckBuilder::keeping_the_startup_hook_install`].
fn preinstall_deck_hooks(binary: &Path, cwd: &Path, env: &HashMap<String, String>) {
    let _ = std::process::Command::new(binary)
        .args(["hooks", "refresh"])
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// The pane-identity variables `trust approve` refuses under (PRD #1885),
/// removed from every harness run of the CLI: a test's environment is the
/// deck's, never a pane's.
const PANE_IDENTITY_ENV: [&str; 3] = [
    "DOT_AGENT_DECK_PANE_ID",
    "DOT_AGENT_DECK_PANE_CAPABILITY",
    "DOT_AGENT_DECK_AGENT_ID",
];

/// Run `binary <args…>` from `cwd` with exactly `env` (minus the pane
/// identity) and no terminal on stdin.
fn deck_cli_output<K, V>(
    binary: &Path,
    cwd: &Path,
    env: impl IntoIterator<Item = (K, V)>,
    args: &[&str],
) -> std::process::Output
where
    K: AsRef<std::ffi::OsStr>,
    V: AsRef<std::ffi::OsStr>,
{
    let mut cmd = std::process::Command::new(binary);
    cmd.args(args).current_dir(cwd).env_clear().envs(env);
    for var in PANE_IDENTITY_ENV {
        cmd.env_remove(var);
    }
    cmd.stdin(std::process::Stdio::null())
        .output()
        .expect("run the dot-agent-deck CLI")
}

/// PRD #1885: the launch default — [`approve_project_trust_with`], but a
/// failure is only reported, not fatal: some fixtures carry a config that is
/// deliberately malformed or declares no orchestration, which approves
/// nothing and is the subject of their test.
fn preapprove_project_trust(binary: &Path, dir: &Path, env: &HashMap<String, String>) {
    let dir_arg = dir.to_string_lossy().into_owned();
    let output = deck_cli_output(binary, dir, env, &["trust", "approve", &dir_arg, "--yes"]);
    if !output.status.success() {
        eprintln!(
            "note: harness pre-approval `trust approve {dir_arg} --yes` failed ({:?}); the \
             fixture's orchestrations stay unapproved.\nstderr: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// PRD #1885: approve every orchestration of the project at `dir` by running
/// the REAL `dot-agent-deck trust approve <dir> --yes` in `env` — the deck's
/// or daemon's own environment, so the approval lands in that per-test state
/// dir's store. No bypass: the harness approves exactly the way a user does.
/// Panics when the approval fails, naming the CLI's output, because a test
/// built on it would otherwise fail later at a refusal far from the cause.
fn approve_project_trust_with<K, V>(
    binary: &Path,
    dir: &Path,
    env: impl IntoIterator<Item = (K, V)>,
) where
    K: AsRef<std::ffi::OsStr>,
    V: AsRef<std::ffi::OsStr>,
{
    let dir_arg = dir.to_string_lossy().into_owned();
    let output = deck_cli_output(binary, dir, env, &["trust", "approve", &dir_arg, "--yes"]);
    assert!(
        output.status.success(),
        "harness pre-approval `trust approve {dir_arg} --yes` failed ({:?})\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// [`contained_deck_binary`] and the directory [`contain_path`] puts on `PATH`
/// in place of cargo's build directory.
struct ContainedDeck {
    binary: PathBuf,
    path_dir: PathBuf,
}

static CONTAINED_DECK: OnceLock<ContainedDeck> = OnceLock::new();

/// The binary under test as every harness launch runs it (PRD #1666): a hard
/// link at `<harness temp root>/deck-under-test/dot-agent-deck`, outside the
/// developer's checkout. `TuiDeck`, [`spawn_daemon_serve_with_env`] and the
/// in-process daemon's `binary_name()` override all go through it, and a test
/// hands it — never `CARGO_BIN_EXE_…` — to anything an agent runs or reads.
///
/// **Why.** The deck spells itself into agent text as its own absolute path
/// (`binary_name()`: the work-done footer of every delegated task, the
/// orchestrator context, inbox instructions, dispatch prompts). Run from cargo's
/// `CARGO_BIN_EXE_…` that path is `<checkout>/target/<profile>/dot-agent-deck`,
/// and a real agent told to work "in the current directory" was measured
/// resolving that to the checkout and writing its file there
/// (`orchestration/dispatch/002`) — a real-agent test writing into the
/// repository it was built from. `orchestration/dispatch/006` pins the text;
/// `orchestration/dispatch/007` pins that lane-2 code cannot route around this.
///
/// A **hard link**, not a symlink: Linux's `/proc/self/exe` resolves a symlink
/// back to cargo's build directory, while a hard link is reported by the name it
/// was executed through. Where the temp root is on another filesystem than the
/// build directory, the link is taken from one copy per build kept beside the
/// per-process roots ([`link_shared_copy`], issue #2343), and a copy of its own
/// is the last fallback. Either way this changes the pathname the deck reports, and
/// nothing else: the hard link shares the build artifact's inode, and a
/// same-user agent is not sandboxed from the checkout by never being told its
/// path. One per process rather than per test HOME, so the
/// in-process daemon's process-wide override and every launch agree on one file;
/// it goes with the harness temp root at process exit.
///
/// A deck run from here is not a cargo build artifact, so the resolver's
/// artifact refusal does not apply to it. The tests about that refusal opt out
/// with [`TuiDeckBuilder::launching_the_cargo_artifact`].
#[allow(dead_code)]
pub fn contained_deck_binary() -> &'static Path {
    &contained_deck().binary
}

/// The directory, beside the per-process roots in the harness temp base, that
/// holds [`link_shared_copy`]'s one copy of the build under test. Not a
/// `dad-tests-` name: no process owns it, so `cargo xtask clean-e2e-tmp`, which
/// decides by the owning PID, leaves it alone.
const SHARED_DECK_DIR: &str = "dad-deck-under-test";

/// Issue #2343: hard-link `binary` to a copy of `built` shared by every test
/// process of this temp base, made once per build, for a temp root on another
/// filesystem than the build directory.
///
/// **Why.** nextest runs one process per test, and [`contained_deck`] runs in
/// each of them. With the build directory and the temp base on different
/// filesystems, the hard link fails with `EXDEV`, and a copy per process wrote
/// the whole binary (192 MB in a debug `e2e` build) once per test. That is the
/// layout of a container whose temp base sits on a data volume (XFS) while
/// `target/` stays on the overlay root. Measured in such a cloud sandbox on
/// 2026-11-19, the first wave of 16 test processes of
/// `tests/e2e_probe_delivery.rs` took dirty memory from 0.8 GB to 5.1 GB in
/// half a second. That started writeback at once, pressure-stall `io full`
/// held at about 100 %, and the fixture daemons sat in `fsync`
/// (`xfs_log_force` → `xlog_wait_on_iclog`) behind it. Their `start-agent`
/// answers then missed the 10-second wait, and 7 to 11 of the file's 36 tests
/// failed per run. One copy per build removes that write load, and with it the
/// stall. The waits are not what was wrong, so none was raised.
///
/// The copy is named by a hash of the build's path, then the build's device,
/// inode, size, modification and change times, so a rebuild gets a fresh copy
/// rather than reusing a stale one. Making it, and linking from it, happen
/// under an exclusive `flock` on a file beside it, so the processes that start
/// together wait for one copy rather than each making their own. Making a copy
/// removes the copy of an earlier build from the same path, and only that, so
/// two checkouts testing against one base keep one copy each instead of
/// evicting each other's. Processes that linked a removed copy keep their own
/// links, so removing it does not break a run in progress. The
/// directory must be ours and `0o700`, as the per-process roots are.
///
/// `Err` on any step; the caller then copies as before, so this only ever
/// saves work and never decides what runs.
#[cfg(unix)]
fn link_shared_copy(built: &Path, binary: &Path) -> std::io::Result<()> {
    let base = harness_temp_root().parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "the harness temp root has no parent",
        )
    })?;
    link_through_shared_copy(&base.join(SHARED_DECK_DIR), built, binary)
}

/// [`link_shared_copy`] with the shared directory given, so the harness's unit
/// tests can run it in a directory of their own.
#[cfg(unix)]
pub(crate) fn link_through_shared_copy(
    dir: &Path,
    built: &Path,
    binary: &Path,
) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};

    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.file_type().is_dir() {
        return Err(Error::other(format!(
            "{} is not a directory",
            dir.display()
        )));
    }
    if let Some(why) = private_dir_objection(
        meta.uid(),
        meta.permissions().mode() & 0o7777,
        effective_uid(),
    ) {
        return Err(Error::other(format!("{} is {why}", dir.display())));
    }

    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join("lock"))?;
    // SAFETY: `flock(2)` on a descriptor this function owns; the lock goes
    // when `lock` is dropped, or with the process.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(Error::last_os_error());
    }

    let source = std::fs::metadata(built)?;
    // One slot per build path, so two checkouts or profiles testing against
    // one base keep a copy each instead of evicting each other's. FNV-1a,
    // which unlike `DefaultHasher` names a path the same in every toolchain.
    let slot = {
        use std::os::unix::ffi::OsStrExt;
        let path = std::fs::canonicalize(built).unwrap_or_else(|_| built.to_path_buf());
        path.as_os_str()
            .as_bytes()
            .iter()
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
                (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
            })
    };
    let name = format!(
        "dot-agent-deck-{slot:016x}-{:x}-{:x}-{:x}-{}.{:09}-{}.{:09}",
        source.dev(),
        source.ino(),
        source.size(),
        source.mtime(),
        source.mtime_nsec(),
        source.ctime(),
        source.ctime_nsec(),
    );
    let shared = dir.join(&name);
    let usable = std::fs::symlink_metadata(&shared).is_ok_and(|m| {
        m.file_type().is_file() && m.uid() == effective_uid() && m.size() == source.size()
    });
    if !usable {
        // This slot's earlier build, and a copy a process of it died making.
        let ours = [
            format!("dot-agent-deck-{slot:016x}-"),
            format!(".partial-{slot:016x}-"),
        ];
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let entry_name = entry.file_name();
            let entry_name = entry_name.to_string_lossy();
            if ours.iter().any(|prefix| entry_name.starts_with(prefix)) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        let partial = dir.join(format!(".partial-{slot:016x}-{}", std::process::id()));
        std::fs::copy(built, &partial)?;
        std::fs::rename(&partial, &shared)?;
    }
    std::fs::hard_link(&shared, binary)?;
    drop(lock);
    if std::fs::metadata(binary)?.size() != source.size() {
        let _ = std::fs::remove_file(binary);
        return Err(Error::other("the shared copy is not the build's size"));
    }
    Ok(())
}

#[cfg(not(unix))]
fn link_shared_copy(_built: &Path, _binary: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// The directory [`contain_path`] puts on `PATH`: it holds only a
/// `dot-agent-deck` symlink to [`contained_deck_binary`], so a lookup by name
/// finds the build under test.
///
/// Not the link's own directory, deliberately. The resolver treats a running
/// binary whose directory is on `PATH` as installed and pins THAT path into
/// agent config, which would move every hook command off the
/// `~/.local/bin/dot-agent-deck` the tests assert on.
#[allow(dead_code)]
pub fn contained_deck_path_dir() -> &'static Path {
    &contained_deck().path_dir
}

fn contained_deck() -> &'static ContainedDeck {
    CONTAINED_DECK.get_or_init(|| {
        let dir = harness_temp_root().join("deck-under-test");
        let path_dir = dir.join("path");
        std::fs::create_dir_all(&path_dir)
            .unwrap_or_else(|e| panic!("create {}: {e}", path_dir.display()));
        let name = format!("dot-agent-deck{}", std::env::consts::EXE_SUFFIX);
        let binary = dir.join(&name);
        let built = Path::new(deck_binary_path());
        if std::fs::hard_link(built, &binary).is_err() && link_shared_copy(built, &binary).is_err()
        {
            std::fs::copy(built, &binary).unwrap_or_else(|e| {
                panic!(
                    "link or copy the binary under test {} to {}: {e}",
                    built.display(),
                    binary.display()
                )
            });
        }
        let on_path = path_dir.join(&name);
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&binary, &on_path);
        #[cfg(not(unix))]
        let linked = std::fs::hard_link(&binary, &on_path);
        linked
            .unwrap_or_else(|e| panic!("link {} to {}: {e}", on_path.display(), binary.display()));
        // A base the developer moved into the checkout (`DAD_E2E_TMPDIR`) puts
        // every per-test directory there too, and no link can contain that.
        if is_inside_checkout(&binary) {
            eprintln!(
                "[harness] WARNING: the harness temp root {} is inside the checkout {}, so \
                 real agents run by this suite are shown paths inside it. Point \
                 DAD_E2E_TMPDIR outside the checkout.",
                dir.display(),
                checkout_root().display(),
            );
        }
        #[cfg(target_os = "macos")]
        pay_first_launch(&binary);
        ContainedDeck { binary, path_dir }
    })
}

/// Issue #2237: macOS scans an executable the first time it is launched from
/// a path it has not seen, a hard link to an already-run build included
/// (measured on Darwin 25: 3.3 s for the first `--version` through a fresh
/// link while XProtect was busy, 0.00 s for the second). The link above is
/// new in every test process, so without this its first launch is whichever
/// call a test makes first, inside that test's own budget: `inbox/doorbell/008`'s
/// stand-in runs `inbox fetch` with 8 s, and timed out. Pay it here, once per
/// process, bounded by the load-scaled boot ceiling; a launch that still has
/// not answered by then is left to the test, which reports its own failure.
#[cfg(target_os = "macos")]
fn pay_first_launch(binary: &Path) {
    let Ok(mut child) = std::process::Command::new(binary)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return;
    };
    let deadline = std::time::Instant::now() + child_boot_budget();
    while std::time::Instant::now() < deadline {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Whether `path` is the developer's checkout or below it, lexically or through
/// its canonical spelling.
fn is_inside_checkout(path: &Path) -> bool {
    let checkout = checkout_root();
    path.starts_with(checkout)
        || std::fs::canonicalize(checkout).is_ok_and(|canonical| path.starts_with(canonical))
}

/// `path` (a `PATH` value) with the developer's checkout taken out of it, for an
/// environment the harness hands a deck or an agent (PRD #1666).
///
/// - cargo's build directory, which a test puts first so the branch build wins
///   a lookup by name, becomes [`contained_deck_path_dir`] in the same position;
/// - a **relative** entry, the empty one included, is dropped: it names a
///   directory only once the child's cwd is known, and an agent's cwd can be
///   anywhere, the checkout included;
/// - every other entry is judged by where it RESOLVES ([`resolved_entry`]), not
///   by how it is spelled. One that resolves inside the checkout is dropped,
///   whether it is spelled inside it or is an outside symlink into it (a
///   `~/bin/project-tools` pointing at `<checkout>/scripts`). One spelled inside
///   the checkout that resolves outside it becomes that canonical path — a
///   devbox shell's `<checkout>/.devbox/nix/profile/default/bin` is a symlink
///   into `/nix/store`, so `git`, `cargo` and every other tool it provides still
///   resolve;
/// - a deck's telemetry shim directory ([`is_deck_telemetry_shim_dir`]) is
///   dropped. Only a developer's machine has one: running the tests from a
///   pane of a deck with telemetry on puts that deck's shim directory on the
///   host `PATH`, which `INHERIT_PASS` carries into the test, and a `codex`
///   run inside a test would then go through the outer deck, exporting to the
///   test's collector, until the shim refuses it for re-entering too often.
///   CI starts no deck around its runs, so there it drops nothing;
/// - everything else is kept as spelled, in order;
/// - when nothing is kept, the result is [`contained_deck_path_dir`] alone,
///   never the empty string: an empty `PATH` on unix is one zero-length entry,
///   which searches the child's current directory — the relative lookup this
///   function drops. The contained directory is absolute and, as this harness
///   initialises it, holds the build under test, which every caller wants
///   reachable by name anyway ([`path_with_binary_dir`] puts it first), so a
///   unix `PATH` search for another name finds nothing in it instead of
///   reaching whatever the child's cwd holds. That is a statement about
///   `PATH` search on unix only: Windows also looks in the application's and
///   the current directory whatever `PATH` says, and the directory is the
///   same user's to write, so what it holds once a child has run is not
///   guaranteed.
///
/// **This is pathname hygiene, not isolation.** It keeps the checkout out of
/// what an agent reads in its `PATH` (`which dot-agent-deck`, `echo $PATH`) and
/// out of what a lookup by name reaches, as resolved when this runs — the same
/// leak as the task text by another route. A same-user agent can still reach
/// the checkout by any absolute path it learns some other way, and a symlink
/// created or retargeted after this ran is not seen.
#[allow(dead_code)]
pub fn contain_path(path: &str) -> String {
    let cargo_dir = Path::new(deck_binary_path())
        .parent()
        .expect("the binary under test has a parent directory");
    let cargo_canonical = std::fs::canonicalize(cargo_dir).ok();
    let deck_dir = contained_deck_path_dir();
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in std::env::split_paths(path) {
        if !entry.is_absolute() {
            continue;
        }
        let resolved = resolved_entry(&entry);
        let is_cargo_dir = entry == cargo_dir || cargo_canonical.as_ref() == Some(&resolved);
        let kept = if is_cargo_dir {
            deck_dir.to_path_buf()
        } else if is_inside_checkout(&resolved) || is_deck_telemetry_shim_dir(&entry) {
            continue;
        } else if is_inside_checkout(&entry) {
            resolved
        } else {
            entry
        };
        if kept.as_path() != deck_dir || !entries.iter().any(|e| e.as_path() == deck_dir) {
            entries.push(kept);
        }
    }
    if entries.is_empty() {
        entries.push(deck_dir.to_path_buf());
    }
    std::env::join_paths(entries)
        .expect("PATH entries rejoin")
        .to_string_lossy()
        .into_owned()
}

/// Whether the `PATH` entry `dir` is a deck's telemetry shim directory, as
/// `telemetry::shim::install` writes one, whichever deck wrote it: it can be
/// read, and everything in it a lookup by name can reach is a `codex` or
/// `devin` that reads as a shim script ([`is_deck_telemetry_shim_script`]),
/// at least one of them. Anything else in it (a real agent binary, another
/// program, a file that cannot be read or a link that does not resolve) keeps
/// the directory: a lookup by name may need it.
#[allow(dead_code)]
pub fn is_deck_telemetry_shim_dir(dir: &Path) -> bool {
    use dot_agent_deck::telemetry::shim;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut shims = 0;
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return false;
        };
        // `install` stages each script as `.<name>.<pid>` beside its final name.
        // Any other hidden file is a program a lookup by name can reach.
        let staged = name.strip_prefix('.').and_then(|rest| rest.split_once('.'));
        if staged.is_some_and(|(program, pid)| {
            shim::PROGRAMS.contains(&program)
                && !pid.is_empty()
                && pid.bytes().all(|b| b.is_ascii_digit())
        }) {
            continue;
        }
        if !shim::PROGRAMS.contains(&name) || !is_deck_telemetry_shim_script(&entry.path()) {
            return false;
        }
        shims += 1;
    }
    shims > 0
}

/// What a lane-2 test that launches `claude` by path says when
/// [`real_agent_on_path`] finds none. Its credential preflight
/// (`check_claude_available`) accepts a deck's telemetry shim as `claude`, so
/// the likely cause is that every `claude` on `PATH` is such a shim, which a
/// run from a deck pane puts first.
#[allow(dead_code)]
pub const NO_REAL_CLAUDE_ON_PATH: &str = "no real `claude` on PATH that this user can run: the likely cause is that the only `claude` there is a deck's telemetry shim, which a run from a deck pane puts first on PATH and this test cannot launch through. Set DAD_AGENT_BIN to an absolute directory holding a real `claude` (docs/develop/e2e-lanes.md)";

/// The first `name` on this test process's `PATH` that `usable` accepts, for a
/// test that launches a real agent by absolute path, passing over a deck's
/// telemetry shim: a shim directory ([`is_deck_telemetry_shim_dir`]) and a
/// shim script in any other directory (`telemetry::shim::is_shim_file`).
///
/// A lane-2 run from a deck pane has the outer deck's shim directory on its
/// `PATH` ahead of the real agent. An agent launched through that shim runs
/// under the name the shim gives it, not the path the launch named, so the
/// deck under test cannot bind the process it launched as its agent and its
/// composer probe never arms: a typed press into a touched box then waits on
/// `CannotCheckInput` until the test times out. Found on Claude Code 2.1.353
/// and blamed on that release at first; any release fails the same way.
///
/// It reads the process `PATH`, so a `DAD_AGENT_BIN` pin, which is put first
/// there before `main`, still wins. `usable` is the caller's executable test,
/// so each caller keeps the rule its skip guard uses.
#[allow(dead_code)]
pub fn real_agent_on_path(name: &str, usable: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|dir| !is_deck_telemetry_shim_dir(dir))
        .map(|dir| dir.join(name))
        .find(|candidate| {
            usable(candidate) && !dot_agent_deck::telemetry::shim::is_shim_file(candidate)
        })
}

/// Whether the file at `path`, links followed, is a deck's telemetry shim
/// script: a `#!` script with an `exec` line running the deck's shim
/// subcommand. `false` when it cannot be read as text.
#[allow(dead_code)]
pub fn is_deck_telemetry_shim_script(path: &Path) -> bool {
    use dot_agent_deck::telemetry::shim;
    use std::io::Read;
    let needle = format!(" {} ", shim::SUBCOMMAND);
    let mut head = String::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(16 * 1024).read_to_string(&mut head))
        .is_ok()
        && head.starts_with("#!")
        && head
            .lines()
            .any(|line| line.starts_with("exec ") && line.contains(&needle))
}

/// Where the absolute `entry` resolves: its deepest existing ancestor's
/// canonical path with the rest of `entry` appended, so a directory that does
/// not exist yet is judged by the symlinks above it. `entry` itself when not
/// even the root canonicalizes.
fn resolved_entry(entry: &Path) -> PathBuf {
    let mut rest: Vec<&std::ffi::OsStr> = Vec::new();
    let mut existing = entry;
    loop {
        if let Ok(canonical) = std::fs::canonicalize(existing) {
            return rest
                .iter()
                .rev()
                .fold(canonical, |path, part| path.join(part));
        }
        let (Some(parent), Some(name)) = (existing.parent(), existing.file_name()) else {
            return entry.to_path_buf();
        };
        rest.push(name);
        existing = parent;
    }
}

/// The host `PATH` with the build under test first, for an environment the test
/// builds itself — the deck's own `with_env("PATH", …)`, or an agent spawned
/// into an in-process daemon — so an agent's `dot-agent-deck delegate` /
/// `work-done` / `agent-event` resolves to this build, never to a deck
/// installed on the host. Contained: the directory is
/// [`contained_deck_path_dir`] and the rest went through [`contain_path`].
#[allow(dead_code)]
pub fn path_with_binary_dir() -> String {
    let host = std::env::var("PATH").unwrap_or_default();
    let joined = std::env::join_paths(
        std::iter::once(contained_deck_path_dir().to_path_buf())
            .chain(std::env::split_paths(&host)),
    )
    .expect("PATH entries join");
    contain_path(&joined.to_string_lossy())
}

fn locate_fixture(name: &str) -> PathBuf {
    let root = checkout_root().to_path_buf();
    let p = root.join("tests").join("fixtures").join(name);
    assert!(p.is_dir(), "fixture directory missing: {p:?}");
    p
}

fn copy_dir_recursively(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursively(&from, &to)?;
        } else if ty.is_file() {
            std::fs::copy(&from, &to)?;
        } else {
            // M2.1 auditor Nit 3: refuse to copy symlinks / sockets /
            // FIFOs from a fixture. Fixtures are plain files only —
            // a symlink at copy time most likely indicates a fixture
            // bug (or an attacker pre-staging a symlink targeting the
            // tempdir's parent), so surface it loudly instead of
            // silently skipping.
            return Err(std::io::Error::other(format!(
                "fixture entry {} is not a regular file or directory \
                 (symlinks/sockets/FIFOs are not supported in fixtures)",
                from.display()
            )));
        }
    }
    Ok(())
}

/// Absolute workspace path: the deck itself runs in a temporary fixture.
/// Current artifacts live under `<test>/`, older runs under `<test>/runs/`.
fn workspace_recordings_root() -> PathBuf {
    checkout_root()
        .to_path_buf()
        .join(".dot-agent-deck")
        .join("recordings")
}

/// The recordings directory for the test running on this thread — the exact
/// path [`TuiDeck::dump_recordings`] writes into and
/// [`discard_previous_recording`] clears.
#[allow(dead_code)]
pub fn current_test_recordings_dir() -> PathBuf {
    workspace_recordings_root().join(sanitize_test_name(&current_test_name()))
}

/// Every artifact [`TuiDeck::dump_recordings`] writes, as one list, so the dump
/// and the discard below cannot drift apart. The paired `test.md` is
/// deliberately absent: it is regenerated from the test source rather than
/// captured from a run, so it carries no credential and no run identity, and a
/// developer browsing it should not have it deleted under them.
///
/// `provenance.json` is FIRST, and the order is load-bearing in the deletion
/// direction (issue #808): it is the file that vouches for the cast, so removing
/// it before the cast means a discard that panics partway leaves nothing vouched
/// for. The dump writes it LAST for the mirror-image reason.
const RECORDING_ARTIFACTS: [&str; 7] = [
    "provenance.json",
    "final-grid.txt",
    "final-grid.svg",
    "full-stream.cast",
    "fixture.toml",
    "daemon.log",
    "deck.log",
];

/// Schema version of the `provenance.json` sidecar (issue #808). Bump it when a
/// field's meaning changes.
const RECORDING_PROVENANCE_SCHEMA: u32 = 1;

/// Version of the recording redaction implementation, recorded in
/// `provenance.json` so a recording carries which redaction produced it.
///
/// **Bump it whenever the redaction of the persisted artifacts changes
/// materially** — a new matcher, a new registered-value source, a change to what
/// counts as a hit. It gates nothing today: `commit` already pins the redaction
/// implementation to the one at that revision, which is the stronger statement.
/// It earns its place in the two spots `commit` cannot reach — a `dirty` tree,
/// where one commit covers more than one working state.
///
/// Version 1 is the matcher issue #502/#785 landed, with the two reproduced gaps
/// [#810](https://github.com/vfarcic/dot-agent-deck/issues/810) tracks: a
/// registered value starting inside an earlier match, and a decoy continuation
/// that suppresses a real one. #810's rewrite must bump this.
const RECORDING_REDACTION_VERSION: u32 = 1;

/// What the `provenance.json` `outcome` field records.
///
/// **The observation is narrower than the names suggest, and the doc says so
/// because a reader takes the field at its word.** `Passed` means `std::thread::panicking()`
/// was false when `TuiDeck` was dropped — not that nextest reported the test as
/// passed. Three shapes it does not see: a test that panics after its deck has
/// already been dropped; a test killed outright, which reaches no `Drop` and so
/// writes no sidecar at all (the launch-time discard is what covers that route);
/// and a test whose assertions were vacuous. What it does cover is the common
/// case by far — the dump that fires *because* the test panicked, which is a
/// failure diagnostic.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum RecordingOutcome {
    Passed,
    Failed,
}

impl RecordingOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
        }
    }
}

/// The commit the binary under test was built from and whether its tree was
/// dirty, parsed out of a `DAD_BUILD_ID` (issue #808).
///
/// `build.rs` composes that value as `<version>-g<short-sha>[-dirty]`, or
/// `<version>-unknown` when git metadata was unavailable, or an operator's
/// injected `DAD_BUILD_ID` verbatim. The sha is read from the LAST `-g` because
/// the version segment can legally contain one: a SemVer prerelease such as
/// `0.25.0-gamma.1` would otherwise be mined for a sha. It is accepted only when
/// what follows is at least git's minimum abbreviation of hex digits, so the
/// `-unknown` sentinel and an arbitrary injected id both yield `None`, which is
/// the fail-closed direction: a binary that cannot say which commit it came from
/// cannot support a provenance claim.
///
/// The `-dirty` suffix is reported separately rather than folded into the sha,
/// because it is what bounds the sha's meaning: two different working states
/// share one commit, so `commit` alone stops identifying the code.
#[allow(dead_code)] // exercised from `tests/harness_isolation.rs`
pub fn recording_build_commit(build_id: &str) -> (Option<&str>, bool) {
    let (head, dirty) = match build_id.strip_suffix("-dirty") {
        Some(head) => (head, true),
        None => (build_id, false),
    };
    let commit = head.rsplit_once("-g").map(|(_, sha)| sha).filter(|sha| {
        sha.len() >= MIN_BUILD_COMMIT_LEN && sha.chars().all(|c| c.is_ascii_hexdigit())
    });
    (commit, dirty)
}

/// Shortest sha [`recording_build_commit`] will accept as identifying a commit.
///
/// Git's auto-abbreviation floor is 7, so this rejects nothing a normal
/// `git rev-parse --short HEAD` produces while refusing a `core.abbrev` low
/// enough that a prefix match would be weak evidence rather than proof.
const MIN_BUILD_COMMIT_LEN: usize = 7;

/// Archive the previous run, then clear the current artifacts before spawning
/// (#1815). Clearing keeps interrupted or skipped runs from leaving an older
/// cast in the current view (#805); archiving keeps failure diagnostics
/// available after reruns. Either operation failing aborts the launch.
///
/// A filtered-out test does not reach this function, and a preflight expression
/// can die before the skip helper calls it. For those cases the provenance
/// sidecar says which run produced a cast (#808). The paired `test.md` stays
/// where the doc generator puts it.
fn discard_previous_recording(test_name: &str) {
    // The panic below is the failure mode of this function, so it has to reach
    // the redacting output seam like every other harness panic. Cheap (a
    // `Once`), and this is the earliest thing `try_launch_inner` does.
    install_credential_redaction();
    let dir = workspace_recordings_root().join(sanitize_test_name(test_name));
    discard_recording_dir(&dir);
}

pub(crate) fn discard_recording_dir(dir: &Path) {
    recording_evidence::archive_before_discard(dir).unwrap_or_else(|error| {
        panic!("could not discard the previous recording at {}: {error} — refusing to run because its evidence could not be archived", dir.display())
    });
}

/// Atomic file write: stage `bytes` in a sibling tempfile under
/// `dst.parent()` and then `persist(dst)` so the rename is atomic on
/// Unix (same filesystem). Concurrent writers see either the
/// previous or the new file, never a half-written one.
fn atomic_write(dst: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = dst.parent().ok_or_else(|| {
        std::io::Error::other(format!("dump path has no parent: {}", dst.display()))
    })?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".tui-harness-")
        .suffix(".tmp")
        .tempfile_in(parent)?;
    std::io::Write::write_all(tmp.as_file_mut(), bytes)?;
    tmp.as_file().sync_all().ok();
    tmp.persist(dst).map_err(|e| e.error)?;
    Ok(())
}

fn current_test_name() -> String {
    // Rust unit tests run on threads named after the test function.
    // Falls back to a placeholder when called off-thread.
    std::thread::current()
        .name()
        .map(|n| n.to_string())
        .unwrap_or_else(|| "unnamed-test".to_string())
}

fn sanitize_test_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Render a parsed grid as a minimal monospace SVG. Each row becomes
/// one `<text>` element; cells get no per-attribute styling — colors
/// would need attribute tracking which is more than the failure-dump
/// surface needs. Reviewers replay the cast for color.
pub(crate) fn render_grid_to_svg(grid: &str, cols: u16, rows: u16) -> String {
    let cell_w = 8;
    let cell_h = 16;
    let width = cols as usize * cell_w;
    let height = rows as usize * cell_h;
    let mut s = String::new();
    s.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">\n"
    ));
    s.push_str("<rect width=\"100%\" height=\"100%\" fill=\"#0c0c0c\"/>\n");
    s.push_str("<style>text { font-family: monospace; font-size: 13px; fill: #d0d0d0; }</style>\n");
    for (i, line) in grid.lines().enumerate() {
        let y = (i + 1) * cell_h;
        let escaped = line
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        s.push_str(&format!(
            "<text x=\"0\" y=\"{y}\" xml:space=\"preserve\">{escaped}</text>\n"
        ));
    }
    s.push_str("</svg>\n");
    s
}

/// PRD #77 Decision 26 runtime-skip helper: returns `Ok(())` when the
/// host has the Claude Code CLI on PATH and a **usable** credentials
/// file; `Err(reason)` with a stable user-facing message otherwise.
/// Tests pair this with [`skip_unless!`].
///
/// PRD #126: mere existence of `~/.claude/.credentials.json` used to be
/// enough, so a truncated, unparseable or fully expired credential set passed
/// the check and the scenario then failed deep inside a PTY wait with a
/// confusing timeout. The extra checks below are all **cheap and offline** —
/// no probe request, unlike [`check_codex_available`], because the equivalent
/// `claude -p` round trip costs real tokens on every e2e run. Since issue
/// #1731 a test HOME gets an access-only copy of the login, so the access token
/// alone decides, and it must last [`SCRATCH_LOGIN_RUN_MARGIN`] — see
/// [`claude_oauth_usable`], which holds that half as a pure function so
/// `tests/real_agent_preflight.rs` can assert every accepted and rejected
/// credential shape.
///
/// PRD #386: the credential set is no longer necessarily a FILE. Claude Code
/// 2.x on macOS keeps it in the login Keychain as the generic-password item
/// `Claude Code-credentials`, and `~/.claude/.credentials.json` is simply
/// absent on a migrated host — measured on this repo's dev machine on
/// 2026-08-06 (no file at all, Keychain item present, `claude` 2.1.220
/// working). The file check therefore falls back to a Keychain probe instead
/// of reporting "not found". Without that fallback EVERY real-agent test in
/// this suite silently self-skips on macOS and reports PASS — and that is
/// exactly the tier CLAUDE.md rule 5 now calls lane 2: the one that runs on a
/// developer's machine and in no CI job, BECAUSE CI has no credentials to run
/// it, so both sides would be green while proving nothing. (Rule 5 carries no
/// lettered exceptions any more; this used to cite an "exception (a)" the rule
/// no longer contains.)
///
/// Issue #502/#785: there is now a THIRD path — a non-empty
/// `ANTHROPIC_API_KEY`, consulted last, after both credential stores have come
/// up empty. That is what lets a developer run the claude-gated tests LOCALLY
/// from a key alone — on a host that has never run `claude login`, or whose
/// credential set has expired — instead of needing an account session in one of
/// the two credential stores. It buys nothing in CI and is not there for CI:
/// lane 2 runs on a developer's machine and NOWHERE on a runner, and this
/// repository registers no test credential (CLAUDE.md rule 5). See the comment
/// on that branch, and note it is coupled to
/// [`seed_claude_project_trust`]: an interactive agent authenticated by key
/// also needs the API-key approval recorded in `~/.claude.json`, or it stops on
/// a prompt that defaults to "No".
pub fn check_claude_available() -> Result<(), String> {
    install_credential_redaction();
    if !cli_invocable("claude") {
        return Err("Claude Code CLI not installed (could not invoke `claude --version`)".into());
    }
    match check_claude_credentials_file() {
        Ok(()) => Ok(()),
        // A usable file is authoritative; when it is absent OR unusable the
        // Keychain may still hold a live credential set, so the fallback
        // decides. This never weakens the gate into "always available" — a host
        // with neither still skips, and now names both storage locations so the
        // next person isn't sent hunting for a file this Claude Code version
        // never writes.
        Err(file_reason) => {
            if claude_keychain_credentials_present() {
                return Ok(());
            }
            // PRD #2662: a long-lived subscription token (`claude setup-token`)
            // is the next path, before the key: it is a subscription
            // credential, so a run on it is not billed to the key, and it needs
            // no lifetime margin, which is what a copied login can fail on.
            // `import_claude_credentials` writes it into the test HOME and the
            // launch passes it to the deck, and both are coupled to this.
            if claude_oauth_token().is_some() {
                return Ok(());
            }
            // Issue #502/#785: a non-empty ANTHROPIC_API_KEY is a THIRD auth
            // path, not a replacement for the other two — note it is consulted
            // last, so a host with a usable file or Keychain item still
            // authenticates exactly the way it did before this existed.
            //
            // Claude Code genuinely runs from the key alone: measured on a
            // virgin HOME with no `.credentials.json` at any point, both in
            // print mode and interactively under a PTY, doing real tool-using
            // work and reporting "API Usage Billing". The one extra thing an
            // INTERACTIVE agent needs is the API-key approval recorded in
            // `~/.claude.json` — without it Claude Code stops on a prompt that
            // defaults to "No" and the test dies at a PTY wait, which is the
            // confusing-timeout failure class this whole gate exists to
            // prevent. `seed_claude_project_trust` writes that approval, and
            // the two are coupled: widening this check without it just moves
            // the failure later.
            //
            // This is what lets a developer run the 22 claude-gated tests
            // LOCALLY from a key alone — a scopable, spend-cappable,
            // independently revocable API key rather than the owner's account
            // session. #785 decision 1 originally wrote it for a credentialed
            // CI lane; #502 removed that lane, so the only host this branch
            // now serves is a key-only developer machine. The key reaching an
            // agent is therefore always the developer's own.
            //
            // The key is only tested for presence here; it is never printed,
            // and no probe request is made (same trade as the file path: a live
            // round trip would spend tokens on every e2e run, so a revoked key
            // remains an accepted false-positive that fails loudly later).
            if let Some(key) = anthropic_api_key() {
                // Issue #502/#785 audit follow-up: one case where a present key
                // is NOT an authorisation. If the host `~/.claude.json` already
                // records this exact key as REJECTED, that is a developer who
                // answered "No" to this key on this machine, and OAuth being
                // unusable does not turn that "No" into a "Yes". Approving it
                // anyway inside the isolated HOME would run their tests on
                // metered billing against an explicit refusal — and since the
                // key reaches the agent through `inherit_pass` now, it really
                // would authenticate.
                //
                // `require_real_e2e()` is the override, and it is the right
                // one: setting it IS a statement that this run must reach a
                // real agent, so it is the caller asking rather than the
                // harness deciding. Without it, this is a clean skip that NAMES
                // the reason instead of a silent bill or a PTY wait that times
                // out on a prompt whose recorded answer is "No".
                if host_claude_api_key_rejected(&key) && !require_real_e2e() {
                    return Err(format!(
                        "this machine's ~/.claude.json records {ANTHROPIC_API_KEY_ENV} as \
                         REJECTED for Claude Code's API-key approval, and no usable OAuth \
                         credential set is available, so the only credential left is one you \
                         explicitly declined. Approve it (answer \"Yes\" once in an \
                         interactive `claude`), log in with `claude login`, or set \
                         {REQUIRE_REAL_E2E_ENV}=1 to override the refusal for this run"
                    ));
                }
                return Ok(());
            }
            Err(format!(
                "{file_reason}{CLAUDE_KEYCHAIN_HINT} (and no long-lived token is in \
                 {CLAUDE_OAUTH_TOKEN_ENV} or the file {CLAUDE_OAUTH_TOKEN_FILE_ENV} names, \
                 by default ~/{DEFAULT_CLAUDE_OAUTH_TOKEN_FILE}, and {ANTHROPIC_API_KEY_ENV} \
                 is unset, empty or whitespace-only: those are the other ways this check can \
                 be satisfied)"
            ))
        }
    }
}

/// Issue #502/#785: the environment variable Claude Code, OpenCode and `pi` all
/// read an Anthropic API key from, and the credential a key-only host runs
/// lane 2 from. It is NOT a CI credential and must not be made one on the
/// strength of this constant existing: lane 2 reaches no runner and this
/// repository registers no test secret (CLAUDE.md rule 5), so every value this
/// name ever holds here is a developer's own. Named so the harness, the gates
/// and the redaction agree on one spelling.
pub const ANTHROPIC_API_KEY_ENV: &str = "ANTHROPIC_API_KEY";

/// The ambient Anthropic API key, or `None` when it is unset, empty or
/// whitespace-only.
///
/// Presence is decided on the TRIMMED value — the same rule all three
/// `check_pi_available` copies apply — but the value comes back
/// VERBATIM, because verbatim is what a spawned agent receives and therefore
/// what it derives [`claude_api_key_response_id`] from.
///
/// This is a secret. It is returned only to be threaded into a child process's
/// environment and to be registered for recording redaction; it is never
/// printed, never formatted into an error and never written to an artifact.
pub fn anthropic_api_key() -> Option<String> {
    std::env::var(ANTHROPIC_API_KEY_ENV)
        .ok()
        .filter(|key| !key.trim().is_empty())
}

/// The variable Claude Code reads a long-lived subscription token from — the
/// one `claude setup-token` makes. A FOURTH auth path for lane 2, consulted
/// after the two credential stores and before [`ANTHROPIC_API_KEY_ENV`]; see
/// [`check_claude_available`]. Like the key, it is a developer's own: lane 2
/// runs on no runner and this repository registers no test credential
/// (CLAUDE.md rule 5).
pub const CLAUDE_OAUTH_TOKEN_ENV: &str = "CLAUDE_CODE_OAUTH_TOKEN";

/// Names the file [`claude_oauth_token`] reads when [`CLAUDE_OAUTH_TOKEN_ENV`]
/// is unset or blank, in place of [`DEFAULT_CLAUDE_OAUTH_TOKEN_FILE`] under
/// the host HOME. It lets a run whose `HOME` is moved away from the host's
/// login (to prove the token alone authenticates) still find the token.
pub const CLAUDE_OAUTH_TOKEN_FILE_ENV: &str = "DOT_AGENT_DECK_CLAUDE_OAUTH_TOKEN_FILE";

/// Where the token file is by default, relative to the host HOME.
pub const DEFAULT_CLAUDE_OAUTH_TOKEN_FILE: &str = ".config/dot-agent-deck/claude-oauth-token";

/// The long-lived Claude subscription token, from [`CLAUDE_OAUTH_TOKEN_ENV`]
/// when that is set and not blank, else from the token file
/// ([`CLAUDE_OAUTH_TOKEN_FILE_ENV`], or [`DEFAULT_CLAUDE_OAUTH_TOKEN_FILE`]
/// under the host HOME) when that is a regular file — a symlink is not
/// followed, the same stance as the credential stores — holding a non-blank
/// value. Trimmed either way: a file written by hand ends in a newline, which
/// is not part of the token. `None` otherwise.
///
/// This is a secret, with [`anthropic_api_key`]'s discipline: returned only to
/// authorise a run, to be written into a test HOME or a deck's environment and
/// to be registered for redaction; never printed, formatted into an error or
/// written into an artifact.
pub fn claude_oauth_token() -> Option<String> {
    let trimmed = |value: String| Some(value.trim().to_string()).filter(|v| !v.is_empty());
    if let Some(token) = claude_oauth_token_from_env() {
        return Some(token);
    }
    // Not `host_home()`, which panics without a HOME: this is read inside the
    // redaction seam's `Once` too.
    let file = std::env::var_os(CLAUDE_OAUTH_TOKEN_FILE_ENV)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).join(DEFAULT_CLAUDE_OAUTH_TOKEN_FILE))
        })?;
    std::fs::symlink_metadata(&file)
        .is_ok_and(|meta| meta.file_type().is_file())
        .then(|| std::fs::read_to_string(&file).ok())
        .flatten()
        .and_then(trimmed)
}

/// [`CLAUDE_OAUTH_TOKEN_ENV`], trimmed, when it is set and not blank; never
/// the token file. What [`install_credential_redaction`] registers from the
/// ambient environment (MD1 fix round 2, audit L2-1).
pub fn claude_oauth_token_from_env() -> Option<String> {
    std::env::var(CLAUDE_OAUTH_TOKEN_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// PRD #2662 MD1 fix round 2 (audit L2-1): keep the host's Claude
/// subscription token out of a test that uses dummy credentials only (the
/// KinD and Substrate script tests): [`CLAUDE_OAUTH_TOKEN_FILE_ENV`] is set to
/// `/dev/null`, which is not a regular file, and [`CLAUDE_OAUTH_TOKEN_ENV`]
/// is removed, so [`claude_oauth_token`] answers `None` in this process.
/// Call it before the test starts a thread: nextest runs each test in its
/// own process. Only the first call in a process changes the environment.
pub fn dummy_credentials_only() {
    static SCRUBBED: std::sync::Once = std::sync::Once::new();
    SCRUBBED.call_once(|| {
        // SAFETY: the first call comes before the test starts a thread, in a
        // test nextest runs alone in its process, so nothing reads the
        // environment concurrently.
        unsafe {
            std::env::set_var(CLAUDE_OAUTH_TOKEN_FILE_ENV, "/dev/null");
            std::env::remove_var(CLAUDE_OAUTH_TOKEN_ENV);
        }
    });
    assert!(
        claude_oauth_token().is_none(),
        "a dummy-credential test reaches no Claude token"
    );
}

/// The access-only Claude Code credential document a test HOME gets from the
/// long-lived token: the token as `claudeAiOauth.accessToken`, with no refresh
/// token, the inference scope a `claude setup-token` token carries, and an
/// expiry a day after `now`. That expiry is not the token's, which the harness
/// cannot read; it only keeps Claude Code from treating the copy as spent and
/// trying a refresh it has nothing to make it with. A token that has really
/// expired fails at its first request, loudly. Unlike [`claude_scratch_login`],
/// no lifetime check: the token is long-lived, which is why it is used.
pub(crate) fn claude_token_login(token: &str, now: std::time::SystemTime) -> serde_json::Value {
    let day = Duration::from_secs(24 * 60 * 60);
    let expires_ms = (now + day)
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    serde_json::json!({
        "claudeAiOauth": {
            "accessToken": token,
            "expiresAt": u64::try_from(expires_ms).unwrap_or(u64::MAX),
            "scopes": ["user:inference"],
        }
    })
}

/// Issue #502/#785: the OpenAI key a key-only host derives `~/.codex/auth.json`
/// from. Nothing in the harness authenticates from it directly — codex reads
/// the FILE, never the variable (measured: `codex exec` with the variable
/// ambient and an empty `CODEX_HOME` answers 401) — so this exists only so a
/// value that IS ambient on a developer's machine is registered for redaction
/// alongside the copy the auth document carries.
pub const OPENAI_API_KEY_ENV: &str = "OPENAI_API_KEY";

/// The HOST variables that cross `launch_with_fixture`'s `env_clear` into every
/// deck — and therefore into every daemon it lazy-spawns and every agent those
/// daemons spawn.
///
/// Module-level and named so it can be asserted on: `ANTHROPIC_API_KEY` is here
/// because a live test's credential has to reach the process that needs it, and
/// the deck lazy-spawns the daemon that spawns the agent. The reasoning for each
/// entry is at the use site.
pub(crate) const INHERIT_PASS: [&str; 3] = ["PATH", ANTHROPIC_API_KEY_ENV, "GEMINI_API_KEY"];

/// The agent credential variables [`TuiDeckBuilder::without_agent_credentials`]
/// keeps out of a deck's environment: the Anthropic and Gemini keys
/// [`INHERIT_PASS`] carries across `env_clear`, the OpenAI key a `with_env`
/// could add back, and the long-lived Claude token a Claude import adds
/// ([`DeckCredentials::env`]). It removes the variables only: a credentials
/// file an import wrote into the test HOME stays there.
pub const AGENT_CREDENTIAL_ENV: [&str; 4] = [
    ANTHROPIC_API_KEY_ENV,
    OPENAI_API_KEY_ENV,
    "GEMINI_API_KEY",
    CLAUDE_OAUTH_TOKEN_ENV,
];

/// The ambient OpenAI API key, or `None` when unset, empty or whitespace-only.
/// Same trim rule and same secret discipline as [`anthropic_api_key`]: returned
/// only to be registered for redaction, never printed or written anywhere.
fn openai_api_key() -> Option<String> {
    std::env::var(OPENAI_API_KEY_ENV)
        .ok()
        .filter(|key| !key.trim().is_empty())
}

/// The identifier Claude Code files an API key under in `~/.claude.json`'s
/// `customApiKeyResponses` — the key's **last 20 characters**.
///
/// Measured twice: the interactive "Detected a custom API key in your
/// environment" prompt renders exactly this suffix and answering it records
/// exactly this string, and every entry already present in this repo's dev-box
/// `~/.claude.json` is 20 characters long.
///
/// Counted in `char`s rather than bytes so a non-ASCII value cannot panic on a
/// split landing mid-code-point. Real keys are ASCII, where the two agree.
///
/// The result is a DERIVATIVE of the secret and must be treated as one: GitHub
/// masks a registered secret's exact value in a rendered log, not a substring of
/// it, which is why [`TuiDeckBuilder::launch`] registers this string for
/// recording redaction rather than relying on masking.
pub(crate) fn claude_api_key_response_id(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let start = chars.len().saturating_sub(20);
    chars[start..].iter().collect()
}

/// Everything about an Anthropic API key that must never survive into a
/// `.cast`, a `final-grid.txt` or a copied `fixture.toml`: the key, and the
/// 20-character derivative Claude Code's approval prompt paints on the terminal.
///
/// Longest first, matching the order [`normalise_redactions`] imposes on the
/// list this joins. Cosmetic since issue #810 — every registered value is
/// searched independently and the results unioned, so nothing depends on which
/// comes first — and kept because a list that arrives in its consumer's order
/// is easier to read next to one.
///
/// Pure in the key so the redaction it produces is covered by a unit test on
/// the fast tier rather than only by the credentialed lane. The env read stays
/// at the one call site in [`TuiDeckBuilder::launch`].
pub(crate) fn api_key_recording_redactions(key: &str) -> Vec<String> {
    vec![key.to_string(), claude_api_key_response_id(key)]
}

/// Whether the host `~/.claude.json` records this exact key under
/// `customApiKeyResponses.rejected` — a developer who once answered "No" to
/// Claude Code's API-key approval prompt for this credential.
///
/// Reads the same file [`seed_claude_project_trust`] copies, so the gate and
/// the seeding agree on what the host said. A missing, unreadable, unparsable
/// or non-object file means "no stored answer", which is the ordinary state and
/// not a refusal. Never returns or logs the key or its derivative.
fn host_claude_api_key_rejected(key: &str) -> bool {
    let id = claude_api_key_response_id(key);
    std::fs::read_to_string(host_home().join(".claude.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .filter(|cfg| cfg.is_object())
        .is_some_and(|cfg| response_list_contains(&cfg, "rejected", &id))
}

/// Whether the HOST carries a subscription credential the gate accepts — the
/// file first, then the macOS Keychain, then the long-lived token
/// ([`claude_oauth_token`], PRD #2662). These are the paths
/// [`check_claude_available`] consults ahead of the API key, so "was this run
/// authorised by OAuth?" has ONE answer that the gate, the import and the
/// `~/.claude.json` seeding all read.
///
/// Keep it that way. [`import_claude_credentials`] writes a credentials file
/// into the test HOME if and only if this is true, and
/// [`seed_claude_project_trust`] approves the API key if and only if it is
/// false. If the two ever disagree, an agent gets an OAuth file it cannot use,
/// or an approved key it did not need — and the second of those silently moves
/// a developer's local run off their subscription and onto metered API billing.
///
/// The two no longer arrive at that answer independently: the import RECORDS
/// what it seeded in [`CLAUDE_OAUTH_SEEDED`] and the seeding reads it back
/// through [`claude_run_is_oauth_backed`], so a credential rotation landing
/// between them cannot make them disagree. This function is still the source of
/// the answer — it is now consulted once instead of twice.
fn host_claude_oauth_usable() -> bool {
    check_claude_credentials_file().is_ok()
        || claude_keychain_credentials_present()
        || claude_oauth_token().is_some()
}

/// What [`import_claude_credentials`] ACTUALLY seeded, the first time it ran in
/// this process: `true` if it wrote a credential set into a test HOME, `false`
/// if it deliberately wrote none because an API key authorises the run.
///
/// Issue #785 audit, the non-blocking TOCTOU. The import and
/// [`seed_claude_project_trust`] used to derive that answer INDEPENDENTLY, each
/// re-reading the host's credential stores. A rotation landing between the two
/// reads makes them disagree, and the disagreement is not symmetric: an agent
/// handed an OAuth file it cannot use merely fails, while an approved key it did
/// not need silently moves a developer's run off their subscription and onto
/// metered API billing. Recording the decision makes the invariant structural —
/// one answer per process, produced by the code that acted on it, rather than
/// two reads that are equal only if nothing changed in between.
///
/// A fresh key-only host never reaches the failing interleaving — there is no
/// credential set for a rotation to land in — which is why this was not a
/// blocker; a developer machine mid-`claude login` is. (This used to name a
/// "fresh key-only CI runner". Since #502 there is no such host: lane 2 runs
/// in no CI job.)
pub(crate) static CLAUDE_OAUTH_SEEDED: OnceLock<bool> = OnceLock::new();

/// The seeding's view of "was this run authorised by OAuth?" — the import's own
/// answer when this process has one, otherwise a fresh read.
///
/// The fallback is not a hole. It is reached only when no import has run in this
/// process, and with no import there is no second decision to disagree with.
pub(crate) fn claude_run_is_oauth_backed() -> bool {
    CLAUDE_OAUTH_SEEDED
        .get()
        .copied()
        .unwrap_or_else(host_claude_oauth_usable)
}

/// The file half of [`check_claude_available`]: `~/.claude/.credentials.json`
/// exists as a regular file, parses, and carries a usable `claudeAiOauth`
/// entry. Kept as the first-choice path — Linux and pre-2.x installs still
/// store credentials here.
fn check_claude_credentials_file() -> Result<(), String> {
    // M3.1 auditor S1: every message below surfaces the abstract path so it
    // doesn't leak whether the operator is on `/Users/<name>` vs `/root` vs
    // `/home/<name>`.
    const MISSING: &str = "Claude Code credentials not found at ~/.claude/.credentials.json — \
                           log in with `claude login`";
    let creds = host_home().join(".claude").join(".credentials.json");
    // A symlink here would let a stray link outside the reviewed HOME decide
    // the outcome; mirror `check_codex_available`'s regular-file requirement.
    if !std::fs::symlink_metadata(&creds)
        .map(|meta| meta.file_type().is_file())
        .unwrap_or(false)
    {
        return Err(MISSING.into());
    }
    let raw = std::fs::read_to_string(&creds).map_err(|_| MISSING.to_string())?;
    let parsed: serde_json::Value = serde_json::from_str(&raw).map_err(|_| {
        "Claude Code credentials at ~/.claude/.credentials.json are not valid JSON — \
         log in again with `claude login`"
            .to_string()
    })?;
    let oauth = parsed.get("claudeAiOauth").ok_or(
        "Claude Code credentials at ~/.claude/.credentials.json carry no `claudeAiOauth` \
         entry — log in with `claude login`",
    )?;
    claude_oauth_usable(oauth, now_epoch_ms())
}

/// Epoch milliseconds for the credential expiry checks, shared by the file and
/// Keychain halves of the gate so the two cannot drift apart in how they read
/// the clock. `0` on the impossible pre-epoch clock, which makes every expiry
/// look live — the same fail-open-then-fail-loudly direction the rest of this
/// gate takes.
fn now_epoch_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Would the gate accept this credential document? Parses the bytes, requires a
/// `claudeAiOauth` entry, and applies [`claude_oauth_usable`] — the one place
/// that question is answered, so the availability check, the Keychain probe and
/// the import all judge a credential set by the same rule regardless of where
/// it came from.
///
/// Takes bytes rather than a parsed value so callers holding a secret buffer
/// can classify it and then zero it. The parse does put a second copy of the
/// secret in the `serde_json::Value`, which cannot be zeroed the way a byte
/// buffer can; it is local, dropped when this returns, and never read except
/// through `claude_oauth_usable`.
fn claude_credential_document_usable(raw: &[u8]) -> bool {
    claude_credential_document_check(raw).is_ok()
}

/// [`claude_credential_document_usable`] with the reason, for the import's
/// refusal. The message quotes no value from the document.
fn claude_credential_document_check(raw: &[u8]) -> Result<(), String> {
    let parsed = serde_json::from_slice::<serde_json::Value>(raw).map_err(|_| {
        "Claude Code credentials at ~/.claude/.credentials.json are not valid JSON — \
         log in again with `claude login`"
            .to_string()
    })?;
    let oauth = parsed.get("claudeAiOauth").ok_or(
        "Claude Code credentials at ~/.claude/.credentials.json carry no `claudeAiOauth` \
         entry — log in with `claude login`",
    )?;
    claude_oauth_usable(oauth, now_epoch_ms())
}

/// Service name Claude Code 2.x files its OAuth credential set under in the
/// macOS login Keychain.
#[cfg(target_os = "macos")]
const CLAUDE_KEYCHAIN_SERVICE: &str = "Claude Code-credentials";

/// Appended to the file-side failure when the Keychain fallback also came up
/// empty, so a genuinely credential-less host is told about BOTH locations.
/// Empty off macOS, where there is no Keychain to have checked and the
/// pre-existing message is still the whole truth.
#[cfg(target_os = "macos")]
const CLAUDE_KEYCHAIN_HINT: &str = " (and the macOS login Keychain holds no usable `Claude Code-credentials` item \
     either — Claude Code 2.x stores the credential set there rather than in the \
     file, and it is checked for the same `claudeAiOauth` shape and expiry as the \
     file is)";
#[cfg(not(target_os = "macos"))]
const CLAUDE_KEYCHAIN_HINT: &str = "";

/// Whether the macOS login Keychain holds a **usable** Claude Code credential
/// set — the same question [`check_claude_credentials_file`] asks of the file,
/// asked of the Keychain.
///
/// PRD #386 auditor finding: this used to answer only "`security` exited 0 with
/// non-empty output", so the two halves of the gate disagreed — an expired or
/// malformed Keychain item passed where byte-identical content in a file was
/// rejected. It now parses the exported document and applies the identical
/// `claudeAiOauth` + [`claude_oauth_usable`] test, so a host is judged the same
/// way whichever store its credentials live in. The consequence of the old
/// asymmetry was a test that ran and then failed loudly deep in a PTY wait
/// (never a silent green — [`claude_keychain_credentials_export`] already
/// refuses to seed a test HOME from anything that is not a `claudeAiOauth`
/// document), which is why it was a correctness fix rather than a blocker.
///
/// PRIVACY, load-bearing and unchanged by that fix: this yields a BOOLEAN and
/// nothing else. `-w` prints the password itself, so the secret is read into a
/// local buffer purely to be classified; the buffer is zeroed before it drops,
/// never returned, and never formatted into an error, a panic, a log line, a
/// test artifact or a `.cast` recording. stderr is discarded for the same
/// reason, and `claude_oauth_usable`'s `Err` string — which names only the
/// abstract `~/.claude/.credentials.json` path, per the M3.1 auditor S1
/// property — is collapsed to a bool here rather than propagated.
///
/// The parse does put a second copy of the secret on the heap inside the
/// `serde_json::Value`, which cannot be zeroed the way the byte buffer can.
/// That copy is local, dropped at the end of this function, and never read
/// except through `claude_oauth_usable` — the same handling
/// [`claude_keychain_credentials_export`] has always given its own parse of
/// the same bytes.
///
/// `security` resolves the login keychain from `$HOME`, so the probe is pinned
/// to [`host_home`]: under a relocated HOME it answers "keychain not found"
/// (exit 44) no matter what the real user has.
#[cfg(target_os = "macos")]
fn claude_keychain_credentials_present() -> bool {
    let probe = std::process::Command::new("security")
        .args(["find-generic-password", "-s", CLAUDE_KEYCHAIN_SERVICE, "-w"])
        .env("HOME", host_home())
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    match probe {
        Ok(mut out) => {
            let usable = out.status.success() && claude_credential_document_usable(&out.stdout);
            out.stdout.fill(0);
            usable
        }
        Err(_) => false,
    }
}

/// Non-macOS hosts keep the file-only behaviour unchanged: Linux Claude Code
/// still writes `~/.claude/.credentials.json`, so there is no second store to
/// probe and [`check_claude_available`] falls back to the file — or, since
/// #502/#785, to an ambient `ANTHROPIC_API_KEY`. No CI claim belongs here:
/// lane 2 runs on a developer's machine and in no CI job, so there is no CI
/// skip for this arm to preserve.
#[cfg(not(target_os = "macos"))]
fn claude_keychain_credentials_present() -> bool {
    false
}

/// Export Claude Code's credential set out of the macOS login Keychain, so
/// [`import_claude_credentials`] can seed a per-test HOME that cannot reach the
/// Keychain itself.
///
/// `None` when there is no such item, when `security` cannot be run, or when
/// what came back is not a **usable** `claudeAiOauth` credential document (the
/// same rule the gate applies — see [`claude_credential_document_usable`]) —
/// the caller then reports its file-side error instead, so an unrelated,
/// malformed or spent keychain item can never be written into a test HOME as
/// if it were a login.
///
/// These bytes ARE the secret, unlike [`claude_keychain_credentials_present`]'s
/// boolean. They are returned solely to be handed to
/// [`write_credential_file_atomic_0o600`] — never logged, never formatted into
/// an error, and never echoed to a terminal, so they cannot reach a `.cast`
/// recording. That is the same handling the file-sourced bytes have always had.
#[cfg(target_os = "macos")]
fn claude_keychain_credentials_export() -> Option<Vec<u8>> {
    let probe = std::process::Command::new("security")
        .args(["find-generic-password", "-s", CLAUDE_KEYCHAIN_SERVICE, "-w"])
        .env("HOME", host_home())
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !probe.status.success() {
        return None;
    }
    // `security -w` terminates the password with a newline; truncate in place
    // rather than copying, so the secret lives in exactly one buffer.
    let mut bytes = probe.stdout;
    while bytes.last().is_some_and(|b| b.is_ascii_whitespace()) {
        bytes.pop();
    }
    // Same usability rule the gate applies (PRD #386 review): an expired or
    // malformed Keychain item is not a source worth seeding a test HOME from,
    // and returning it would hand the caller a credential set
    // `check_claude_available` would have rejected.
    if !claude_credential_document_usable(&bytes) {
        bytes.fill(0);
        return None;
    }
    Some(bytes)
}

/// Non-macOS hosts have no Keychain to export from; the file is the only
/// source. See [`claude_keychain_credentials_present`].
#[cfg(not(target_os = "macos"))]
fn claude_keychain_credentials_export() -> Option<Vec<u8>> {
    None
}

/// The credential-shape half of [`check_claude_available`], split out as a pure
/// function of the `claudeAiOauth` object and the current epoch-millisecond
/// clock so every shape below is covered by a test instead of by argument
/// (`tests/real_agent_preflight.rs`).
///
/// PRD #126 audit follow-up: each expiry is bound to the presence of ITS OWN
/// token. The first cut evaluated the two expiries independently of the two
/// tokens, and because an ABSENT expiry means "no expiry information" (never
/// "expired"), the missing half of an asymmetric credential set voted "live" for
/// a token that was not there at all. So an expired sole access token with no
/// refresh token passed, and so did an access-token-less set whose refresh token
/// was already spent — precisely the "credentials look fine, then the real agent
/// fails deep inside a PTY wait" case this check exists to catch.
///
/// **Issue #1731: the ACCESS token alone decides, and it must last the run.**
/// A test HOME gets an access-only copy of the login ([`claude_scratch_login`]),
/// so a refresh token no longer makes an expired or expiring access token
/// usable: the copy has nothing to refresh with. The set is usable when its
/// `accessToken` is non-empty and its `expiresAt` is at least
/// [`SCRATCH_LOGIN_RUN_MARGIN`] after `now_ms`; an absent `expiresAt` is
/// refused, because the harness cannot then tell whether the token lasts. This
/// replaced PRD #126's acceptance of an expired access token beside a live
/// refresh token, which was right for Claude Code on the host and is wrong for
/// a copy that must never refresh.
///
/// There is still **no probe request**: revoked credentials and network
/// failures remain an accepted false-positive class, since a live round trip
/// would spend real tokens on every e2e run.
pub fn claude_oauth_usable(oauth: &serde_json::Value, now_ms: i64) -> Result<(), String> {
    const REMEDY: &str = "log in again with `claude login` (or `/login` inside `claude`) \
                          to refresh the host login; the test copy carries no refresh token, \
                          so it cannot refresh on its own";
    let non_empty = |key: &str| {
        oauth
            .get(key)
            .and_then(|v| v.as_str())
            .is_some_and(|v| !v.is_empty())
    };
    if !non_empty("accessToken") {
        if !non_empty("refreshToken") {
            return Err(
                "Claude Code credentials at ~/.claude/.credentials.json carry no access or \
                 refresh token — log in with `claude login`"
                    .into(),
            );
        }
        return Err(format!(
            "Claude Code credentials at ~/.claude/.credentials.json carry no access token, \
             only a refresh token; {REMEDY}"
        ));
    }
    // Epoch MILLISECONDS.
    let Some(expires_at) = oauth.get("expiresAt").and_then(serde_json::Value::as_i64) else {
        return Err(format!(
            "Claude Code credentials at ~/.claude/.credentials.json have no `expiresAt`, so \
             the harness cannot tell whether the access token lasts the run; {REMEDY}"
        ));
    };
    scratch_login_lasts_the_run(
        u128::try_from(expires_at).unwrap_or(0),
        u128::try_from(now_ms).unwrap_or(0),
        "the Claude Code login at ~/.claude/.credentials.json",
        REMEDY,
    )
}

/// The copy of a host Claude Code credentials `document` that a test HOME gets
/// (issue #1731): `{"claudeAiOauth": …}` with every refresh-token key removed,
/// and nothing else. `mcpOAuth` — MCP servers' OAuth logins, each with its own
/// refresh token — is left out entirely, so a host MCP server that the test
/// HOME's configuration still names starts unauthenticated there.
/// Refused, with the remedy, by the [`claude_oauth_usable`] rule.
///
/// **Why no refresh token**, the reason [`pi_scratch_login`] gives: a refresh
/// in the copy writes the new tokens only into the scratch HOME, which is
/// deleted at teardown, and a provider that rotates refresh tokens leaves the
/// host login holding a spent one. Measured on 2026-11-10 that Claude Code
/// 2.1.322 authenticates from the access-only copy (`claude -p` on Haiku in a
/// scratch HOME holding only this document) and writes no refresh token into
/// it.
pub(crate) fn claude_scratch_login(
    document: &serde_json::Value,
    now: std::time::SystemTime,
) -> Result<serde_json::Value, String> {
    let oauth = document.get("claudeAiOauth").ok_or(
        "Claude Code credentials at ~/.claude/.credentials.json carry no `claudeAiOauth` \
         entry — log in with `claude login`",
    )?;
    claude_oauth_usable(oauth, i64::try_from(epoch_ms(now)).unwrap_or(i64::MAX))?;
    let mut oauth = oauth.clone();
    if let Some(fields) = oauth.as_object_mut() {
        fields.retain(|key, _| !is_refresh_token_key(key));
    }
    Ok(serde_json::json!({ "claudeAiOauth": oauth }))
}

/// PRD #77 Decision 26 runtime-skip helper for OpenCode. Mirrors
/// [`check_claude_available`] — checks for the CLI on PATH and an
/// OpenCode auth.json (or analogous credential the user logged in
/// with).
///
/// Issue #502/#785 adds the same third path [`check_claude_available`] grew, and
/// measured the same way: `opencode run --model anthropic/claude-haiku-4-5` did
/// real tool-using work in a virgin HOME from `ANTHROPIC_API_KEY` alone, writing
/// no `auth.json` anywhere. The file requirement was therefore strictly
/// stricter than the CLI, exactly as claude's was.
///
/// It is offered ONLY for an `anthropic/…` test model, and that restriction is
/// load-bearing rather than cautious: `inherit_pass` forwards the Anthropic
/// and Gemini keys and no OpenAI one, so accepting an Anthropic key for an
/// OpenAI-backed model would open the gate on a credential the spawned agent
/// could not use — turning a clean skip into a failure deep in a PTY wait,
/// which is the outcome this whole family of checks exists to prevent. What
/// changed with issue #922 is only which side of that line the DEFAULT sits on:
/// [`OPENCODE_TEST_MODEL_DEFAULT`] is now `anthropic/…`, so the env-key path is
/// open on a default run instead of being the case the provider match exists to
/// exclude. The match still excludes every `openai/…` and `openrouter/…`
/// override, which is the whole reason it stays.
///
/// # It ends in a live model probe (issue #922)
///
/// Mirroring [`check_codex_available`], and closing an asymmetry this
/// function's own doc comment used to flag as a known gap. A credential FILE on
/// disk says nothing about whether the configured model is reachable through it,
/// and the three ways it is not are all ordinary: the login is for another
/// provider, the id was retired, or a subscription quota is exhausted. Without a
/// probe every one of those arrives as an assertion failure inside a PTY wait
/// that never mentions the model — which is exactly what #922 walked into, where
/// an exhausted `openai/gpt-5.4-mini` quota answered "The usage limit has been
/// reached", satisfied no assertion, and read as a defect in the deck's
/// auto-submit path.
///
/// With the probe the same condition is a `SKIP:` naming the model, and a skip
/// is forced back into a failure by `DOT_AGENT_DECK_REQUIRE_REAL_E2E=1` like
/// every other one — so this buys a clearer diagnosis without buying a new
/// silent no-coverage state.
///
/// **Deliberately NOT done instead: matching the quota reply mid-test.** #922
/// raised that option. It is the same defect class as the bug filed beside it
/// (#878/#921): a hardcoded literal matched against another program's prose,
/// which drifts on its own schedule. It would also have to abort a
/// half-executed test to skip, and a false positive — an agent that legitimately
/// mentions usage limits — would silently delete real coverage. A host
/// capability question belongs in a preflight, and this is the preflight.
///
/// Every test gated on this function pays the probe, each in its own nextest
/// process, so the cost is one cheap turn per gated test that a lane-2 run
/// selects (`grep -rn 'check_opencode_available()' tests/` lists them).
/// [`check_devin_available`] documents the case where that trade goes the other
/// way.
pub fn check_opencode_available() -> Result<(), String> {
    install_credential_redaction();
    // PRD #2050: the binary `DOT_AGENT_DECK_OPENCODE_TEST_BIN` picks, and its
    // version read once, so every gated test learns which command line to use.
    let Some(bin) = opencode_test_bin() else {
        return Err(opencode_test_bin_missing());
    };
    if !cli_invocable(&bin.to_string_lossy()) {
        return Err(format!(
            "OpenCode CLI not installed (could not invoke `opencode --version`; \
             {OPENCODE_TEST_BIN_ENV} names another binary)"
        ));
    }
    opencode_test_version()?;
    let home = host_home();
    let candidates = [
        home.join(".local")
            .join("share")
            .join("opencode")
            .join("auth.json"),
        home.join(".opencode").join("auth.json"),
        home.join(".config").join("opencode").join("auth.json"),
    ];
    // Credential PRESENCE first, so a host with none at all keeps the precise,
    // free message below instead of paying a probe that cannot succeed.
    if !candidates.iter().any(|p| p.exists()) && !opencode_env_key_authorises() {
        // M3.1 auditor S1: redact $HOME in the surfaced path.
        return Err(format!(
            "OpenCode credentials not found at ~/.local/share/opencode/auth.json — \
             log in with `opencode auth login` (or, for an `anthropic/…` \
             {OPENCODE_TEST_MODEL_ENV}, set {ANTHROPIC_API_KEY_ENV}; the model here \
             is `{}`)",
            opencode_test_model()
        ));
    }
    opencode_model_probe()
}

/// The probe's question, and the answer that means the model actually replied.
///
/// The answer token is ABSENT from the prompt on purpose — borrowed from
/// `opencode_auto_submits_daemon_injected_prompt`, which asks for `4000 plus
/// 444` for exactly this reason and says so in its own doc comment.
/// `opencode run` was measured on 2026-09-08 not to echo its prompt,
/// but a probe whose pass condition survives only while that stays true is a
/// probe that can silently become vacuous, and a vacuous availability gate is
/// strictly worse than none: it converts every skip into a confusing failure.
pub(crate) const OPENCODE_PROBE_PROMPT: &str =
    "Reply with only the number equal to 4000 plus 444. Do not use tools.";
const OPENCODE_PROBE_ANSWER: &str = "4444";

/// Upper bound on the [`check_opencode_available`] model probe on a quiet box;
/// the probe waits [`load_scaled`] of it (issue #709's helper), so a quiet box
/// still gives up after 60 s and a starved one waits up to [`MAX_LOAD_FACTOR`]
/// times as long.
///
/// 4.3 s warm, measured 2026-09-08 (`opencode run --model
/// anthropic/claude-haiku-4-5-20251001` in a virgin HOME), so this is ~14x the
/// observation — generous, because a cold OpenCode has a provider list to fetch
/// and this must not become a flake source. Generous was still not enough on a
/// starved box: during PRD #1631's lane-2 run `question_live_005`'s probe
/// failed with "did not finish within 60s" at `io full` 70.7% of the window,
/// and the same test passed alone. A flat ceiling cannot be generous enough
/// there without being slow to fail on a quiet box, which is what scaling it
/// avoids.
///
/// FINITE, as the sibling [`check_codex_available`] preflight has also been
/// since PRD #1631 ([`CODEX_PREFLIGHT_BASE`]). An
/// unbounded probe that wedges spends the test's entire nextest kill window
/// (3 x 60 s by default here; some callers widen theirs in
/// `.config/nextest.toml`), after which the process is SIGKILLed — producing
/// no skip, no failure message and no diagnostics whatever. 60 s leaves two
/// thirds of the default window for the scenario the probe is only the gate
/// for. Scaled, it can reach 360 s, past that default window, so a test that
/// keeps the default window loses its diagnostics to the kill once the box is
/// starved enough to scale the probe past ~120 s — where the flat 60 s failed
/// it anyway. When this was written, three OpenCode-probing tests kept the
/// default; `status_blocked_023` is the one PRD #2875 left.
const OPENCODE_PROBE_BASE: Duration = Duration::from_secs(60);

/// One bounded, minimal turn against [`opencode_test_model`], so a model these
/// credentials cannot reach SKIPS with the model named rather than failing deep
/// inside a PTY wait. See [`check_opencode_available`] for the full rationale.
fn opencode_model_probe() -> Result<(), String> {
    let model = opencode_test_model();
    // Output to a FILE rather than pipes: `try_wait` polling against a pipe can
    // deadlock if the child outfills the buffer, and the codex probe already
    // uses `harness_tempfile` for the same job.
    let sink = harness_tempfile()
        .map_err(|e| format!("could not create the OpenCode probe output file: {e}"))?;
    let out = sink
        .as_file()
        .try_clone()
        .map_err(|e| format!("could not open the OpenCode probe output file: {e}"))?;
    let err = sink
        .as_file()
        .try_clone()
        .map_err(|e| format!("could not open the OpenCode probe output file: {e}"))?;
    // PRD #2050: the chosen binary, with `--standalone` on 2.x
    // ([`opencode_run_args`]): without it a 2.x probe joins the machine's shared
    // background service, which carries the developer's environment and
    // plugins, and the only measured probe hang on 2.2.5 (65 s,
    // `status_blocked_023`) happened with that service holding its port.
    let bin = opencode_test_bin().ok_or("OpenCode CLI not installed")?;
    // PRD #2050: a data directory of the probe's own, holding only a copy of
    // the host's OpenCode credentials. The probe used to write its session into
    // the developer's real `~/.local/share/opencode`, and that directory is one
    // major's: OpenCode 1.18.35 refuses a database 2.x has migrated (`Database
    // is not empty and has no session table`, measured), so with
    // `DOT_AGENT_DECK_OPENCODE_TEST_BIN` pointing at a 1.x the probe failed on a
    // machine whose PATH OpenCode is 2.x. 2.x imports the copied `auth.json`
    // into its fresh database (`import_legacy_credentials`, measured).
    let data = harness_tempdir()
        .map_err(|e| format!("could not create the OpenCode probe data directory: {e}"))?;
    match import_opencode_credentials_from(&host_home(), data.path()) {
        Ok(_) => {}
        // No auth file: an env key may authorise the model, and otherwise the
        // probe's own failure names what is missing.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "could not stage OpenCode credentials for the probe: {e}"
            ));
        }
    }
    let mut child = std::process::Command::new(bin)
        .env("XDG_DATA_HOME", data.path().join(".local").join("share"))
        .args(opencode_run_args(OPENCODE_PROBE_PROMPT))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(out))
        .stderr(std::process::Stdio::from(err))
        .spawn()
        .map_err(|e| format!("could not run the OpenCode model probe: {e}"))?;

    let ceiling = load_scaled(OPENCODE_PROBE_BASE);
    let deadline = Instant::now() + ceiling;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(e) => return Err(format!("could not wait on the OpenCode model probe: {e}")),
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(100));
    };

    let text = std::fs::read_to_string(sink.path()).unwrap_or_default();
    if status.is_some_and(|s| s.success()) && text.contains(OPENCODE_PROBE_ANSWER) {
        return Ok(());
    }

    // Name what was observed rather than a cause. All three of these arrive
    // here and they need different fixes; #878/#921 is the cautionary case for
    // a diagnostic that picked one and asserted it.
    let observed = match status {
        None => format!("did not finish within {ceiling:?}"),
        Some(s) if !s.success() => format!("exited unsuccessfully ({s})"),
        Some(_) => format!("exited 0 but never answered {OPENCODE_PROBE_ANSWER:?}"),
    };
    Err(opencode_probe_failure_message(
        model,
        &observed,
        &redact_credentials_for_output(text.trim()),
    ))
}

/// The SKIP reason [`opencode_model_probe`] returns, split out so its advice
/// can be unit-tested without spawning `opencode`. `probe_output` must already
/// be redacted.
pub(crate) fn opencode_probe_failure_message(
    model: &str,
    observed: &str,
    probe_output: &str,
) -> String {
    format!(
        "OpenCode cannot reach model `{model}` with this host's credentials: the probe \
         {observed}. An exhausted subscription quota, a login for a different provider, and \
         a retired model id all land here — read the probe output below. Authorise the \
         default with {ANTHROPIC_API_KEY_ENV} or `opencode auth login`, or point \
         {OPENCODE_TEST_MODEL_ENV} at a model these credentials can reach. To find one, \
         list candidates with `opencode models <provider>` (`openai` for a \
         ChatGPT-subscription `opencode auth login`, `openrouter` for an OpenRouter key). \
         A login can still reject a listed id (ChatGPT logins answer \"not supported when \
         using Codex with a ChatGPT account\"), so try each candidate with this check's own \
         probe, with MODEL_ID replaced by an id from that listing, and keep one that \
         answers {OPENCODE_PROBE_ANSWER}: \
         `opencode run --model MODEL_ID \"{OPENCODE_PROBE_PROMPT}\"`.\nProbe output:\n{probe_output}"
    )
}

/// Whether an ambient `ANTHROPIC_API_KEY` is enough to run the OpenCode tests —
/// true only when [`opencode_test_model`] names the `anthropic` provider, so the
/// key the harness forwards is the one the model needs. See
/// [`check_opencode_available`] for why the provider match is required.
fn opencode_env_key_authorises() -> bool {
    opencode_test_model()
        .split_once('/')
        .is_some_and(|(provider, _)| provider == "anthropic")
        && anthropic_api_key().is_some()
}

/// Default cheap Codex model on a host whose `~/.codex/auth.json` is a
/// **ChatGPT-subscription** login (`"auth_mode": "chatgpt"`), the most common
/// way Codex is authenticated. See [`codex_test_model`].
///
/// Measured 2026-10-10 on codex-cli 0.160.0 with a ChatGPT login: `codex exec
/// --model gpt-5.6-luna` answered the probe, and six of the seven real-agent
/// Codex tests ran and passed on it under `DOT_AGENT_DECK_REQUIRE_REAL_E2E=1`
/// (issue #656); `codex_live_001` stayed unverified there because that host
/// refuses unprivileged user namespaces, a precondition of its own. The same
/// login refused `gpt-5.1-codex-mini` and `gpt-5.4-mini` with "The '<id>' model
/// is not supported when using Codex with a ChatGPT account".
pub(crate) const CODEX_TEST_MODEL_CHATGPT_DEFAULT: &str = "gpt-5.6-luna";

/// Default cheap Codex model on every other host — an **API-key**
/// `~/.codex/auth.json`, or one whose `auth_mode` this harness does not
/// recognise. See [`codex_test_model`].
///
/// Measured by PRD #225 (2026-07) on an API-key host: `gpt-5-nano` answered,
/// while `gpt-5.1-codex-mini` and `gpt-5.1-codex` returned `404 Model not found`.
/// Not re-measured since; the box that wrote issue #656's fix holds only a
/// ChatGPT login.
pub(crate) const CODEX_TEST_MODEL_API_KEY_DEFAULT: &str = "gpt-5-nano";

/// Env var that overrides [`codex_test_model`] on a host whose Codex credentials
/// cannot reach the default for their auth mode.
pub const CODEX_TEST_MODEL_ENV: &str = "DOT_AGENT_DECK_CODEX_TEST_MODEL";

/// The `auth_mode` recorded in the host's `~/.codex/auth.json`, or `None` when
/// the file is missing, unreadable or carries no such string. Only the one field
/// is read; no token leaves this function.
fn codex_auth_mode() -> Option<String> {
    let path = host_home().join(".codex").join("auth.json");
    let raw = std::fs::read_to_string(path).ok()?;
    let root: serde_json::Value = serde_json::from_str(&raw).ok()?;
    root.get("auth_mode")?.as_str().map(str::to_string)
}

/// The default model for a given `auth_mode`: [`CODEX_TEST_MODEL_CHATGPT_DEFAULT`]
/// for `chatgpt`, [`CODEX_TEST_MODEL_API_KEY_DEFAULT`] for anything else.
pub(crate) fn codex_default_model_for(auth_mode: Option<&str>) -> &'static str {
    match auth_mode {
        Some(mode) if mode.eq_ignore_ascii_case("chatgpt") => CODEX_TEST_MODEL_CHATGPT_DEFAULT,
        _ => CODEX_TEST_MODEL_API_KEY_DEFAULT,
    }
}

/// Cheap model used by Codex availability probes and real-agent e2e coverage:
/// `DOT_AGENT_DECK_CODEX_TEST_MODEL` when set to a non-empty value, otherwise a
/// default chosen by the host's Codex auth mode ([`codex_default_model_for`]).
///
/// **Why the default follows the auth mode (issue #656).** The two Codex auth
/// modes reach different model families, and no id has been measured working
/// for both. A single compiled-in default (`gpt-5.1-codex-mini` until #656)
/// was refused by a ChatGPT login, so on the most common host every real-agent
/// Codex test failed its probe, printed `SKIP:`, and was counted as passed by
/// nextest — no coverage, reported green. Picking per mode makes the default
/// reachable on both paths the harness has measured.
///
/// **Ids die on OpenAI's schedule**, which is why a refused model now fails
/// rather than skips (see [`check_codex_available`]): `gpt-5.4-mini`, verified
/// here 2026-08-26, was refused by a ChatGPT login on 2026-10-04 (issue #1564).
/// When a default stops answering, the failure names the model; update the
/// matching constant, or export the env var on your host meanwhile.
///
/// Single source of truth: [`check_codex_available`] probes the model this
/// returns, so the availability gate and the model the tests actually launch can
/// never disagree.
pub fn codex_test_model() -> &'static str {
    static MODEL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    MODEL.get_or_init(|| {
        std::env::var(CODEX_TEST_MODEL_ENV)
            .ok()
            .map(|raw| raw.trim().to_string())
            .filter(|model| !model.is_empty())
            .unwrap_or_else(|| codex_default_model_for(codex_auth_mode().as_deref()).to_string())
    })
}

/// Does this `codex exec` output say the MODEL was refused, as opposed to the
/// credential, the network or a quota? Takes the output already lowercased.
///
/// Two wordings, each measured: a ChatGPT login answers "The '<id>' model is not
/// supported when using Codex with a ChatGPT account" (codex-cli 0.160.0,
/// 2026-10-10), and an API key answered `404 Model not found` (PRD #225,
/// 2026-07). A refusal worded any other way still reaches the ordinary skip.
pub(crate) fn codex_probe_refused_model(lower_output: &str) -> bool {
    lower_output.contains("model is not supported when using codex")
        || lower_output.contains("model not found")
}

/// What [`check_codex_available`]'s one-turn probe showed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CodexProbeOutcome {
    /// Codex exited 0 and gave the requested reply.
    Answered,
    /// Codex refused the model ([`codex_probe_refused_model`]).
    ModelRefused,
    /// Anything else: a rejected login, the network, a quota.
    Failed,
}

/// The reply [`check_codex_available`]'s probe asks for.
pub(crate) const CODEX_PROBE_ANSWER: &str = "CODEX_AUTH_OK";

/// Judge a finished probe from whether it exited 0, its last message and its
/// whole output.
///
/// **An exit of 0 with the requested reply is a working login, whatever else
/// the output says.** The output carries a random session id, and until
/// 2026-12-25 a `401` anywhere in it read as a rejected login. Of 36 probes
/// started twelve at a time that day, all 36 answered, and that match would
/// have refused one, for session id `01a2ace8-997d-7401-874d-e4dd2d788ce3`. No status is matched for
/// the other outcomes either: they are one skip, whose reason shows the output
/// ([`probe_failure_evidence`]).
pub(crate) fn codex_probe_outcome(
    exited_ok: bool,
    model_reply: &str,
    output: &str,
) -> CodexProbeOutcome {
    match (exited_ok, model_reply.contains(CODEX_PROBE_ANSWER)) {
        (true, true) => CodexProbeOutcome::Answered,
        (_, false) if codex_probe_refused_model(&output.to_ascii_lowercase()) => {
            CodexProbeOutcome::ModelRefused
        }
        _ => CodexProbeOutcome::Failed,
    }
}

/// What a failed preflight probe showed, for its skip reason: the exit status
/// and the last lines of its output, at most [`PROBE_EVIDENCE_LINES`] and
/// [`PROBE_EVIDENCE_BYTES`].
///
/// Credentials go before the bounds are applied, since a bound that cut one
/// first would leave a piece that matches nothing: the registered values
/// ([`redact_credentials_for_output`]), then anything shaped like a key
/// ([`redact_key_shaped`]), because a CLI can print a value no importer read.
pub(crate) fn probe_failure_evidence(status: &str, output: &str) -> String {
    let clean = redact_key_shaped(&redact_credentials_for_output(output));
    let lines: Vec<&str> = clean
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return format!("The probe ended with {status} and no output.");
    }
    let tail = lines[lines.len().saturating_sub(PROBE_EVIDENCE_LINES)..].join("\n");
    let mut start = tail.len().saturating_sub(PROBE_EVIDENCE_BYTES);
    while !tail.is_char_boundary(start) {
        start += 1;
    }
    format!(
        "The probe ended with {status}. The end of its output:\n{}",
        &tail[start..]
    )
}

const PROBE_EVIDENCE_LINES: usize = 12;
const PROBE_EVIDENCE_BYTES: usize = 1200;

/// Replace every word that starts like an API key (`sk-`) or a JWT (`eyJ`). A
/// word is a run of the characters those are written in, plus the `*` a
/// provider masks one with.
fn redact_key_shaped(text: &str) -> String {
    let in_word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '*');
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let word = in_word(first);
        let end = rest.find(|c| in_word(c) != word).unwrap_or(rest.len());
        let (run, after) = rest.split_at(end);
        if run.starts_with("sk-") || run.starts_with("eyJ") {
            out.push_str("[REDACTED-CREDENTIAL]");
        } else {
            out.push_str(run);
        }
        rest = after;
    }
    out
}

/// Env var that overrides [`pi_test_model`], as `<provider>/<model>` — e.g.
/// `openai/gpt-5-nano` on a host that authenticates Pi with `OPENAI_API_KEY`
/// rather than a stored login.
pub const PI_TEST_MODEL_ENV: &str = "DOT_AGENT_DECK_PI_TEST_MODEL";

/// The cheap model every real-agent Pi test runs on, as `<provider>/<model>`.
/// See [`pi_test_model`].
///
/// Measured 2026-10-15 on pi 0.84.4 with the ChatGPT Plus/Pro (Codex) login
/// Pi's `/login` stores as `openai-codex` in `~/.pi/agent/auth.json`, by a
/// one-turn `pi -p` asked to run one bash command writing a sentinel:
/// `gpt-5.6-luna` wrote it, while `gpt-5.4-mini` and `gpt-5.3-codex-spark`
/// (the two cheaper ids `pi --list-models openai-codex` offers) were refused
/// with "The '<id>' model is not supported when using Codex with a ChatGPT
/// account" — the refusal `tests/common` records for Codex itself
/// ([`CODEX_TEST_MODEL_CHATGPT_DEFAULT`] is the same model, issue #656).
///
/// PERMANENT, not a fallback (PRD #1666): Pi's real-agent tests ran on
/// Anthropic Haiku (`--provider anthropic --model claude-haiku-4-5`) until this
/// host's Anthropic account hit its monthly spend limit. There is deliberately
/// no fallback to another provider when this one refuses: a refused model fails
/// the test ([`check_pi_available`]), so a dead id surfaces instead of quietly
/// moving the coverage somewhere else.
pub(crate) const PI_TEST_MODEL_DEFAULT: &str = "openai-codex/gpt-5.6-luna";

/// One Pi model choice, split into what `pi --provider … --model …` takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiTestModel {
    pub provider: String,
    pub model: String,
}

impl PiTestModel {
    /// `--provider <provider> --model <model>`, for a role or pane command.
    pub fn cli_args(&self) -> String {
        format!("--provider {} --model {}", self.provider, self.model)
    }

    /// The environment variable that authenticates this provider when no
    /// stored login does, or `None` for a login-only provider (`openai-codex`).
    pub fn env_key(&self) -> Option<&'static str> {
        match self.provider.as_str() {
            "openai" => Some(OPENAI_API_KEY_ENV),
            "anthropic" => Some(ANTHROPIC_API_KEY_ENV),
            _ => None,
        }
    }
}

impl std::fmt::Display for PiTestModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.provider, self.model)
    }
}

/// [`pi_test_model`]'s choice from the raw override value, with no
/// environment read — the seam the fast-tier unit test drives. Unset, empty and
/// whitespace-only all mean "use [`PI_TEST_MODEL_DEFAULT`]"; anything else must
/// be `<provider>/<model>` with both halves non-empty. The model half may hold
/// further slashes (an OpenRouter id is `openrouter/openai/gpt-…`): only the
/// first separates the provider.
pub(crate) fn pi_test_model_from(raw: Option<&str>) -> Result<PiTestModel, String> {
    let value = raw
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(PI_TEST_MODEL_DEFAULT);
    match value.split_once('/') {
        Some((provider, model))
            if !provider.trim().is_empty()
                && !model.trim().is_empty()
                && !value.contains(char::is_whitespace) =>
        {
            Ok(PiTestModel {
                provider: provider.to_string(),
                model: model.to_string(),
            })
        }
        _ => Err(format!(
            "{PI_TEST_MODEL_ENV}={value:?} is not `<provider>/<model>` (e.g. {PI_TEST_MODEL_DEFAULT:?})"
        )),
    }
}

/// The Pi provider and model every real-agent Pi test launches:
/// [`PI_TEST_MODEL_ENV`] when set, otherwise [`PI_TEST_MODEL_DEFAULT`].
///
/// Single source of truth, the [`codex_test_model`] shape: [`check_pi_available`]
/// probes this model and [`import_pi_credentials`] seeds this provider's login,
/// so the gate, the credential and the command a test launches cannot disagree.
/// A malformed override panics — it is a configuration defect, and reading it
/// as "skip" would report a test that never ran as passed.
pub fn pi_test_model() -> &'static PiTestModel {
    static MODEL: std::sync::OnceLock<PiTestModel> = std::sync::OnceLock::new();
    MODEL.get_or_init(|| {
        pi_test_model_from(std::env::var(PI_TEST_MODEL_ENV).ok().as_deref())
            .unwrap_or_else(|why| panic!("{why}"))
    })
}

/// Pi's agent directory on the host: `PI_CODING_AGENT_DIR` when set, else
/// `~/.pi/agent`, where `pi`'s `/login` stores `auth.json`. Read only.
fn host_pi_agent_dir() -> PathBuf {
    std::env::var_os("PI_CODING_AGENT_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| host_home().join(".pi").join("agent"))
}

/// The host's stored Pi login for `provider`, as its JSON entry, or `None` when
/// `auth.json` is missing, a symlink, unparsable or has no such entry. No
/// value leaves this function except to be written into an isolated copy.
fn host_pi_login(provider: &str) -> Option<serde_json::Value> {
    let bytes = read_credential_file_no_symlink(
        &host_pi_agent_dir().join("auth.json"),
        "Pi credentials not found",
        "~/.pi/agent/auth.json",
    )
    .ok()?;
    let mut auth: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    auth.as_object_mut()?
        .remove(provider)
        .filter(serde_json::Value::is_object)
}

/// How long an OAuth access token must still be valid when a scratch copy is
/// made of it — Pi's ([`pi_scratch_login`]), Claude's ([`claude_scratch_login`]),
/// Codex's ([`codex_scratch_login`]) and OpenCode's ([`opencode_scratch_auth`]).
/// Each copy carries no refresh token (PRD #1666, issue #1731), so a test that
/// outlives the token fails rather than refreshing. One hour covers a lane-2
/// test with its preflight many times over: the copy is made when that one test
/// starts, not when the run does.
pub(crate) const SCRATCH_LOGIN_RUN_MARGIN: Duration = Duration::from_secs(3600);

/// Whether an OAuth document key names a refresh token. Matched on the key, not
/// the value, the way [`pi_scratch_login`] matches; `last_refresh` (Codex's
/// timestamp of its last refresh, not a token) is the one exception.
fn is_refresh_token_key(key: &str) -> bool {
    key != "last_refresh" && key.to_ascii_lowercase().contains("refresh")
}

/// The `exp` claim (seconds since the epoch) of a JWT, read without verifying
/// it: the harness only needs to know whether the token lasts the run, and the
/// agent that receives it does the verifying. `None` for anything that is not a
/// three-part token with a base64url JSON payload carrying a numeric `exp`.
pub(crate) fn jwt_expiry_secs(token: &str) -> Option<u64> {
    let mut parts = token.split('.');
    let (_, payload, _) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let mut bytes = Vec::with_capacity(payload.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in payload.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()?
        .get("exp")?
        .as_u64()
}

/// Milliseconds since the epoch at `now`, `0` on a pre-epoch clock.
fn epoch_ms(now: std::time::SystemTime) -> u128 {
    now.duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis())
        .unwrap_or(0)
}

/// `Err` naming how long is left when `expires_ms` is less than
/// [`SCRATCH_LOGIN_RUN_MARGIN`] after `now_ms`. `what` names the login, and
/// `remedy` how to refresh it on the host; the message quotes no secret.
fn scratch_login_lasts_the_run(
    expires_ms: u128,
    now_ms: u128,
    what: &str,
    remedy: &str,
) -> Result<(), String> {
    let left_ms = expires_ms.saturating_sub(now_ms);
    if left_ms < SCRATCH_LOGIN_RUN_MARGIN.as_millis() {
        let when = if left_ms == 0 {
            "has expired".to_string()
        } else {
            format!("expires in {} min", left_ms / 60_000)
        };
        return Err(format!(
            "{what}'s access token {when}, less than the {} min a test run needs; {remedy}",
            SCRATCH_LOGIN_RUN_MARGIN.as_secs() / 60
        ));
    }
    Ok(())
}

/// The copy of the host's stored Pi login `entry` that a scratch agent
/// directory gets: every refresh token taken out, and refused unless its access
/// token is still valid for [`SCRATCH_LOGIN_RUN_MARGIN`] after `now`.
///
/// **Why no refresh token.** A refresh run in the scratch copy writes the new
/// tokens only there, and they go when the directory does. On a provider that
/// rotates refresh tokens, that leaves the host's own login holding a refresh
/// token the provider has already spent — a test run logging the developer out.
/// With only the access token copied, the scratch Pi has nothing to refresh
/// with, so no test run can move the provider's credential state.
///
/// **So the access token has to last the run.** An entry that carries a refresh
/// token is refused when it has no numeric `expires` (milliseconds since the
/// epoch, Pi's shape) or when that is less than the margin away, with the
/// remedy: log in again with `pi`, which refreshes the HOST login, where a
/// rotated token is kept. An entry with no refresh token (an API key) is copied
/// as it is. The refusal names no value from the entry.
pub(crate) fn pi_scratch_login(
    mut entry: serde_json::Value,
    now: std::time::SystemTime,
) -> Result<serde_json::Value, String> {
    let Some(fields) = entry.as_object_mut() else {
        return Ok(entry);
    };
    let refresh_keys: Vec<String> = fields
        .keys()
        .filter(|key| key.to_ascii_lowercase().contains("refresh"))
        .cloned()
        .collect();
    if refresh_keys.is_empty() {
        return Ok(entry);
    }
    let remedy = "log in again with `pi` and `/login` to refresh the host login; the test \
                  copy carries no refresh token, so it cannot refresh on its own";
    let Some(expires) = fields.get("expires").and_then(serde_json::Value::as_u64) else {
        return Err(format!(
            "the stored Pi login has a refresh token but no `expires` time, so the harness \
             cannot tell whether its access token lasts the run; {remedy}"
        ));
    };
    let now_ms = now
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis())
        .unwrap_or(0);
    let left_ms = u128::from(expires).saturating_sub(now_ms);
    if left_ms < SCRATCH_LOGIN_RUN_MARGIN.as_millis() {
        return Err(format!(
            "the stored Pi login's access token expires in {} min, less than the {} min a \
             test run needs; {remedy}",
            left_ms / 60_000,
            SCRATCH_LOGIN_RUN_MARGIN.as_secs() / 60
        ));
    }
    for key in refresh_keys {
        fields.remove(&key);
    }
    Ok(entry)
}

/// Seed Pi's credential for [`pi_test_model`]'s provider into the ISOLATED agent
/// directory `agent_dir` (a scratch HOME's `.pi/agent`, or whatever a test
/// passes as `PI_CODING_AGENT_DIR`), the shape [`import_codex_credentials`] has
/// for Codex. Only that one provider's entry is written, mode 0600, so neither
/// the host's other logins nor anything else in its `~/.pi/agent` reaches the
/// test. Nothing is ever written under the host's `~/.pi`.
///
/// A provider authenticated through its environment variable instead
/// ([`PiTestModel::env_key`] set and no stored login) writes nothing: the
/// caller forwards that variable. Returns the values a recording must redact,
/// which are also registered for diagnostic redaction here.
///
/// A stored OAuth login is copied WITHOUT its refresh token, and refused when
/// its access token would not last the run ([`pi_scratch_login`]), so a scratch
/// Pi can never refresh, and so never rotate the host's login out from under
/// it. The refresh token is still registered for redaction, with every other
/// value of the host entry, before anything is written.
pub fn import_pi_credentials(agent_dir: &Path) -> std::io::Result<Vec<String>> {
    let model = pi_test_model();
    let Some(entry) = host_pi_login(&model.provider) else {
        if pi_env_key().is_some() {
            return Ok(Vec::new());
        }
        return Err(std::io::Error::other(format!(
            "no stored Pi login for provider {:?} in ~/.pi/agent/auth.json — run `pi` and \
             `/login`, or set {PI_TEST_MODEL_ENV} to a model your credentials reach",
            model.provider
        )));
    };
    // Every value of the HOST entry, refresh token included, is registered
    // before anything is written or refused, so no later diagnostic can print
    // one in the clear.
    let mut redactions = Vec::new();
    collect_credential_values(
        &serde_json::json!({ model.provider.clone(): entry.clone() }),
        None,
        CredentialScope::AuthDocument,
        false,
        &mut redactions,
    );
    normalise_redactions(&mut redactions);
    register_diagnostic_redactions(redactions.clone());
    let entry = pi_scratch_login(entry, std::time::SystemTime::now()).map_err(|why| {
        std::io::Error::other(format!("Pi login for provider {:?}: {why}", model.provider))
    })?;
    let document = serde_json::json!({ model.provider.clone(): entry });
    std::fs::create_dir_all(agent_dir)?;
    let bytes = serde_json::to_vec(&document).map_err(std::io::Error::other)?;
    write_credential_file_atomic_0o600(&agent_dir.join("auth.json"), &bytes)?;
    Ok(redactions)
}

/// The environment variable that authenticates [`pi_test_model`]'s provider and
/// its value, when the provider takes one and it is set — for a test that
/// builds a Pi child's environment by hand (an in-process daemon's
/// `SpawnOptions.env`). A secret: thread it into the child, never print it.
pub fn pi_env_key() -> Option<(String, String)> {
    let key = pi_test_model().env_key()?;
    std::env::var(key)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(|value| (key.to_string(), value))
}

/// Does this `pi` output say the MODEL was refused, as opposed to the
/// credential, the network or a quota? Takes the output already lowercased.
/// Pi relays the provider's own wording: [`codex_probe_refused_model`]'s two
/// (measured through Pi on 2026-10-15 for the ChatGPT one), plus Pi's own
/// unknown-model message.
pub(crate) fn pi_probe_refused_model(lower_output: &str) -> bool {
    codex_probe_refused_model(lower_output)
        || (lower_output.contains("model") && lower_output.contains("not found"))
}

/// Runtime-skip helper for every real-agent Pi test: `pi` on PATH, a credential
/// for [`pi_test_model`]'s provider (a stored login, or its env key), and one
/// minimal `pi -p` turn on that model in an isolated agent directory seeded by
/// [`import_pi_credentials`]. Prints the provider/model it checked, so a run's
/// output names what it spent.
///
/// **A refused model panics instead of skipping** (issue #656's rule, applied to
/// Pi by PRD #1666): Pi is installed and authenticated by then, so the model id
/// is the one thing wrong, and a skip would be counted as a pass. A credential,
/// network or quota failure still skips.
pub fn check_pi_available() -> Result<(), String> {
    install_credential_redaction();
    let model = pi_test_model();
    eprintln!("[e2e] real-agent Pi model: {model}");
    if !cli_invocable("pi") {
        return Err("pi CLI not installed (could not invoke `pi --version`)".into());
    }
    let probe_home = race_safe_tempdir();
    let agent_dir = probe_home.path().join(".pi").join("agent");
    import_pi_credentials(&agent_dir).map_err(|e| e.to_string())?;

    let ceiling = load_scaled(CODEX_PREFLIGHT_BASE);
    let mut probe = std::process::Command::new("pi");
    probe
        .args(["--provider", &model.provider, "--model", &model.model])
        .args([
            "--no-approve",
            "-p",
            "Reply with exactly PI_AUTH_OK and do not use tools.",
        ])
        .current_dir(probe_home.path())
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", probe_home.path())
        .env("PI_CODING_AGENT_DIR", &agent_dir);
    if let Some((key, value)) = pi_env_key() {
        probe.env(key, value);
    }
    let (status, output) = run_codex_preflight(&mut probe, Instant::now() + ceiling)?;
    let Some(status) = status else {
        return Err(format!(
            "Pi preflight on {model} did not finish within {ceiling:?}"
        ));
    };
    let lower = output.to_ascii_lowercase();
    if !output.contains("PI_AUTH_OK") && pi_probe_refused_model(&lower) {
        discard_previous_recording(&current_test_name());
        panic!(
            "Pi is installed and has a credential for provider {:?}, but it refused model \
             {model}, so this real-agent test cannot run. Set {PI_TEST_MODEL_ENV} to a \
             `<provider>/<model>` these credentials accept, or update PI_TEST_MODEL_DEFAULT \
             ({PI_TEST_MODEL_DEFAULT:?}) in tests/common/lib.rs if the id was retired.",
            model.provider
        );
    }
    if !status.success() || !output.contains("PI_AUTH_OK") {
        return Err(format!(
            "Pi could not complete a one-turn probe on {model} (expired login, network or \
             quota); run `pi` and `/login`, or set {PI_TEST_MODEL_ENV}. {}",
            probe_failure_evidence(&status.to_string(), &output)
        ));
    }
    Ok(())
}

/// Compiled-in default cheap model for real-agent OpenCode e2e coverage.
///
/// OpenCode model ids are provider-qualified (`provider/model`); a bare
/// `gpt-4o-mini` is rejected as "Invalid model format". Haiku is the cheap model
/// CLAUDE.md rule 4 asks real-agent coverage to use, and the same one
/// `orchestration/delegate/014` runs its Claude arm on.
///
/// This deliberately does *not* route through OpenRouter. It used to: both call
/// sites hardcoded `openrouter/openai/gpt-4o-mini`, which billed metered
/// OpenRouter credit for coverage a subscription already paid for, and made two
/// OpenCode tests skip whenever that balance ran dry — with a skip reason naming
/// missing *credentials*, which were present the whole time.
///
/// **Moved off `openai/gpt-5.4-mini` on 2026-09-08 (issue #922), and NOT because
/// that id died.** Re-probed the same day: `opencode run --model
/// openai/gpt-5.4-mini` still returned its requested sentinel on the
/// ChatGPT-subscription (oauth) credential these boxes hold. What condemned it
/// is the shape of its failure when the credential runs out rather than the id
/// itself. #922 caught `opencode_auto_submits_daemon_injected_prompt` red with
/// the prompt visibly submitted and the model replying **"The usage limit has
/// been reached"** — a subscription quota, which is a *recurring* condition by
/// construction, not a one-off. That reply satisfies no assertion, so the test
/// dies on a missing answer token and reads as a product bug in the deck's
/// auto-submit path, which is precisely what it is not.
///
/// **The trade, stated rather than implied.** The `openai` oauth route cost
/// nothing per call, which is what originally chose it; this route is metered
/// Anthropic API billing, at Haiku prices on turns of a few hundred tokens
/// across two tests. In exchange:
///
/// * A metered key has no quota cliff to fall off mid-turn, so the recurring
///   red above stops recurring.
/// * It is the only provider the harness can authorise **from the environment
///   alone**, with no credential file on the host. [`INHERIT_PASS`] is
///   `PATH`, that key and `GEMINI_API_KEY`, and it is what crosses the
///   `TuiDeck` `env_clear`, so with an `anthropic/…` default a host holding
///   just that key can now RUN this coverage where it previously skipped. See
///   [`opencode_env_key_authorises`], whose provider match this default now
///   satisfies instead of being the case it excludes. An `openai/…` or
///   `openrouter/…` model still reaches its provider only through the imported
///   `auth.json`.
/// * A quota or credential problem is now visible to a preflight rather than
///   discovered mid-turn: [`check_opencode_available`] probes this model, so it
///   surfaces as a `SKIP:` naming the model (a hard failure under
///   `DOT_AGENT_DECK_REQUIRE_REAL_E2E=1`).
///
/// **A subscription host with no Anthropic key exports an `openai/…`
/// override its login accepts**, e.g.
/// `DOT_AGENT_DECK_OPENCODE_TEST_MODEL=openai/gpt-5.6-luna`. Which ids those
/// are changes on OpenAI's schedule: `openai/gpt-5.4-mini`, verified here on
/// 2026-09-08, was rejected for a ChatGPT login on 2026-10-04 (OpenCode
/// 1.18.34: "not supported when using Codex with a ChatGPT account", as were
/// `openai/gpt-5.4` and `openai/gpt-5.3-codex-spark`) while
/// `openai/gpt-5.6-luna` passed (issue #1564). So the probe's SKIP reason
/// ([`opencode_probe_failure_message`]) says how to find an accepted id
/// rather than naming one.
///
/// Nothing OpenCode-specific is lost by the provider move. What these two tests
/// assert is OpenCode's own surface — its composer paint, its auto-submit, its
/// `session.prompt` event, its plugin bridge — none of which varies by which
/// vendor answers the turn.
///
/// Probed 2026-09-08 in a virgin `HOME` with `ANTHROPIC_API_KEY` as the only
/// credential: `opencode run --model anthropic/claude-haiku-4-5-20251001`
/// returned its requested sentinel in 4.3 s and wrote no `auth.json` anywhere,
/// which is the same third-auth-path measurement #502/#785 recorded on
/// [`check_opencode_available`]. Both lane-2 OpenCode tests were then run
/// against this default with `DOT_AGENT_DECK_REQUIRE_REAL_E2E=1` and passed.
pub const OPENCODE_TEST_MODEL_DEFAULT: &str = "anthropic/claude-haiku-4-5-20251001";

/// Env var that overrides [`opencode_test_model`] on a host whose OpenCode
/// credentials cannot reach the default — e.g. one holding a
/// ChatGPT-subscription `opencode auth` login and no Anthropic key, which
/// exports an `openai/…` id that login accepts (`openai/gpt-5.6-luna` on
/// 2026-10-04; see [`OPENCODE_TEST_MODEL_DEFAULT`] for why no id is pinned
/// here), or one authenticated to OpenRouter alone, which exports
/// `openrouter/openai/gpt-4o-mini`.
pub const OPENCODE_TEST_MODEL_ENV: &str = "DOT_AGENT_DECK_OPENCODE_TEST_MODEL";

/// Cheap provider-qualified model used by real-agent OpenCode e2e coverage —
/// [`OPENCODE_TEST_MODEL_DEFAULT`] unless `DOT_AGENT_DECK_OPENCODE_TEST_MODEL`
/// is set to a non-empty value, which wins.
///
/// Mirrors [`codex_test_model`], and since issue #922 the two gates are
/// symmetric as well: [`check_opencode_available`] probes whatever this returns,
/// so a model these credentials cannot reach SKIPS rather than failing somewhere
/// inside a PTY wait with no mention of the model. (That asymmetry is what #922
/// walked into — an exhausted subscription quota reached the assertion as a
/// missing answer token and read as a defect in the deck.)
pub fn opencode_test_model() -> &'static str {
    static MODEL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    MODEL.get_or_init(|| {
        std::env::var(OPENCODE_TEST_MODEL_ENV)
            .ok()
            .map(|raw| raw.trim().to_string())
            .filter(|model| !model.is_empty())
            .unwrap_or_else(|| OPENCODE_TEST_MODEL_DEFAULT.to_string())
    })
}

/// Env var naming the OpenCode binary the real-agent tests run (PRD #2050), so
/// one machine can run them against OpenCode 1.x and 2.x side by side: the 2.x
/// curl installer writes to the same `~/.opencode/bin/opencode` the 1.x one
/// did, so whichever is on `PATH` is only one of the two. An absolute path, or
/// a name looked up on `PATH`; unset or empty means `opencode` from `PATH`.
/// The value [`OPENCODE_TEST_BIN_V1`] names the pinned OpenCode 1.x that
/// `scripts/box/bootstrap.sh` installs off `PATH`.
///
/// It reaches a real-agent pane through [`opencode_test_bin_dir`]: a directory
/// holding an `opencode` link to the chosen binary, which
/// [`TuiDeckBuilder::with_imported_opencode_credentials`] puts first on the
/// deck's `PATH` and [`path_with_opencode_test_bin`] puts first on a `PATH` a
/// test builds itself. It is deliberately NOT applied by [`contain_path`]:
/// `cargo test-e2e-live` is a superset run, and a lane-1 test that puts a stub
/// `opencode` on its `PATH` must keep finding the stub.
pub const OPENCODE_TEST_BIN_ENV: &str = "DOT_AGENT_DECK_OPENCODE_TEST_BIN";

/// The [`OPENCODE_TEST_BIN_ENV`] value naming the pinned OpenCode 1.x
/// ([`OPENCODE_PINNED_V1`]), so a run on the 1.x half needs no path:
/// `DOT_AGENT_DECK_OPENCODE_TEST_BIN=v1 cargo test-e2e-live <filter>`.
pub const OPENCODE_TEST_BIN_V1: &str = "v1";

/// Where `scripts/box/bootstrap.sh` installs the pinned OpenCode 1.x, off
/// `PATH`, relative to the home directory (PRD #2050). OpenCode 2's installer
/// owns `~/.opencode/bin/opencode`, so the 1.x half lives here.
pub const OPENCODE_PINNED_V1: &str = ".local/share/dot-agent-deck/opencode-1/bin/opencode";

/// The [`OPENCODE_TEST_BIN_ENV`] value naming the pinned OpenCode 2.x
/// ([`OPENCODE_PINNED_V2`]), as [`OPENCODE_TEST_BIN_V1`] names the 1.x (issue
/// #2051).
pub const OPENCODE_TEST_BIN_V2: &str = "v2";

/// Where `scripts/box/bootstrap.sh` installs the pinned OpenCode 2.x, relative
/// to the home directory: npm's own link under its prefix, which bootstrap
/// then links `~/.opencode/bin/opencode` to (issue #2051).
pub const OPENCODE_PINNED_V2: &str =
    ".local/share/dot-agent-deck/opencode-2/node_modules/.bin/opencode";

/// Set (non-empty) where the pinned OpenCode binaries are known to be
/// installed, as CI's lane-1 shards are (`scripts/install-pinned-opencode.sh`
/// runs before them on both backends): [`pinned_opencode_bin`] then fails a
/// test whose binary is missing instead of letting it skip (issue #2051).
pub const REQUIRE_PINNED_OPENCODE_ENV: &str = "DAD_E2E_REQUIRE_PINNED_OPENCODE";

/// The pinned real OpenCode `major`.x (1 or 2) under the host's home — the
/// [`OPENCODE_TEST_BIN_V1`] / [`OPENCODE_TEST_BIN_V2`] choice of
/// [`OPENCODE_TEST_BIN_ENV`], resolved directly so one test can run both — once
/// its `--version` reports that major (issue #2051). `Err` says what is
/// missing, for [`skip_unless!`]; with [`REQUIRE_PINNED_OPENCODE_ENV`] set it
/// panics instead, so a CI shard missing its install goes red rather than
/// green.
pub fn pinned_opencode_bin(major: u32) -> Result<PathBuf, String> {
    let (choice, rel) = match major {
        1 => (OPENCODE_TEST_BIN_V1, OPENCODE_PINNED_V1),
        2 => (OPENCODE_TEST_BIN_V2, OPENCODE_PINNED_V2),
        _ => panic!("no pinned OpenCode {major}.x"),
    };
    let found = resolve_opencode_test_bin(choice, &host_home(), std::ffi::OsStr::new(""))
        .ok_or_else(|| {
            format!(
                "the pinned OpenCode {major}.x is not installed at ~/{rel}; install it with \
                 scripts/install-pinned-opencode.sh (or scripts/box/bootstrap.sh)"
            )
        })
        .and_then(|bin| {
            let output = std::process::Command::new(&bin)
                .arg("--version")
                .current_dir(std::env::temp_dir())
                .stdin(std::process::Stdio::null())
                .output()
                .map_err(|e| format!("could not run `{} --version`: {e}", bin.display()))?;
            match parse_opencode_version(&String::from_utf8_lossy(&output.stdout)) {
                Some((found, _, _)) if found == major => Ok(bin),
                other => Err(format!(
                    "`{} --version` reports {other:?}, not OpenCode {major}.x",
                    bin.display()
                )),
            }
        });
    if let Err(why) = &found
        && std::env::var(REQUIRE_PINNED_OPENCODE_ENV).is_ok_and(|v| !v.trim().is_empty())
    {
        panic!("{REQUIRE_PINNED_OPENCODE_ENV} is set, so this is a failure, not a skip: {why}");
    }
    found
}

/// The OpenCode binary [`OPENCODE_TEST_BIN_ENV`] selects, resolved to a path:
/// the variable's value (looked up on `PATH` when it has no `/`), else the
/// first `opencode` on `PATH`. `None` when nothing resolves, which the
/// preflights report with [`opencode_test_bin_missing`].
pub fn opencode_test_bin() -> Option<&'static Path> {
    static BIN: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    BIN.get_or_init(|| {
        resolve_opencode_test_bin(
            &opencode_test_bin_choice(),
            &host_home(),
            &std::env::var_os("PATH").unwrap_or_default(),
        )
    })
    .as_deref()
}

/// [`OPENCODE_TEST_BIN_ENV`]'s value, trimmed; `opencode` when unset or empty.
fn opencode_test_bin_choice() -> String {
    std::env::var(OPENCODE_TEST_BIN_ENV)
        .ok()
        .map(|raw| raw.trim().to_string())
        .filter(|raw| !raw.is_empty())
        .unwrap_or_else(|| "opencode".to_string())
}

/// [`opencode_test_bin`]'s resolution with its inputs passed in: `v1` and `v2`
/// are the pinned 1.x and 2.x under `home`, a value with a `/` is a path, and
/// anything else is a name looked up on `path`. Only an existing file
/// resolves.
pub(crate) fn resolve_opencode_test_bin(
    chosen: &str,
    home: &Path,
    path: &std::ffi::OsStr,
) -> Option<PathBuf> {
    for (name, rel) in [
        (OPENCODE_TEST_BIN_V1, OPENCODE_PINNED_V1),
        (OPENCODE_TEST_BIN_V2, OPENCODE_PINNED_V2),
    ] {
        if chosen == name {
            let pinned = home.join(rel);
            return pinned.is_file().then_some(pinned);
        }
    }
    if chosen.contains('/') {
        let path = PathBuf::from(chosen);
        return path.is_file().then_some(path);
    }
    std::env::split_paths(path)
        .map(|dir| dir.join(chosen))
        .find(|candidate| candidate.is_file())
}

/// Why [`opencode_test_bin`] found nothing, for a preflight's `SKIP:`: for
/// `v1`, where the pinned 1.x belongs and the script that installs it.
pub fn opencode_test_bin_missing() -> String {
    let choice = opencode_test_bin_choice();
    if choice == OPENCODE_TEST_BIN_V1 || choice == OPENCODE_TEST_BIN_V2 {
        let rel = if choice == OPENCODE_TEST_BIN_V1 {
            OPENCODE_PINNED_V1
        } else {
            OPENCODE_PINNED_V2
        };
        format!(
            "the pinned OpenCode that {OPENCODE_TEST_BIN_ENV}={choice} names is not installed at \
             ~/{rel}; install it with scripts/box/bootstrap.sh"
        )
    } else {
        format!(
            "OpenCode CLI not installed (no `opencode` on PATH, or {OPENCODE_TEST_BIN_ENV} names \
             a binary that does not exist)"
        )
    }
}

/// Parse what `opencode --version` prints into `(major, minor, patch)`: 2.x
/// prints `opencode v2.2.5`, 1.x prints `1.18.35` (both measured 2026-10-31).
pub fn parse_opencode_version(text: &str) -> Option<(u32, u32, u32)> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let version = line.strip_prefix("opencode").unwrap_or(line).trim_start();
    let version = version.strip_prefix('v').unwrap_or(version);
    let mut parts = version.splitn(3, '.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch: String = parts
        .next()?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    Some((major, minor, patch.parse().ok()?))
}

/// The version of [`opencode_test_bin`], asked once per test process.
/// `--version` starts no service and writes no session on either version.
pub fn opencode_test_version() -> Result<(u32, u32, u32), String> {
    static VERSION: std::sync::OnceLock<Result<(u32, u32, u32), String>> =
        std::sync::OnceLock::new();
    VERSION
        .get_or_init(|| {
            let bin = opencode_test_bin().ok_or_else(opencode_test_bin_missing)?;
            let output = std::process::Command::new(bin)
                .arg("--version")
                .current_dir(std::env::temp_dir())
                .stdin(std::process::Stdio::null())
                .output()
                .map_err(|e| format!("could not run `{} --version`: {e}", bin.display()))?;
            let text = String::from_utf8_lossy(&output.stdout);
            if !output.status.success() {
                return Err(format!(
                    "`{} --version` failed ({})",
                    bin.display(),
                    output.status
                ));
            }
            parse_opencode_version(&text).ok_or_else(|| {
                format!(
                    "could not read a version from `{} --version`: {:?}",
                    bin.display(),
                    text.trim()
                )
            })
        })
        .clone()
}

/// Whether [`opencode_test_bin`] is OpenCode 2.x or later, whose top-level
/// `opencode` takes no `--model`, has `mini` as a subcommand rather than a
/// flag, and joins a shared background service unless given `--standalone`.
/// False when the version cannot be read, so a broken binary keeps the 1.x
/// command line and fails in the preflight that reads the version.
pub fn opencode_test_is_v2() -> bool {
    opencode_test_version().is_ok_and(|(major, _, _)| major >= 2)
}

/// Preflight for a test that needs one OpenCode major version (PRD #2050). Use
/// with [`skip_unless!`]: on another version it SKIPS naming the binary, the
/// version it found and the knob that picks another, and
/// `DOT_AGENT_DECK_REQUIRE_REAL_E2E=1` turns that skip into a failure.
pub fn require_opencode_major(major: u32) -> Result<(), String> {
    let (found, minor, patch) = opencode_test_version()?;
    if found == major {
        return Ok(());
    }
    Err(format!(
        "this test needs OpenCode {major}.x, but {} is {found}.{minor}.{patch}; point \
         {OPENCODE_TEST_BIN_ENV} at an OpenCode {major}.x binary",
        opencode_test_bin().map_or_else(|| "opencode".into(), |p| p.display().to_string())
    ))
}

/// A directory whose only entry is an `opencode` link to [`opencode_test_bin`],
/// created once per test process, or `None` when [`OPENCODE_TEST_BIN_ENV`] is
/// unset (the `opencode` already on `PATH` is the one chosen) or names nothing.
pub fn opencode_test_bin_dir() -> Option<&'static Path> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var(OPENCODE_TEST_BIN_ENV)
            .ok()
            .filter(|raw| !raw.trim().is_empty())?;
        let bin = std::fs::canonicalize(opencode_test_bin()?).ok()?;
        // Kept for the process's lifetime: every pane started from it needs it.
        let dir = harness_tempdir()
            .expect("create the OpenCode test-binary directory")
            .keep();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&bin, dir.join("opencode"))
            .expect("link the chosen OpenCode binary");
        #[cfg(not(unix))]
        std::fs::copy(&bin, dir.join("opencode")).expect("copy the chosen OpenCode binary");
        Some(dir)
    })
    .as_deref()
}

/// `path` with [`opencode_test_bin_dir`] first, for a `PATH` a real-agent
/// OpenCode test builds itself; `path` unchanged when no override is set.
pub fn path_with_opencode_test_bin(path: &str) -> String {
    let Some(dir) = opencode_test_bin_dir() else {
        return path.to_string();
    };
    std::env::join_paths(std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(path)))
        .expect("PATH entries join")
        .to_string_lossy()
        .into_owned()
}

/// What an interactive OpenCode shows once a prompt typed into it can be
/// submitted: its mode line (`Build auto · <model>` under the full TUI's
/// composer on both majors, `Build · <model>` in 2.x mini's footer, ` BUILD `
/// in 1.x `--mini`, so compare case-blind there), which follows the
/// composer's `Ask anything` placeholder by about 0.2 s. Wait for it before
/// typing.
///
/// PRD #2050, measured on OpenCode 2.2.5 in a raw PTY outside the deck: a
/// prompt typed the moment `Ask anything` appeared, then submitted once it was
/// on screen, was dropped with no session written in 2 of 3 trials (and in
/// `inbox/opencode/016`, `018`, `019`, `status/blocked/023` and
/// `telemetry/otlp/007`, which typed at that moment); gated on this line, 6 of
/// 6 were submitted. 1.x draws the line too (uppercase in `--mini`).
pub const OPENCODE_SUBMIT_READY: &str = "Build";

/// The command line that starts an interactive OpenCode on [`opencode_test_model`]
/// for whichever major version [`opencode_test_bin`] is, with `extra` appended
/// (shell words, e.g. `--prompt '…'`):
///
/// - **1.x:** `opencode --model M [--auto] [--mini]`, as every lane-2 OpenCode
///   test ran before PRD #2050.
/// - **2.x:** `opencode [mini] --standalone [--auto]`. The model comes from the
///   `model` key [`import_opencode_credentials`] writes into the test HOME's
///   `opencode.json` (2.x reads `model` as `provider/model`,
///   `packages/schema/src/config/model.ts` at tag v2.2.5; measured: with it
///   `opencode run` answered on `claude-haiku-4-5-20251001`, without it on a
///   free default), because top-level `opencode` rejects `--model` (`ERROR
///   Unrecognized flag: --model`). `--standalone` keeps the test off the
///   machine's shared background service (`opencode serve --service`, fixed
///   port 127.0.0.1:49374, which a per-test HOME does not isolate). It is
///   written here, not left to the deck, because a wrapper script the deck
///   cannot see into gets no `--standalone` from it, and a test client that
///   joined the developer's service would run in the developer's HOME. `mini`
///   takes no `--auto` on 2.x (`opencode mini --help`), so it is dropped there.
pub fn opencode_interactive_command(mini: bool, auto: bool, extra: &str) -> String {
    let mut words: Vec<String> = vec!["opencode".into()];
    if opencode_test_is_v2() {
        if mini {
            words.push("mini".into());
        }
        words.push("--standalone".into());
        if auto && !mini {
            words.push("--auto".into());
        }
    } else {
        words.push("--model".into());
        words.push(opencode_test_model().into());
        if auto {
            words.push("--auto".into());
        }
        if mini {
            words.push("--mini".into());
        }
    }
    if !extra.trim().is_empty() {
        words.push(extra.trim().into());
    }
    words.join(" ")
}

/// Arguments after `opencode` for one non-interactive turn on
/// [`opencode_test_model`]: `run --model M PROMPT` on 1.x, plus `--standalone`
/// on 2.x for the reason [`opencode_interactive_command`] gives (`run` keeps
/// `--model` on 2.x, and refuses an unknown id: `Model unavailable: …`).
pub fn opencode_run_args(prompt: &str) -> Vec<String> {
    let mut args = vec!["run".to_string()];
    if opencode_test_is_v2() {
        args.push("--standalone".into());
    }
    args.extend([
        "--model".to_string(),
        opencode_test_model().to_string(),
        prompt.to_string(),
    ]);
    args
}

/// Upper bound on [`check_codex_available`]'s two `codex` calls together — the
/// `login status` check and the model probe — on a quiet box. They share one
/// deadline of [`load_scaled`] of this, as [`OPENCODE_PROBE_BASE`] bounds the
/// OpenCode probe, so a starved box waits up to [`MAX_LOAD_FACTOR`] times as
/// long.
///
/// Unbounded until PRD #1631's lane-2 run, where `codex_hooks_001`'s isolated
/// retry spent more than 120 s here (its deck was built only after the +120 s
/// load sample) on a box with `io full` near 70%, ran its scenario green in
/// about 40 s, and was SIGKILLed at nextest's 180 s with no skip, no failure
/// message and no grid. A wedged `codex` now reports here instead, naming the
/// call and the ceiling. Scaled to the maximum the ceiling is 360 s, which is
/// why `codex_hooks_001`'s kill window in `.config/nextest.toml` sits above it.
const CODEX_PREFLIGHT_BASE: Duration = Duration::from_secs(60);

/// Run one preflight `codex` call to completion or to `deadline`, killing it
/// there. Output goes to a FILE rather than pipes for the reason
/// [`opencode_model_probe`] gives. Returns the exit status, or `None` when the
/// deadline killed it, with stdout and stderr together. Public so a test file's
/// own Codex preflight (`codex_live_001`'s sandbox probe) gets the same bounded,
/// kill-only-this-child wait without a sleep of its own (linkage-check rule 5).
pub fn run_codex_preflight(
    command: &mut std::process::Command,
    deadline: Instant,
) -> Result<(Option<std::process::ExitStatus>, String), String> {
    let sink = harness_tempfile()
        .map_err(|e| format!("could not create the Codex preflight output file: {e}"))?;
    let open = || {
        sink.as_file()
            .try_clone()
            .map_err(|e| format!("could not open the Codex preflight output file: {e}"))
    };
    let mut child = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(open()?))
        .stderr(std::process::Stdio::from(open()?))
        .spawn()
        .map_err(|e| format!("could not run the Codex preflight: {e}"))?;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(e) => return Err(format!("could not wait on the Codex preflight: {e}")),
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    Ok((
        status,
        std::fs::read_to_string(sink.path()).unwrap_or_default(),
    ))
}

/// Runtime-skip helper for real Codex coverage. A version check alone is not
/// enough: this verifies persisted auth and performs one minimal model request,
/// so expired credentials, 401 responses, and unreachable accounts skip cleanly
/// before the PTY scenario starts. Both `codex` calls share one load-scaled
/// deadline ([`CODEX_PREFLIGHT_BASE`]).
///
/// **One outcome panics instead of skipping**: a logged-in Codex that refuses
/// the model ([`codex_probe_refused_model`]), since issue #656 — see the comment
/// at that branch.
pub fn check_codex_available() -> Result<(), String> {
    install_credential_redaction();
    if !cli_invocable("codex") {
        return Err("Codex CLI not installed (could not invoke `codex --version`)".into());
    }

    // Both commands below read the login that `codex_test_model` and
    // `import_codex_credentials` read, `~/.codex/auth.json`, rather than an
    // ambient `CODEX_HOME` the launched test never sees (the harness clears the
    // environment). Otherwise a host whose `CODEX_HOME` holds the other auth
    // mode would be probed with the wrong login and, since #656, fail on a
    // model refusal that the test itself would not meet.
    let auth_path = host_home().join(".codex").join("auth.json");
    let auth_is_regular = std::fs::symlink_metadata(&auth_path)
        .map(|meta| meta.file_type().is_file())
        .unwrap_or(false);
    if !auth_is_regular {
        return Err(
            "Codex credentials not found at ~/.codex/auth.json — log in with `codex login`".into(),
        );
    }
    // Issue #1731: the probe runs in a scratch `CODEX_HOME` holding the same
    // access-only copy a test gets ([`seed_codex_scratch_auth`]), not in the
    // host's `~/.codex`. So it measures the login the test will run with, a
    // login that would not last the run is a skip here rather than a panic at
    // launch, and no probe — one per gated test, run concurrently — can
    // refresh the developer's own login.
    let probe_home = race_safe_tempdir();
    let codex_home = probe_home.path().join(".codex");
    seed_codex_scratch_auth(&codex_home).map_err(|e| e.to_string())?;

    let ceiling = load_scaled(CODEX_PREFLIGHT_BASE);
    let deadline = Instant::now() + ceiling;
    let timed_out = |call: &str| {
        format!(
            "Codex preflight `{call}` did not finish within {ceiling:?} (the shared ceiling \
             for `codex login status` and the model probe, scaled with contention)"
        )
    };

    let (login_status, login_text) = run_codex_preflight(
        std::process::Command::new("codex")
            .args(["login", "status"])
            .env("CODEX_HOME", &codex_home),
        deadline,
    )?;
    let Some(login_status) = login_status else {
        return Err(timed_out("codex login status"));
    };
    if !login_status.success() || login_text.to_ascii_lowercase().contains("not logged") {
        return Err("Codex is not authenticated — log in with `codex login`".into());
    }

    let final_message =
        harness_tempfile().map_err(|e| format!("could not create Codex probe output file: {e}"))?;
    let mut probe = std::process::Command::new("codex");
    probe
        .args([
            "exec",
            "--ephemeral",
            "--ignore-user-config",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--model",
            codex_test_model(),
            "-c",
            "model_reasoning_effort=\"low\"",
            "--color",
            "never",
        ])
        .arg("--output-last-message")
        .arg(final_message.path())
        .arg(format!(
            "Reply with exactly {CODEX_PROBE_ANSWER} and do not use tools."
        ))
        .env("CODEX_HOME", &codex_home);
    let (probe_status, probe_text) = run_codex_preflight(&mut probe, deadline)?;
    let Some(probe_status) = probe_status else {
        return Err(timed_out("codex exec"));
    };
    let model_reply = std::fs::read_to_string(final_message.path()).unwrap_or_default();
    // Issue #656: a refused MODEL fails the test instead of skipping it. By this
    // point Codex is installed and logged in, so the developer has what these
    // tests need, and the one thing wrong is the model id — a configuration
    // defect, never a transient. As a skip it was invisible: nextest counts a
    // skipped test as passed and hides its `SKIP:` line, which is how the
    // previous default ran no Codex coverage on every ChatGPT-login host while
    // reporting green. A credential, network or quota failure still skips below.
    let outcome = codex_probe_outcome(probe_status.success(), &model_reply, &probe_text);
    if outcome == CodexProbeOutcome::ModelRefused {
        discard_previous_recording(&current_test_name());
        panic!(
            "Codex is installed and logged in (auth_mode {:?}), but it refused model {:?}, so \
             this real-agent test cannot run. Set {} to a model these credentials accept, or \
             update the default for this auth mode in tests/common/lib.rs if OpenAI retired \
             it. Measured choices: ChatGPT login {:?}, API key {:?}",
            codex_auth_mode().unwrap_or_else(|| "unknown".to_string()),
            codex_test_model(),
            CODEX_TEST_MODEL_ENV,
            CODEX_TEST_MODEL_CHATGPT_DEFAULT,
            CODEX_TEST_MODEL_API_KEY_DEFAULT,
        );
    }
    if outcome != CodexProbeOutcome::Answered {
        return Err(format!(
            "Codex could not complete a one-turn probe on model {} with the current \
             authentication (expired login, network or quota). Run `codex login status`, \
             and if the model is the problem set {} to one these credentials can reach. {}",
            codex_test_model(),
            CODEX_TEST_MODEL_ENV,
            probe_failure_evidence(&probe_status.to_string(), &probe_text),
        ));
    }
    Ok(())
}

/// Whether a real Devin CLI can run in this environment. Pair with
/// `skip_unless!` so a host without Devin skips the real-agent test cleanly.
///
/// Deliberately does NOT run a model probe the way [`check_codex_available`]
/// does. Devin bills every inference call to the user's Cognition account, so a
/// probe would spend real money on every `cargo test-e2e` run just to decide
/// whether to spend more. `devin auth status` reaches the account without
/// inference and distinguishes a logged-out host from a logged-in one.
pub fn check_devin_available() -> Result<(), String> {
    install_credential_redaction();
    if !cli_invocable("devin") {
        return Err("Devin CLI not installed (could not invoke `devin --version`)".into());
    }

    let creds = host_home()
        .join(".local")
        .join("share")
        .join("devin")
        .join("credentials.toml");
    let creds_is_regular = std::fs::symlink_metadata(&creds)
        .map(|meta| meta.file_type().is_file())
        .unwrap_or(false);
    if !creds_is_regular {
        return Err("Devin credentials not found at \
                    ~/.local/share/devin/credentials.toml — log in with `devin auth login`"
            .into());
    }

    let status = std::process::Command::new("devin")
        .args(["auth", "status"])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("could not check Devin auth status: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&status.stdout),
        String::from_utf8_lossy(&status.stderr)
    );
    if !status.status.success() || !text.to_ascii_lowercase().contains("logged in") {
        return Err("Devin is not authenticated — log in with `devin auth login`".into());
    }
    Ok(())
}

/// Import the host user's Devin credentials into the isolated per-test HOME and
/// seed a config that can run unattended. Returns the strings a successful-run
/// recording must redact.
///
/// Two pieces are non-obvious, and both were measured against devin 3000.3.27
/// rather than inferred:
///
/// - The host `config.json` is copied for its `version` / `devin.org_id` /
///   `shell.setup_complete` keys. Without them Devin runs its first-run setup
///   wizard instead of the prompt, and the run ends without doing any work.
/// - `respect_workspace_trust` is written `false`. Devin refuses to run in an
///   untrusted directory and the per-test fixture dir is always untrusted. This
///   is belt-and-braces alongside the CLI flag the test passes — only the flag
///   is documented to take effect in print mode.
///
/// `devin.org_id` identifies the user's Cognition org, so it is returned as a
/// redaction rather than being allowed into a recorded cast.
pub fn import_devin_credentials(test_home: &Path) -> std::io::Result<Vec<String>> {
    let share = host_home().join(".local").join("share").join("devin");
    let bytes = read_credential_file_no_symlink(
        &share.join("credentials.toml"),
        "Devin credentials not found at ~/.local/share/devin/credentials.toml — log in with \
         `devin auth login`",
        "~/.local/share/devin/credentials.toml",
    )?;
    let dst_share = test_home.join(".local").join("share").join("devin");
    std::fs::create_dir_all(&dst_share)?;
    write_credential_file_atomic_0o600(&dst_share.join("credentials.toml"), &bytes)?;

    // Seed the config from the host's so the setup wizard stays out of the way.
    // A missing or unparsable host config is fine: those keys are simply absent
    // on a machine that has never run setup, and `check_devin_available` has
    // already established the account itself is usable.
    let host_config = host_home()
        .join(".config")
        .join("devin")
        .join("config.json");
    let mut root: serde_json::Value = std::fs::read(&host_config)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if !root.is_object() {
        root = serde_json::json!({});
    }
    let mut redactions = Vec::new();
    if let Some(org) = root
        .get("devin")
        .and_then(|d| d.get("org_id"))
        .and_then(|v| v.as_str())
        && !org.is_empty()
    {
        redactions.push(org.to_string());
    }
    root["respect_workspace_trust"] = serde_json::Value::Bool(false);

    let dst_config_dir = test_home.join(".config").join("devin");
    std::fs::create_dir_all(&dst_config_dir)?;
    write_credential_file_atomic_0o600(
        &dst_config_dir.join("config.json"),
        serde_json::to_string_pretty(&root)?.as_bytes(),
    )?;
    register_diagnostic_redactions(redactions.clone());
    Ok(redactions)
}

/// Helper: returns true when `bin --version` exits 0, false otherwise
/// (binary missing, returns non-zero, etc.). Used by the
/// `check_*_available()` helpers — extracted so the BoolNot trait
/// from M2 can be retired (M3.1 auditor Nit 5).
fn cli_invocable(bin: &str) -> bool {
    // Issue #2132: a preflight can run before anything else in the harness.
    assert_agent_bin_pin_usable();
    std::process::Command::new(bin)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// PRD #126: opt-in switch that turns every runtime skip into a hard failure.
///
/// A runtime skip prints `SKIP: [e2e] …` and RETURNS NORMALLY, so nextest reports a
/// skipped real-agent test as **passed**. A pre-PR `cargo test-e2e` can
/// therefore read fully green while a real-agent scenario asserted nothing at
/// all. Set this to a truthy value on any run whose whole point is that the
/// real-agent coverage actually executed (release gates, a feature's lane-2
/// verification);
/// leave it unset for ad-hoc runs on a machine without the credentials, where
/// the permissive skip is the useful behavior.
pub const REQUIRE_REAL_E2E_ENV: &str = "DOT_AGENT_DECK_REQUIRE_REAL_E2E";

/// Whether [`REQUIRE_REAL_E2E_ENV`] is set to a truthy value. `0`, `false`,
/// `no`, empty and unset all mean "permissive skips"; anything else opts in.
#[allow(dead_code)]
pub fn require_real_e2e() -> bool {
    match std::env::var(REQUIRE_REAL_E2E_ENV) {
        Ok(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "no" | "off"
        ),
        Err(_) => false,
    }
}

/// Body of the `skip_unless!` early-return: if `result` is `Err`,
/// print `SKIP: [e2e] <reason>` to stderr and indicate to the caller it
/// should return. Pairs with the `skip_unless!` macro below.
///
/// Under [`REQUIRE_REAL_E2E_ENV`] the same `Err` **panics** instead, carrying
/// the reason, so an unmet precondition is reported as a failure rather than
/// disappearing into a green run.
///
/// # The `[e2e]` marker is load-bearing (issue #502/#785)
///
/// `SKIP: ` on its own does NOT identify this function. Both e2e aliases carry
/// `--workspace` (issue #489), so a run also selects `xtask/` and the root
/// package's unit tests, and several of those print their own `SKIP: ` lines
/// when a tool they drive is absent — `xtask/linkage-check/src/junit_strip.rs`,
/// `pin_lockstep.rs`, `verify_pr_stream.rs`, `issue_labeler_memory.rs`,
/// `clean_tmp.rs` and `src/ui.rs`. Anyone counting runtime skips to answer "did
/// any real-agent test actually run?" — the grep in `docs/develop/e2e-lanes.md`
/// is the canonical one — folds every one of those unrelated skips into the
/// number without the marker.
///
/// The marker narrows the population; it does not AUTHENTICATE it. Any selected
/// test can print any line, and this function takes an arbitrary `String`, so
/// nothing downstream may treat a matching line as trustworthy metadata.
/// `.claude/skills/verify-pr/checks.sh` deliberately keeps
/// the broader marker-less pattern, because it runs against whatever branch is
/// checked out, including ones predating this marker.
#[doc(hidden)]
pub fn _skip_if_err(result: Result<(), String>) -> bool {
    // Issue #2132: a `DAD_AGENT_BIN` the constructor refused must not turn into
    // a skip, or into a pass on whatever agent `PATH` held, in a test whose
    // preflight runs an agent by name before any other harness call.
    assert_agent_bin_pin_usable();
    // Issue #502/#785 audit S1. The narrowest choke point that covers every
    // runtime credential preflight: `skip_unless!` is what wraps each
    // `check_*_available` call, so a test that gates on a credential passes
    // through here whatever else it shares with the harness — for most of them,
    // as the first statement in the test body — and for some it is the ONLY
    // thing they share with the harness at all.
    // `e2e_pi_worker.rs` is the case that made this necessary — it defines its
    // own file-local `check_pi_available`, never calls a `common::check_*` or an
    // importer, drives an IN-PROCESS daemon (so no `TuiDeckBuilder::launch`),
    // forwards `ANTHROPIC_API_KEY` to a real pi worker by hand, and then reads
    // `registry.snapshot()` straight into `assert!` messages. Every other
    // installation site would have missed it.
    //
    // It also covers the panic below: `reason` is caller-supplied text, and the
    // require-real assertion interpolates it.
    install_credential_redaction();
    match result {
        Ok(()) => false,
        Err(reason) => {
            // PR #805 audit blocker 3: a runtime skip is one of the routes that
            // used to leave the previous run's `full-stream.cast` in place while
            // nextest reported the test as PASSED — the worst shape of the
            // problem, because "it passed" and "it recorded nothing" look
            // identical. Discarded before the require-real assertion so the
            // stale artifact goes whichever way that assertion falls.
            discard_previous_recording(&current_test_name());
            assert!(
                !require_real_e2e(),
                "{REQUIRE_REAL_E2E_ENV} is set, so this real-agent test must RUN, not skip: \
                 {reason}"
            );
            eprintln!("SKIP: [e2e] {reason}");
            true
        }
    }
}

/// Decision 26 / Decision 8 runtime-skip shorthand. Use at the top
/// of a chain-smoke test:
///
/// ```ignore
/// skip_unless!(common::check_claude_available());
/// ```
///
/// Prints `SKIP: [e2e] <reason>` to stderr and returns from the calling
/// function when the environment isn't capable of running the test. The `[e2e]`
/// marker is what separates these from the other `SKIP: ` producers a
/// `--workspace` run selects — see [`_skip_if_err`].
#[macro_export]
macro_rules! skip_unless {
    ($expr:expr) => {
        if $crate::_skip_if_err($expr) {
            return;
        }
    };
}

/// Host user's HOME directory at test-runner launch time, used by
/// the credential-availability checks and the credential-import copy
/// path. Resolved from the parent process's env (not from the
/// already-redirected per-test tempdir HOME).
fn host_home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").expect("HOME is set on the host"))
}

/// Copy the host user's Claude Code credentials + settings into the
/// per-test tempdir HOME. Strips any `hooks` entries from the
/// imported `settings.json` (the deck auto-installs its own hooks
/// pointing at the per-test socket — leaving the host's hook entries
/// in place would invoke the developer's real hook commands inside
/// the test). M3.1 auditor S2 + S3: write the destination with mode
/// 0o600 atomically; refuse source files that are symlinks.
///
/// **The credentials file is an access-only copy (issue #1731)**: the
/// `claudeAiOauth` login without its refresh token, and no `mcpOAuth`
/// ([`claude_scratch_login`]). A login whose access token would not last
/// [`SCRATCH_LOGIN_RUN_MARGIN`] is refused with the remedy rather than copied.
/// Every value of the source document, refresh tokens included, is registered
/// for redaction before anything is written.
///
/// # Returns the credential values the recording must redact (issue #502/#785)
///
/// Same contract as [`import_codex_credentials`], [`import_opencode_credentials`]
/// and [`import_devin_credentials`], and it is the last of the four to get one.
/// This importer used to register NOTHING from the documents it copies, on the
/// stated ground that "the Claude credential set itself is never rendered (it is
/// a file the agent reads)". The security audit of PR #805 named that as a
/// blocker and it was right: never-rendered is a CONVENTION, not a structural
/// property. An agent command, a contributor-authored test, an auth diagnostic
/// or an accidental `cat` of the file paints the document onto the terminal, and
/// the Codex importer's own rationale already treats exactly that ("a test
/// dumping the file") as a sink. The same reasoning applies here, and the stakes
/// are higher rather than lower: lane-2 tests deliberately drive real agents and
/// record their terminal capture, and most of them take the ordinary
/// OAuth-backed Claude route — precisely the one that had no registration. This
/// registration is what keeps the credential out of the bytes in the first
/// place.
///
/// Both copied documents go through [`collect_credential_values`], at DIFFERENT
/// widths (see [`CredentialScope`]): the OAuth credential set is an auth
/// document and gets the same 16-byte floor the other three importers use, while
/// the hook-stripped `settings.json` — which the M4.6 review already flagged as
/// carrying "the same tokens / sensitive config that motivate the 0o600 mode on
/// credentials.json" — is a CONFIGURATION document and gets the sensitive-key
/// rule only, because a real one is mostly long strings that are not secrets. The values are registered for DIAGNOSTIC redaction here as
/// well as returned, so the routes with no `TuiDeck` — [`seed_claude_worker_home`],
/// and through it `e2e_pi_orchestrator.rs` and `e2e_delegate_work_done_chain.rs`
/// — are covered without having to remember to, and so the panic seam and the
/// raw JUnit report inherit it alongside `full-stream.cast` and `final-grid.*`.
///
/// Deliberately NOT registered by THIS importer: the `~/.claude.json` that
/// [`seed_claude_project_trust`] writes. It carries the host `oauthAccount`,
/// which is account IDENTITY (a uuid, an email, an organisation name) and not a
/// credential, and `collect_credential_values`' 16-byte floor would sweep the
/// whole file up — trading credential coverage for the readability of every grid
/// a developer reads. The one credential derivative it does hold, the API key's
/// 20-character approval suffix, is registered by
/// [`api_key_recording_redactions`] whenever a key is present. Its identity
/// fields are registered separately and by NAME, where they are written — see
/// [`claude_identity_redactions`] (PR #805 audit P2).
pub fn import_claude_credentials(test_home: &Path) -> std::io::Result<Vec<String>> {
    import_claude_login(test_home).map(|login| login.redactions)
}

/// What [`import_claude_login`] seeded into a test HOME.
#[derive(Debug, Default)]
pub(crate) struct ClaudeLogin {
    /// The values the recording must redact, as [`import_claude_credentials`]
    /// returns them.
    pub(crate) redactions: Vec<String>,
    /// PRD #2662: the long-lived token ([`claude_oauth_token`]) this import
    /// wrote into the test HOME, when it authorised the run by one: the very
    /// value it registered for redaction, read once. A launch hands its deck
    /// this value rather than reading the host again, so a token file replaced
    /// after the import does not hand the deck a token the import did not register.
    pub(crate) token: Option<String>,
}

/// [`import_claude_credentials`], also returning the long-lived token it
/// seeded, if any.
pub(crate) fn import_claude_login(test_home: &Path) -> std::io::Result<ClaudeLogin> {
    // The ambient API key this import defers to is rendered through the
    // approval prompt's 20-character suffix, and the documents copied below are
    // registered at the point they are read. Installing here registers every
    // derivative before any agent authorised by that key can start.
    install_credential_redaction();
    let mut redactions = Vec::new();
    let src_root = host_home().join(".claude");
    let dst_root = test_home.join(".claude");
    std::fs::create_dir_all(&dst_root)?;

    // PRD #386: the SOURCE is not necessarily a file any more. Claude Code 2.x
    // on macOS keeps the credential set in the login Keychain and writes no
    // `~/.claude/.credentials.json` at all, so the read below is a hard
    // NotFound on a migrated host — which is what turned this import into a
    // launch-time panic the moment `check_claude_available` learned about the
    // Keychain. The DESTINATION still has to be a file: `security` resolves the
    // login keychain from `$HOME`, so a daemon-spawned `claude` running under
    // the relocated per-test HOME cannot reach the real user's keychain (it
    // answers "keychain not found", exit 44 — measured) and has nothing but
    // this imported file to authenticate from.
    //
    // PRD #386 review (Greptile P1): the source is chosen by USABILITY, not by
    // mere readability. `check_claude_available` accepts the host when EITHER
    // source is usable, so a stale/expired/malformed but perfectly readable
    // `~/.claude/.credentials.json` sitting beside a live Keychain item used to
    // pass preflight (on the Keychain) and then seed the test HOME from the
    // file — launching the isolated `claude` with credentials the gate had
    // already rejected, and failing the real-agent test deep in a PTY wait on a
    // host that is genuinely logged in. Same rule, same order, as the gate:
    // a usable file wins, else the Keychain, else copy what we have and let it
    // fail loudly rather than silently importing nothing.
    //
    // Issue #502/#785, and this half is NOT optional once `check_claude_available`
    // accepts an API key. This function runs inside `launch_with_fixture`, which
    // is `try_launch_with_fixture(…).unwrap_or_else(|e| panic!(…))`, so an
    // `Err` here is a PANIC rather than a skip. Widening the gate without
    // widening this converts 22 silent skips into 22 hard panics on any host
    // that has a key and no credential set — which since #502 is a developer
    // machine that has never run `claude login`, or whose credential set has
    // expired, and never a CI runner: no test credential is registered on this
    // repository and lane 2 runs in no CI job. The two changes are one change.
    //
    // So: when NEITHER store is usable but a key is present, the correct
    // credential set to seed is NO credential set. Claude Code then
    // authenticates from `ANTHROPIC_API_KEY` (which reaches it through the
    // deck's env — see `inherit_pass`), exactly as it does in a virgin HOME.
    // Writing a spent or malformed file beside an authorising key would only
    // make the agent's choice of credential ambiguous.
    let src_creds = src_root.join(".credentials.json");
    // PRD #2662: the long-lived token comes after both stores and before the
    // key, in the gate's order.
    let token = claude_oauth_token();
    let key_authorises = token.is_some() || anthropic_api_key().is_some();
    let creds_bytes = match read_credential_file_no_symlink(
        &src_creds,
        "Claude Code credentials not found at ~/.claude/.credentials.json \
         nor in the macOS login Keychain, no long-lived token in \
         CLAUDE_CODE_OAUTH_TOKEN or its file, and no usable ANTHROPIC_API_KEY — \
         log in with `claude login`",
        "~/.claude/.credentials.json",
    ) {
        Ok(bytes) if claude_credential_document_usable(&bytes) => Some(bytes),
        Ok(bytes) => match claude_keychain_credentials_export() {
            Some(keychain) => Some(keychain),
            None if key_authorises => None,
            // Issue #1731: this used to copy what we had and let it fail
            // loudly. An unusable document cannot be turned into an access-only
            // copy that lasts the run, so the import refuses with the reason —
            // which `check_claude_available` has already given as a skip on
            // every path that calls it first.
            None => {
                let reason = claude_credential_document_check(&bytes)
                    .err()
                    .unwrap_or_default();
                return Err(std::io::Error::other(reason));
            }
        },
        // A symlinked or unreadable source lands here too, and falls through to
        // the same alternatives the absent-file case does — the same posture the
        // Keychain fallback has always had: refuse to IMPORT it, then use
        // another source.
        Err(file_err) => match claude_keychain_credentials_export() {
            Some(keychain) => Some(keychain),
            None if key_authorises => None,
            None => return Err(file_err),
        },
    };
    // Recorded BEFORE the rest of the import, and returned below, so the
    // approval decision in `seed_claude_project_trust` is taken from what was
    // actually written rather than from a second read of the host — see
    // [`CLAUDE_OAUTH_SEEDED`].
    let token = token.filter(|_| creds_bytes.is_none());
    // The token is a subscription credential too, so a run on it counts as
    // OAuth-backed for the key's approval: an ambient key is recorded rejected.
    let seeded_oauth = creds_bytes.is_some() || token.is_some();
    let _ = CLAUDE_OAUTH_SEEDED.set(seeded_oauth);
    if let Some(token) = &token {
        // Registered before it is written, as the host documents are.
        register_diagnostic_redactions([token.clone()]);
        redactions.push(token.clone());
        let login = claude_token_login(token, std::time::SystemTime::now());
        let bytes = serde_json::to_vec_pretty(&login).map_err(std::io::Error::other)?;
        write_credential_file_atomic_0o600(&dst_root.join(".credentials.json"), &bytes)?;
    }
    if let Some(bytes) = creds_bytes {
        // Registered from the SOURCE document the copy is made from, not from a
        // second read of the host — the Keychain fallback and the API-key branch
        // mean that is not always the file this function started from — and
        // registered BEFORE anything is written: every value in it, the refresh
        // tokens and `mcpOAuth` the copy leaves out included (issue #1731).
        let host_values = claude_recording_redactions(
            &bytes,
            "~/.claude/.credentials.json",
            CredentialScope::AuthDocument,
        )?;
        register_diagnostic_redactions(host_values.clone());
        redactions.extend(host_values);
        // Issue #1731: the test HOME gets an access-only copy
        // ([`claude_scratch_login`]), never the host's refresh token. `bytes`
        // parsed above, so the parse here cannot fail.
        let document: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(std::io::Error::other)?;
        let scratch = claude_scratch_login(&document, std::time::SystemTime::now())
            .map_err(std::io::Error::other)?;
        let scratch_bytes = serde_json::to_vec_pretty(&scratch).map_err(std::io::Error::other)?;
        write_credential_file_atomic_0o600(&dst_root.join(".credentials.json"), &scratch_bytes)?;
    }

    // settings.json: copy if present, with `hooks` stripped. Claude's
    // settings.json is JSONC (line + block comments) — M3.1 auditor
    // S0 fix: strip comments before serde_json parse so the strip is
    // never a no-op on a real settings.json with `// foo` lines.
    // M4.6 P2: settings.json can carry the same tokens / sensitive
    // config that motivate the 0o600 mode on credentials.json, so
    // route it through the same atomic-0o600 helper rather than
    // inheriting umask via fs::write. `write_credential_file_atomic_0o600`
    // treats its input as opaque bytes — the JSONC body comes out
    // intact.
    let src_settings = src_root.join("settings.json");
    if src_settings.exists() {
        require_regular_file_no_symlink(&src_settings, "~/.claude/settings.json")?;
        let raw = std::fs::read_to_string(&src_settings)?;
        let dst_text = strip_hooks_from_claude_settings(&raw)?;
        // The sanitised text, not the host's JSONC: `strip_hooks_from_claude_settings`
        // has already parsed and re-serialised it, so this parse cannot fail and
        // the registered values are the ones the test HOME will hold.
        redactions.extend(claude_recording_redactions(
            dst_text.as_bytes(),
            "~/.claude/settings.json",
            CredentialScope::ConfigDocument,
        )?);
        write_credential_file_atomic_0o600(&dst_root.join("settings.json"), dst_text.as_bytes())?;
    }

    // plugins/ (and any other supporting dirs) — best-effort copy if
    // present. `copy_dir_recursively` was further tightened in M3
    // from M2.1 Nit 3's "silent skip" to a hard refuse on any
    // non-regular entry (symlinks/sockets/FIFOs), so this branch
    // already shares the credential-side stance on symlinks.
    // Issue #322: skipped by default. This is a recursive copy of the host's
    // entire plugin tree — 11 MB on this repo's dev machine, nearly all of it
    // the `marketplaces/` clone cache — paid once per seeded HOME. With dozens
    // of tests running concurrently it is a real share of the suite's PEAK temp
    // demand, and peak is what exhausts a RAM-backed `/tmp`. No test references
    // host plugin state; the agents are driven by directive prompts. Set
    // `DAD_E2E_IMPORT_CLAUDE_PLUGINS=1` to restore the copy when debugging a
    // case that turns out to depend on it.
    let src_plugins = src_root.join("plugins");
    if import_claude_plugins_enabled() && src_plugins.is_dir() {
        require_regular_dir_no_symlink(&src_plugins, "~/.claude/plugins")?;
        copy_dir_recursively(&src_plugins, &dst_root.join("plugins"))?;
    }
    normalise_redactions(&mut redactions);
    register_diagnostic_redactions(redactions.clone());
    // `seeded_oauth` is not returned any more — it never had a reader, because
    // both call sites always discarded it and `seed_claude_project_trust` takes
    // the answer from [`CLAUDE_OAUTH_SEEDED`], which is set above.
    Ok(ClaudeLogin { redactions, token })
}

/// The credential values inside a Claude Code document a recording must redact.
/// Same helper as [`codex_recording_redactions`] and
/// [`opencode_recording_redactions`], with `scope` deciding how wide the sweep
/// is — and the two documents this importer copies need different widths, which
/// is the whole reason [`CredentialScope`] exists:
///
///   * `~/.claude/.credentials.json` is an AUTH document, so it gets the same
///     treatment as codex's and OpenCode's: the OAuth `accessToken` /
///     `refreshToken` match on their key names, and the 16-byte floor sweeps up
///     anything token-shaped under a name this code does not know — which
///     matters here because the shape of that file is Claude Code's to change.
///   * `~/.claude/settings.json` is a CONFIGURATION document and gets the
///     sensitive-key-name rule with no floor. A real one carries dozens of long
///     strings that are not secrets, and registering them would cost a scan pass
///     per string over every artifact *and* redact `permissions.allow` rules and
///     model ids out of the grids a developer reads.
///
/// An unparsable document is a hard refusal rather than "no redactions", the
/// same stance the other two take: a credential file we cannot read is a
/// credential file we cannot redact, and that is precisely the sink. The one
/// branch that can reach it is the deliberate "copy what we have and let it fail
/// loudly rather than silently importing nothing" fallback, and a run that takes
/// that branch has no usable credential from any source — so it was going to
/// fail either way, and failing at the import names the cause instead of dying
/// in a PTY wait. An expired-but-well-formed document, which is what "unusable"
/// almost always means, parses fine and is registered. (The `settings.json` call
/// cannot reach the refusal at all: `strip_hooks_from_claude_settings` has
/// already parsed and re-serialised that text, and fails closed itself if the
/// host's file is malformed.)
pub(crate) fn claude_recording_redactions(
    bytes: &[u8],
    redacted_display: &str,
    scope: CredentialScope,
) -> std::io::Result<Vec<String>> {
    let document: serde_json::Value = serde_json::from_slice(bytes).map_err(|error| {
        std::io::Error::other(format!(
            "refusing to import {redacted_display}: not valid JSON, so its \
             credential values cannot be registered for redaction: {error}"
        ))
    })?;
    let mut values = Vec::new();
    collect_credential_values(&document, None, scope, false, &mut values);
    normalise_redactions(&mut values);
    Ok(values)
}

/// Whether to copy the host's `~/.claude/plugins` into each seeded HOME.
/// Off by default — see the note in [`import_claude_credentials`].
pub(crate) fn import_claude_plugins_enabled() -> bool {
    matches!(
        std::env::var("DAD_E2E_IMPORT_CLAUDE_PLUGINS").as_deref(),
        Ok("1" | "true" | "yes")
    )
}

/// Seed the per-test HOME's `~/.claude.json` so a daemon-spawned interactive
/// `claude` clears BOTH first-run gates without a human keystroke: the global
/// onboarding gate (`hasCompletedOnboarding`) and the per-folder trust gate
/// (`projects.<cwd>.hasTrustDialogAccepted`). Ported from
/// `e2e_delegate_work_done_chain.rs::prepare_claude_home`: start from the host's
/// `~/.claude.json` (preserving `oauthAccount` + `hasCompletedOnboarding` so the
/// global onboarding flow is skipped), then mark each `trust_paths` entry as a
/// trusted project.
///
/// **Calling this repeatedly against one HOME ADDS trust rather than replacing
/// it** (PRD #220). The host re-base happens only when the test HOME has no
/// `~/.claude.json` yet; once one is there it is the base, so every path an
/// earlier call trusted survives a later one. Two calls against a single HOME
/// is the ordinary shape, not an edge case — [`TuiDeckBuilder::with_claude_trust_workdir`]
/// seeds the fixture work dir during `launch` and a test then seeds a directory
/// that only came into existence afterwards — and before the merge the second
/// call re-based from a host config holding no entry for either tempdir and
/// quietly un-trusted the first. See the comment on the base selection below
/// for what that cost.
///
/// `trust_paths` are the EXACT cwd strings the spawned agent will run in. The
/// destination is written atomically with mode 0o600 — `.claude.json` carries
/// the host `oauthAccount` (M3.1 auditor S2, same stance as the other imported
/// credential files).
///
/// Issue #502/#785 adds a THIRD gate to clear, and it only exists once
/// `ANTHROPIC_API_KEY` reaches the agent (which it now always does — see
/// `inherit_pass`). With a key in its environment, an interactive Claude Code
/// stops on:
///
/// ```text
/// Detected a custom API key in your environment
/// ANTHROPIC_API_KEY: sk-ant-...<last 20 chars>
/// Do you want to use this API key?
///    Yes
///  > No (recommended)
/// ```
///
/// It DEFAULTS TO "No", so an unattended agent stalls there forever instead of
/// failing fast, and every claude-gated test dies at a PTY wait with a
/// confusing timeout. [`claude_api_key_response_id`] is what the answer is
/// recorded under, so the answer can be pre-seeded without a round trip.
///
/// WHICH answer is seeded is decided by [`host_claude_oauth_usable`], and one
/// rule governs both branches: **the harness never silently moves a run onto
/// metered API billing.** It may move a run OFF it, and it may move a run onto
/// it when something explicit authorises that. It may not do so on its own.
///
///   * **OAuth usable** (a developer's machine): record the key as REJECTED, so
///     the prompt is silent and the agent authenticates from the imported
///     credential set. This now overrides an inherited `approved` entry as
///     well, which the first version of this code deliberately preserved as
///     "the developer's own answer". MEASURED on claude 2.1.252, and the
///     measurement is why it changed: with a usable `~/.claude/.credentials.json`
///     present, the ambient key exported, and that key listed under `approved`,
///     the interactive header reads `Haiku 4.5 · API Usage Billing` and Claude
///     Code additionally warns "Both claude.ai and ANTHROPIC_API_KEY set · auth
///     may not work as expected". With the key `rejected` instead — everything
///     else identical — it reads `Haiku 4.5 · Claude Team`. So an approved key
///     WINS over a usable OAuth file, and that host approval was recorded for
///     the developer's own interactive sessions at a time when `inherit_pass`
///     was PATH-only and the key never reached a test agent at all. Honouring
///     it here would newly bill a developer for a test run they did not ask to
///     pay for; overriding it costs them nothing, since the OAuth set the
///     harness just imported is what runs instead.
///   * **OAuth unusable** (a key-only developer host — since #502 the only
///     shape that reaches this, because lane 2 runs on no runner): record it
///     as APPROVED — the key is the only way in — UNLESS the host config
///     already records a REJECTION for this exact key and nothing authorises
///     overriding it. That carve-out replaced an unconditional
///     approve-and-drop-the-refusal, whose stated justification (a runner would
///     otherwise inherit a developer's refusal) does not survive checking:
///     `ubuntu-latest` starts with a FRESH HOME and nothing copies a developer's
///     `~/.claude.json` onto it, so the removal was a no-op in CI and took
///     effect only on a local key-only host — the one place the stored "No" is a
///     real, deliberate human decision. Ambient key presence is not consent
///     either; this repository's dev environment loads API keys automatically.
///     [`REQUIRE_REAL_E2E_ENV`] is the authorisation, and it is exactly the
///     right one: setting it IS a statement that this run must reach a real
///     agent, so a caller who wants the override asks for it, while a developer
///     who answered "No" gets a clean preflight skip from
///     [`check_claude_available`] naming the reason instead of a silent bill.
///
/// A response the host already recorded for a key that is not the ambient one
/// is left untouched in every branch.
pub fn seed_claude_project_trust(
    test_home: &Path,
    trust_paths: &[String],
) -> std::io::Result<Vec<String>> {
    install_credential_redaction();
    let test_cfg_path = test_home.join(".claude.json");
    // MERGE into the test HOME's own document when one is already there, and
    // re-base from the host only when it is not. The host re-base is what
    // carries `oauthAccount`, `hasCompletedOnboarding` and the operator's MCP
    // configuration into a FRESH test HOME, so it stays — but it is only ever
    // the base for the FIRST call against a given HOME.
    //
    // PRD #220: it used to be the base for every call, and the second call then
    // dropped what the first wrote. `with_claude_trust_workdir` seeds the
    // fixture work dir during `launch`; a test that afterwards calls
    // [`seed_claude_trust_in_home`] for a sibling directory that did not exist
    // at launch time re-based from the host, wrote a `projects` map holding only
    // the sibling, and silently un-trusted the work dir. The host config holds
    // no entry for a tempdir created seconds ago, so nothing restored it.
    // Measured on `dispatch/return/006`: the dispatcher agent sat at claude's
    // "Is this a project you created or one you trust?" prompt — which defaults
    // to "No", so it never times out on its own — for the full 120s, and the
    // cast reads as a product failure rather than a harness one.
    //
    // The host's document is re-based without what the deck's input-box check
    // holds on ([`without_claude_check_holds`]); a test's own is left as the
    // test wrote it.
    let mut cfg: serde_json::Value = read_claude_json_object(&test_cfg_path)
        .or_else(|| {
            let mut host = read_claude_json_object(&host_home().join(".claude.json"))?;
            without_claude_check_holds(&mut host);
            without_host_launch_state(&mut host);
            Some(host)
        })
        .unwrap_or_else(|| serde_json::json!({ "hasCompletedOnboarding": true }));
    if !cfg["projects"].is_object() {
        cfg["projects"] = serde_json::json!({});
    }
    for path in trust_paths {
        cfg["projects"][path] = serde_json::json!({
            "hasTrustDialogAccepted": true,
            "hasCompletedProjectOnboarding": true,
            "projectOnboardingSeenCount": 1,
        });
    }
    if let Some(key) = anthropic_api_key() {
        // Re-deciding this against the MERGED base rather than against the host
        // reaches the same answer, which is why the merge does not move the
        // billing policy the doc block above sets out. The `oauth_usable` branch
        // is unconditional, so it is idempotent by construction; the key-only
        // branch reads back the response the FIRST call wrote, and that call
        // derived it from the host under the same two policy inputs. A host
        // rejection this run is not authorised to override therefore survives
        // every later call, because the first call left it in place and the
        // merged base carries it forward.
        seed_claude_api_key_response(
            &mut cfg,
            &key,
            claude_run_is_oauth_backed(),
            require_real_e2e(),
        );
    }
    let bytes = serde_json::to_vec(&cfg)
        .map_err(|e| std::io::Error::other(format!("serialize .claude.json: {e}")))?;
    write_credential_file_atomic_0o600(&test_cfg_path, &bytes)?;
    // Registered from `cfg` — the document actually written — rather than from a
    // second read of the host, the same rule the credential importers follow.
    let identity = claude_identity_redactions(&cfg);
    register_diagnostic_redactions(identity.clone());
    Ok(identity)
}

/// Read a `~/.claude.json` and hand it back only if it parsed as a JSON
/// OBJECT — the shape [`seed_claude_project_trust`] can merge into.
///
/// The object check is not cosmetic. A file that is valid JSON but not an
/// object — `[]`, `"x"`, `null` — parses fine and then PANICS on the
/// `cfg["projects"] = …` assignment, because indexing a non-object `Value` with
/// a string key panics on assignment. Anything that fails either half is
/// treated exactly like an unreadable file, which is the same amount of state
/// it carries: none this code can use. Applied to BOTH candidate bases, so a
/// test HOME whose `~/.claude.json` a wedged agent left as a fragment falls
/// through to the host re-base rather than taking the harness down with it.
fn read_claude_json_object(path: &Path) -> Option<serde_json::Value> {
    let cfg: serde_json::Value = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())?;
    cfg.is_object().then_some(cfg)
}

/// Field names inside `oauthAccount` whose values IDENTIFY the developer rather
/// than authenticate them. Matched case-insensitively as substrings of the key,
/// which on a real `~/.claude.json` selects `accountUuid`, `organizationUuid`,
/// `emailAddress`, `displayName`, `fullName` and `organizationName`, and leaves
/// the descriptive neighbours alone (`billingType`, `seatTier`,
/// `organizationRole`, `organizationRateLimitTier`, the trial flags and the
/// timestamps) — those are not identity and registering a value like `admin` or
/// `max` would replace those bytes wherever they occurred in an artifact.
const CLAUDE_IDENTITY_KEY_FRAGMENTS: [&str; 3] = ["uuid", "email", "name"];

/// The IDENTITY values inside the `~/.claude.json` this harness writes, for
/// redaction out of the artifacts (PR #805 audit P2).
///
/// The classification is unchanged and the audit agreed with it: an account
/// uuid, an email address and an organisation name are identity, not
/// authentication material — nothing in that file authorises an API call, and
/// the one credential DERIVATIVE it carries (the key's 20-character approval
/// suffix) is registered by [`api_key_recording_redactions`] instead. What
/// changed is the consequence. This document is copied into every isolated HOME
/// of every real-agent test, an interactive `claude` renders the account line
/// into the pane, and that pane is what `full-stream.cast` captures. A
/// developer's email does not belong in an artifact that gets shared when the
/// alternative is a handful of field names.
///
/// Deliberately NOT the [`CredentialScope::AuthDocument`] treatment. That would
/// register every string of 16 bytes or more in the file — which here is mostly
/// timestamps, tiers, trial flags and, at the top level, the whole `projects` map
/// of paths this run just trusted — and would cost the readability of every grid
/// a developer reads, which is the trade the original decision correctly refused.
/// This is the targeted third option: the identity fields by name, at the top
/// level of `oauthAccount` only.
///
/// The [`MIN_WRAP_FRAGMENT`] floor is the one guard: a value shorter than eight
/// bytes cannot be told apart from ordinary rendered text — that is exactly what
/// the floor means everywhere else in this seam — so registering a three-letter
/// display name would gouge those letters out of every artifact that happens to
/// contain them. No account uuid or email is that short; a display name can be,
/// and is then left alone rather than allowed to wreck the artifacts, with the
/// uuid and email still covering the account.
///
/// **Two gaps, both accepted rather than unnoticed.** The floor above leaves a
/// short display, full or organisation name visible. And the rule is keyed to
/// the schema as MEASURED: a future identity field named `handle`, `login`,
/// `subject` or `userId` contains none of the three fragments and would be
/// registered by nothing, silently, with no test failing — the substrings are a
/// snapshot of one vendor's JSON, not a definition of identity. Both are PII
/// exposure rather than credential exposure, which is why they are recorded
/// here instead of blocking; reassess them against the schema rather than
/// against the matcher, because `oauthAccount` is a trusted location that
/// supplies far stronger identity context than an arbitrary rendered string
/// does.
fn claude_identity_redactions(cfg: &serde_json::Value) -> Vec<String> {
    let Some(account) = cfg.get("oauthAccount").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut values: Vec<String> = Vec::new();
    for (key, value) in account {
        let Some(text) = value.as_str() else { continue };
        let lowered = key.to_ascii_lowercase();
        let identifying = CLAUDE_IDENTITY_KEY_FRAGMENTS
            .iter()
            .any(|fragment| lowered.contains(fragment));
        if identifying && text.len() >= MIN_WRAP_FRAGMENT {
            values.push(text.to_string());
        }
    }
    normalise_redactions(&mut values);
    values
}

/// Pre-answer Claude Code's "Detected a custom API key in your environment"
/// prompt inside a `~/.claude.json` document. Split out as a pure mutation of
/// the parsed config so the branch table above is covered by unit tests instead
/// of by argument, and so both policy inputs are explicit rather than ambient
/// reads: `oauth_usable` from [`host_claude_oauth_usable`] and
/// `may_override_rejection` from [`require_real_e2e`].
///
/// Only ever handles [`claude_api_key_response_id`] — the key's last 20
/// characters — and only when that derivative is STRICTLY SHORTER than the key,
/// which is what makes "the key itself does not appear in this file" true
/// rather than nearly true. For an input of 20 characters or fewer the id IS
/// the whole value, so seeding it would write the credential into
/// `~/.claude.json` verbatim; that input is refused here instead. No real
/// Anthropic key is anywhere near that short (this repository's is 108
/// characters), so the refusal costs nothing on a real credential and removes
/// a false claim on a fabricated one — which is the defect class this branch
/// exists to close.
pub(crate) fn seed_claude_api_key_response(
    cfg: &mut serde_json::Value,
    key: &str,
    oauth_usable: bool,
    may_override_rejection: bool,
) {
    let id = claude_api_key_response_id(key);
    if id.chars().count() >= key.chars().count() {
        return;
    }
    if !cfg["customApiKeyResponses"].is_object() {
        cfg["customApiKeyResponses"] = serde_json::json!({});
    }
    if oauth_usable {
        // The imported credential set is authoritative, and an approved key
        // beats it (measured — see the doc block above), so the approval has to
        // go rather than merely not be added.
        set_response_membership(cfg, "approved", &id, false);
        set_response_membership(cfg, "rejected", &id, true);
    } else if response_list_contains(cfg, "rejected", &id) && !may_override_rejection {
        // A deliberate local "No" with nothing authorising an override. Left
        // exactly as the host recorded it; `check_claude_available` refuses the
        // run for the same reason, so this is the honest state of the file
        // rather than a config the agent will then stall on.
    } else {
        set_response_membership(cfg, "approved", &id, true);
        set_response_membership(cfg, "rejected", &id, false);
    }
}

/// Whether `customApiKeyResponses.<field>` already lists `id`.
pub(crate) fn response_list_contains(cfg: &serde_json::Value, field: &str, id: &str) -> bool {
    cfg["customApiKeyResponses"][field]
        .as_array()
        .is_some_and(|list| list.iter().any(|v| v.as_str() == Some(id)))
}

/// Add or remove `id` from `customApiKeyResponses.<field>`, creating the list
/// when a host config carries none (or carries a non-array there).
fn set_response_membership(cfg: &mut serde_json::Value, field: &str, id: &str, want: bool) {
    let responses = &mut cfg["customApiKeyResponses"];
    if !responses[field].is_array() {
        responses[field] = serde_json::json!([]);
    }
    let list = responses[field].as_array_mut().expect("array just ensured");
    let present = list.iter().any(|v| v.as_str() == Some(id));
    match (want, present) {
        (true, false) => list.push(serde_json::Value::String(id.to_string())),
        (false, true) => list.retain(|v| v.as_str() != Some(id)),
        _ => {}
    }
}

/// Public wrapper over [`seed_claude_project_trust`] for tests whose trusted
/// directory is only known AFTER the deck launched — the per-test tempdir
/// fixture root, which [`TuiDeckBuilder::with_claude_project_trust`] (a
/// pre-launch builder step) cannot name in advance. Call it with
/// [`TuiDeck::home_dir`] BEFORE the pane that runs `claude` in `trust_paths` is
/// spawned; claude reads `~/.claude.json` at agent start, so the seeding only
/// has to beat the spawn, not the launch.
///
/// Safe to combine with [`TuiDeckBuilder::with_claude_trust_workdir`] and safe
/// to call more than once: since PRD #220 the callee merges into whatever the
/// HOME already holds rather than re-basing from the host, so this ADDS
/// `trust_paths` instead of replacing the trusted set.
#[allow(dead_code)]
pub fn seed_claude_trust_in_home(home: &Path, trust_paths: &[String]) -> std::io::Result<()> {
    // The identity values are registered process-globally by the callee, and
    // `TuiDeck::dump_recordings` reads that store too (see
    // [`TuiDeck::artifact_redactions`]), so a post-launch caller's recordings are
    // covered without threading a value back through nine call sites.
    seed_claude_project_trust(home, trust_paths).map(|_| ())
}

/// Seed a HOME for a Claude Code worker the test spawns ITSELF, outside the
/// `TuiDeck` builder — an in-process-daemon `spawn_agent` whose `env` pins
/// `HOME` to a tempdir. Does exactly what the builder's
/// `with_imported_claude_credentials` + `with_claude_project_trust` pair does
/// for a deck-spawned agent, so the two routes cannot drift.
///
/// Issue #502/#785: it exists because they HAD drifted.
/// `e2e_pi_orchestrator.rs` and `e2e_delegate_work_done_chain.rs` each carried a
/// hand-rolled `prepare_claude_home` that opened with
/// `fs::copy(host ~/.claude/.credentials.json, …).expect("copy claude
/// credentials")`. That is an unconditional panic on any host authorised by an
/// API key — the third panic site of the same shape as the two inside
/// `launch_with_fixture`, and the one a grep for `import_claude_credentials`
/// does not find. Neither copy seeded the API-key approval either, so both
/// would have stalled on the prompt even if the copy had been made optional.
#[allow(dead_code)]
pub fn seed_claude_worker_home(home: &Path, trust_paths: &[String]) -> std::io::Result<()> {
    // Issue #502/#785 audit S1: these callers have no `TuiDeck`, so they have no
    // `recording_redactions` object and never will. They read pane bytes off
    // `daemon.registry.snapshot()` and interpolate them into `assert!`
    // messages, which is the same sink a deck-launched test reaches through a
    // harness timeout. The process-global store is what covers both.
    install_credential_redaction();
    // The returned values are discarded rather than ignored: this route has no
    // `TuiDeck` and so no recording to redact, and the importer registers what
    // it copied for DIAGNOSTIC redaction itself (PR #805 audit blocker 2), which
    // is the only redaction these callers get.
    import_claude_credentials(home)?;
    // Same order as the builder's, so both routes record and then read one
    // decision rather than two (see [`CLAUDE_OAUTH_SEEDED`]). The identity
    // values it returns are discarded for the same reason the importer's are:
    // this route has no `TuiDeck` and no recording, and the callee registered
    // them for the diagnostic sink itself.
    seed_claude_project_trust(home, trust_paths).map(|_| ())
}

/// Strip the top-level `hooks` key from a Claude Code settings.json.
/// settings.json is JSONC: line (`// foo`) and block (`/* foo */`)
/// comments are tolerated by Claude's own loader. M3.1 auditor S0
/// fixes the fail-open path: comments are stripped before parsing so
/// real-world settings.json files (which carry `//` comments) are
/// rewritten with their hook block removed rather than passed
/// through unchanged. A truly-malformed settings.json (still invalid
/// after comment stripping) is now fail-CLOSED — we refuse to
/// continue rather than risk shipping the host's hook commands into
/// the test. It also drops what the deck's input-box check holds on
/// ([`without_claude_check_holds`]).
pub(crate) fn strip_hooks_from_claude_settings(raw: &str) -> std::io::Result<String> {
    let cleaned = strip_jsonc_comments(raw);
    let mut v: serde_json::Value = serde_json::from_str(&cleaned).map_err(|e| {
        std::io::Error::other(format!(
            "refusing to import host settings.json: not valid JSON(C) after \
             comment-stripping ({e}). Leaving the host's hook entries in place \
             would let them fire inside the test."
        ))
    })?;
    if let Some(obj) = v.as_object_mut() {
        obj.remove("hooks");
    }
    without_claude_check_holds(&mut v);
    serde_json::to_string_pretty(&v)
        .map_err(|e| std::io::Error::other(format!("serialize sanitized settings.json: {e}")))
}

/// Removes from the host `~/.claude.json` a test HOME is re-based from what
/// Claude Code records about the host's own launches: `fullscreenBootPending`,
/// the full-screen starts it has not seen finish. A host entry left by a
/// launch that was killed while it started (Claude Code 2.1.353 records one
/// per start, keyed by pid) makes every test's Claude Code take its classic
/// renderer, with a "fullscreen renderer didn't finish starting last time on
/// this machine" notice drawn above its start-up header. The deck reads no
/// release under that notice, so the run is not the one the test meant:
/// typed delivery is off for it, and a typed press goes through the inbox
/// instead. The entry describes the host's processes, not the test's, so a
/// test HOME has no use for it.
pub(crate) fn without_host_launch_state(v: &mut serde_json::Value) {
    if let Some(members) = v.as_object_mut() {
        members.remove("fullscreenBootPending");
    }
}

/// Removes from a host Claude Code document (its `settings.json`, or the
/// `~/.claude.json` a test HOME is re-based from) what the deck's input-box
/// check holds a Claude Code on (`keymap::claude_env_member` and
/// `claude_env_guard`, the revcxfix2 review's LOW-4): every member named
/// `__proto__`, or `VISUAL` or `EDITOR` in any case, at any depth, and
/// `HOME`, `CLAUDE_CONFIG_DIR` and every name starting with the deck's own
/// `DOT_AGENT_DECK_` (the revcxfix3 review's NEW-1), in any case, from the
/// top-level `env`.
/// Left in, a developer whose own settings set an editor there would see
/// every lane-2 Claude probe test held and timed out, which reads like a
/// product regression; their own panes are held the same way, by design.
pub(crate) fn without_claude_check_holds(v: &mut serde_json::Value) {
    fn deep(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(members) => {
                members.retain(|name, _| {
                    name != "__proto__"
                        && !["VISUAL", "EDITOR"]
                            .iter()
                            .any(|editor| name.eq_ignore_ascii_case(editor))
                });
                members.values_mut().for_each(deep);
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(deep),
            _ => {}
        }
    }
    deep(v);
    if let Some(env) = v.get_mut("env").and_then(|env| env.as_object_mut()) {
        let deck = dot_agent_deck::composer_probe::keymap::DECK_ENV_PREFIX;
        env.retain(|name, _| {
            !["HOME", "CLAUDE_CONFIG_DIR"]
                .iter()
                .any(|moved| name.eq_ignore_ascii_case(moved))
                && !name
                    .get(..deck.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(deck))
        });
    }
}

/// Strip `//` line comments and `/* … */` block comments from a
/// JSONC string. Preserves string literals (so `"//"` and `"/*"`
/// inside a quoted value are left alone) and keeps newlines so any
/// downstream parse-error line numbers still align.
pub(crate) fn strip_jsonc_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    let mut in_string = false;
    let mut block_depth: usize = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        let next = bytes.get(i + 1).map(|b| *b as char);

        if block_depth > 0 {
            if c == '*' && next == Some('/') {
                block_depth -= 1;
                out.push(' ');
                out.push(' ');
                i += 2;
                continue;
            }
            if c == '\n' {
                out.push('\n');
            } else {
                out.push(' ');
            }
            i += 1;
            continue;
        }

        if in_string {
            out.push(c);
            if c == '\\' && i + 1 < bytes.len() {
                out.push(bytes[i + 1] as char);
                i += 2;
                continue;
            }
            if c == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }

        if c == '/' && next == Some('/') {
            // Line comment: eat until newline.
            while i < bytes.len() && bytes[i] as char != '\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        if c == '/' && next == Some('*') {
            block_depth = 1;
            out.push(' ');
            out.push(' ');
            i += 2;
            continue;
        }
        if c == '"' {
            in_string = true;
            out.push(c);
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Read a credential file, refusing symlinks at the source path
/// (M3.1 auditor S3). Returns the file bytes on success, or a
/// redacted `io::Error` on failure with the abstract `~/` path so
/// the stderr output doesn't leak the host's real $HOME.
fn read_credential_file_no_symlink(
    real_path: &Path,
    not_found_message: &str,
    redacted_display: &str,
) -> std::io::Result<Vec<u8>> {
    let meta = match std::fs::symlink_metadata(real_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(std::io::Error::other(not_found_message.to_string()));
        }
        Err(e) => {
            return Err(std::io::Error::other(format!(
                "failed to stat {redacted_display}: {e}"
            )));
        }
    };
    let file_type = meta.file_type();
    if file_type.is_symlink() {
        return Err(std::io::Error::other(format!(
            "refusing to import {redacted_display}: expected a regular file, found a symlink"
        )));
    }
    if !file_type.is_file() {
        return Err(std::io::Error::other(format!(
            "refusing to import {redacted_display}: expected a regular file, found {:?}",
            file_type
        )));
    }
    std::fs::read(real_path)
        .map_err(|e| std::io::Error::other(format!("read {redacted_display}: {e}")))
}

/// Validate that a source path is a regular file (not a symlink) without
/// reading it. Claude settings use this before their JSONC sanitization pass.
fn require_regular_file_no_symlink(
    real_path: &Path,
    redacted_display: &str,
) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(real_path)?;
    if meta.file_type().is_symlink() {
        return Err(std::io::Error::other(format!(
            "refusing to import {redacted_display}: expected a regular file, found a symlink"
        )));
    }
    if !meta.file_type().is_file() {
        return Err(std::io::Error::other(format!(
            "refusing to import {redacted_display}: expected a regular file"
        )));
    }
    Ok(())
}

/// Validate that a source path is a regular directory (not a
/// symlink). Mirrors [`require_regular_file_no_symlink`] for the
/// `~/.claude/plugins` directory copy.
fn require_regular_dir_no_symlink(real_path: &Path, redacted_display: &str) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(real_path)?;
    if meta.file_type().is_symlink() {
        return Err(std::io::Error::other(format!(
            "refusing to import {redacted_display}: expected a regular directory, found a symlink"
        )));
    }
    if !meta.file_type().is_dir() {
        return Err(std::io::Error::other(format!(
            "refusing to import {redacted_display}: expected a regular directory"
        )));
    }
    Ok(())
}

/// Validate every directory between `source_home` and a credential leaf with
/// `symlink_metadata`, in order, before opening the leaf. Checking only
/// `auth.json` is insufficient: `~/.local/share/opencode` itself may be a
/// symlink, in which case leaf metadata has already followed the source root.
fn require_nonsymlink_credential_ancestors(
    source_home: &Path,
    credential_path: &Path,
    redacted_display: &str,
) -> std::io::Result<()> {
    let relative = credential_path.strip_prefix(source_home).map_err(|_| {
        std::io::Error::other(format!(
            "refusing to import {redacted_display}: path is outside the source HOME"
        ))
    })?;
    let Some(parent) = relative.parent() else {
        return Ok(());
    };
    let mut current = source_home.to_path_buf();
    for component in parent.components() {
        current.push(component.as_os_str());
        let metadata = std::fs::symlink_metadata(&current)?;
        if metadata.file_type().is_symlink() {
            return Err(std::io::Error::other(format!(
                "refusing to import {redacted_display}: a source directory ancestor is a symlink"
            )));
        }
        if !metadata.file_type().is_dir() {
            return Err(std::io::Error::other(format!(
                "refusing to import {redacted_display}: a source ancestor is not a directory"
            )));
        }
    }
    Ok(())
}

/// Write `bytes` to `dst` atomically with mode 0o600 — the
/// destination is `open`ed with `O_CREAT | O_WRONLY | O_TRUNC` AND
/// the mode flag set to 0o600 in the same syscall (M3.1 auditor S2),
/// so there is no umask-derived 0o666 window between create and
/// chmod. Refuses to follow if `dst` already exists as a symlink.
fn write_credential_file_atomic_0o600(dst: &Path, bytes: &[u8]) -> std::io::Result<()> {
    // Pre-remove any existing entry — `OpenOptions::create + mode` on
    // an existing file does not re-stamp the mode, and we want a
    // freshly-zeroed credential file with the strict mode regardless
    // of what was there before.
    match std::fs::symlink_metadata(dst) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(std::io::Error::other(format!(
                "refusing to write credential into existing symlink at {}",
                dst.display()
            )));
        }
        Ok(_) => {
            std::fs::remove_file(dst).ok();
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dst)?;
        f.write_all(bytes)?;
        f.sync_all().ok();
    }
    #[cfg(not(unix))]
    {
        std::fs::write(dst, bytes)?;
    }
    Ok(())
}

/// How widely [`collect_credential_values`] sweeps a document.
///
/// The distinction exists because the four importers do not all copy the same
/// KIND of file (issue #502/#785, PR #805 audit blocker 2). An auth document is
/// credential material end to end; a configuration document is mostly not.
#[derive(Clone, Copy)]
pub(crate) enum CredentialScope {
    /// Every string of 16 bytes or more, sensitive key name or not. Right for an
    /// AUTH document — `~/.codex/auth.json`, OpenCode's `auth.json`, Devin's,
    /// `~/.claude/.credentials.json` — where the floor is what sweeps up
    /// whatever token-shaped field a future release adds under a name this code
    /// does not know. It over-redacts on purpose; the reasoning is in the
    /// `MIN_WRAP_FRAGMENT` note above.
    AuthDocument,
    /// Strings under a sensitive KEY NAME with no length floor at all, PLUS
    /// every string of 16 bytes or more anywhere below an `env` object.
    /// Right for a CONFIGURATION document — `~/.claude/settings.json` — where a
    /// document-wide floor would be actively harmful: a real one carries dozens
    /// of long strings that are not secrets (`permissions.allow` rules, a model
    /// id, a `statusLine` command), and registering those costs a full scan pass
    /// over every artifact for each one AND redacts them out of the grids a
    /// developer reads.
    ///
    /// **The `env` map is the exception, and PR #805's second audit was right to
    /// call the key-name rule alone a leak there.** Claude Code copies
    /// `settings.json` into the isolated HOME and exports everything under `env`
    /// into the agent's environment, and the names in that map are ARBITRARY —
    /// the recursion keeps only the innermost key, so a variable is judged purely
    /// on what the developer happened to call it. `ANTHROPIC_AUTH_TOKEN` matches
    /// the sensitive-name list; `DATABASE_URL`, `HTTP_PROXY`, `NPM_CONFIG__AUTH`,
    /// `COOKIE`, `CREDENTIAL` and `PAT` do not, and a database or proxy URL
    /// carrying user-info is a complete password-bearing credential rather than
    /// hypothetical configuration syntax. So inside `env` the policy flips to the
    /// auth-document one: the variable's NAME stops being evidence and the value
    /// gets the same 16-byte floor, because an `env` entry is exactly the shape
    /// of thing that holds a credential under a name this code cannot predict.
    ///
    /// The floor is what keeps that from being a disaster: `NO_COLOR=1`,
    /// `RUST_LOG=debug` and `TERM=xterm` would otherwise be registered, and
    /// registering a two-byte value replaces those bytes wherever they occur in
    /// every artifact. Sixteen is the same bound the auth documents use.
    ///
    /// **It is a trade, not a completeness boundary, and this comment used to
    /// deny the residual by claiming no credential worth protecting is shorter
    /// than sixteen bytes.** A short password under an ordinary provider
    /// variable — the audit's counterexample is `REDISCLI_AUTH` — matches no
    /// sensitive-name rule, and a value below sixteen bytes then falls under
    /// the floor too, so it is registered by nothing and redacted from nothing.
    /// The floor stays anyway, because removing it gouges `NO_COLOR`-sized
    /// values out of every artifact a developer reads, which is a certain harm
    /// against a narrow one; the residual is real and is covered by the
    /// blocklist framing in
    /// `docs/develop/e2e-credentials.md` rather than argued away. The way out, if it
    /// is ever worth taking, is to widen the high-confidence name fragments or
    /// to treat short values exact-only when the surrounding context is strong
    /// — not to drop the floor globally.
    ///
    /// Not depth-anchored to the top-level `env` on purpose — a nested `env`
    /// map is env material too, and being wrong in the over-registering
    /// direction is the safe one here.
    ConfigDocument,
}

/// The length at which a string is treated as credential-shaped on its own, with
/// no sensitive name to vouch for it: [`CredentialScope::AuthDocument`]
/// everywhere, and [`CredentialScope::ConfigDocument`] inside an `env` map.
/// See the `MIN_WRAP_FRAGMENT` note for why over-registering is the safe
/// direction and the floor is what bounds the cost of it.
const MIN_UNNAMED_CREDENTIAL: usize = 16;

/// `in_env` says whether this value sits anywhere below a key named `env`. It is
/// the ancestry the plain `key` parameter throws away: the recursion replaces the
/// parent context with each child key, so by the time an `env` entry's string is
/// examined, "it was under `env`" is not recoverable from `key` alone — and for a
/// map of arbitrarily-named environment variables that is the only thing that
/// distinguishes a credential from a setting. Set once on the way down and never
/// cleared, so it survives arrays and nested objects.
pub(crate) fn collect_credential_values(
    value: &serde_json::Value,
    key: Option<&str>,
    scope: CredentialScope,
    in_env: bool,
    out: &mut Vec<String>,
) {
    match value {
        serde_json::Value::Object(map) => {
            for (child_key, child) in map {
                let child_in_env = in_env || child_key.eq_ignore_ascii_case("env");
                collect_credential_values(child, Some(child_key), scope, child_in_env, out);
            }
        }
        serde_json::Value::Array(values) => {
            for child in values {
                collect_credential_values(child, key, scope, in_env, out);
            }
        }
        serde_json::Value::String(value) => {
            let key = key.unwrap_or_default().to_ascii_lowercase();
            let sensitive_key = key == "key"
                || key == "access"
                || key == "refresh"
                || key.contains("token")
                || key.contains("secret")
                || key.contains("password")
                || key.contains("authorization")
                || key.contains("api_key")
                || key.contains("apikey");
            let long_enough = match scope {
                CredentialScope::AuthDocument => value.len() >= MIN_UNNAMED_CREDENTIAL,
                // Not "no floor anywhere" any more: inside `env` the variable
                // name is not evidence of anything, so the value is judged the
                // way an auth document's is. See [`CredentialScope`].
                CredentialScope::ConfigDocument => in_env && value.len() >= MIN_UNNAMED_CREDENTIAL,
            };
            if !value.is_empty() && (sensitive_key || long_enough) {
                out.push(value.clone());
            }
        }
        _ => {}
    }
}

fn opencode_recording_redactions(
    bytes: &[u8],
    redacted_display: &str,
) -> std::io::Result<Vec<String>> {
    let auth: serde_json::Value = serde_json::from_slice(bytes).map_err(|error| {
        std::io::Error::other(format!(
            "refusing to import {redacted_display}: auth file is not valid JSON: {error}"
        ))
    })?;
    let mut values = Vec::new();
    collect_credential_values(
        &auth,
        None,
        CredentialScope::AuthDocument,
        false,
        &mut values,
    );
    normalise_redactions(&mut values);
    Ok(values)
}

/// The isolated `opencode.json` every seeded HOME gets: only the `model` key,
/// set to [`opencode_test_model`], and nothing from the host. OpenCode 2.x
/// takes an interactive session's model from it, because its top-level
/// `opencode` has no `--model` (PRD #2050, [`opencode_interactive_command`]);
/// 1.x reads the same key, and its tests still pass `--model`, which wins.
pub(crate) fn minimal_opencode_config() -> String {
    format!(
        "{}\n",
        serde_json::json!({ "model": opencode_test_model() })
    )
}

/// Copy only the host user's OpenCode `auth.json` credentials into the per-test
/// HOME and synthesize a minimal config. Host `opencode.json(c)`, plugins, MCP
/// commands and provider configuration are deliberately never imported: `--auto`
/// may execute them, and the PTY stream is persisted as a recording artifact.
/// Every source ancestor plus the auth leaf is checked without following
/// symlinks; destination credentials are atomically created with mode 0o600.
///
/// The `auth.json` written carries no refresh token (issue #1731,
/// [`opencode_scratch_auth`]); every value of the host file is registered for
/// redaction before it is written. A login the copy leaves out is refused only
/// when it is the test model's provider, no other auth file's copy kept a login
/// for that provider, and no env key authorises that model.
pub(crate) fn import_opencode_credentials_from(
    source_home: &Path,
    test_home: &Path,
) -> std::io::Result<Vec<String>> {
    let mut imported_auth = false;
    let mut recording_redactions = Vec::new();
    // Issue #1731: the test model's provider, whether some file's copy kept a
    // login for it, and why one was left out. Judged after every file is
    // staged, so a stale login in one file cannot refuse a run that a lasting
    // login in another authorises.
    let needed = opencode_test_model()
        .split('/')
        .next()
        .unwrap_or_default()
        .to_string();
    let mut needed_copied = false;
    let mut needed_left_out: Option<String> = None;
    let credentials = [
        (
            source_home
                .join(".local")
                .join("share")
                .join("opencode")
                .join("auth.json"),
            test_home
                .join(".local")
                .join("share")
                .join("opencode")
                .join("auth.json"),
            "~/.local/share/opencode/auth.json",
        ),
        (
            source_home.join(".opencode").join("auth.json"),
            test_home.join(".opencode").join("auth.json"),
            "~/.opencode/auth.json",
        ),
        (
            source_home
                .join(".config")
                .join("opencode")
                .join("auth.json"),
            test_home.join(".config").join("opencode").join("auth.json"),
            "~/.config/opencode/auth.json",
        ),
    ];
    for (src, dst, redacted) in credentials {
        match require_nonsymlink_credential_ancestors(source_home, &src, redacted) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
        match std::fs::symlink_metadata(&src) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
        let bytes = read_credential_file_no_symlink(
            &src,
            &format!("OpenCode credentials not found at {redacted}"),
            redacted,
        )?;
        // Issue #1731: every value of the HOST document, refresh tokens
        // included, is registered before anything is written or refused.
        let host_values = opencode_recording_redactions(&bytes, redacted)?;
        register_diagnostic_redactions(host_values.clone());
        recording_redactions.extend(host_values);
        // `opencode_recording_redactions` refused anything that does not parse.
        let auth: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(std::io::Error::other)?;
        let (scratch, dropped) = opencode_scratch_auth(auth.clone(), std::time::SystemTime::now());
        if scratch.get(&needed).is_some() {
            needed_copied = true;
        }
        if let Some((_, why)) = dropped.iter().find(|(provider, _)| *provider == needed) {
            needed_left_out.get_or_insert_with(|| format!("{redacted}: {why}"));
        }
        let written = if scratch == auth {
            bytes
        } else {
            serde_json::to_vec(&scratch).map_err(std::io::Error::other)?
        };
        std::fs::create_dir_all(dst.parent().expect("OpenCode auth path has a parent"))?;
        write_credential_file_atomic_0o600(&dst, &written)?;
        imported_auth = true;
    }

    if !imported_auth {
        // `NotFound` rather than `other` so the one caller that is allowed to
        // continue without an auth file can tell THIS refusal apart from the
        // symlink / not-a-regular-file ones, which must stay fatal. Every other
        // error out of this function is `ErrorKind::Other` (see
        // `read_credential_file_no_symlink`), so the discrimination is exact.
        // The message is unchanged.
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "OpenCode credentials not found at ~/.local/share/opencode/auth.json, \
             ~/.opencode/auth.json, or ~/.config/opencode/auth.json — log in with \
             `opencode auth login`"
                .to_string(),
        ));
    }
    if let Some(why) = needed_left_out
        && !needed_copied
        && !opencode_env_key_authorises()
    {
        return Err(std::io::Error::other(format!(
            "OpenCode login for provider {needed:?} in {why}"
        )));
    }
    write_minimal_opencode_config(test_home)?;

    normalise_redactions(&mut recording_redactions);
    register_diagnostic_redactions(recording_redactions.clone());
    Ok(recording_redactions)
}

/// The copy of a host OpenCode `auth.json` that a test HOME gets (issue #1731),
/// with the providers left out of it and why. Per provider entry, the
/// [`pi_scratch_login`] rule: an entry with no refresh-token key (an API key)
/// is kept as it is; an OAuth entry whose numeric `expires` (epoch
/// milliseconds) is at least [`SCRATCH_LOGIN_RUN_MARGIN`] after `now` is kept
/// with every refresh-token key blanked to `""`; any other OAuth entry is
/// LEFT OUT rather than copied. Left out, not refused: a host with an expired
/// login for a provider the test model does not use must still run, so the
/// importer refuses only when the test model's own provider was left out.
///
/// **Blanked rather than removed** because OpenCode's stored-login schema
/// requires the field, the shape Codex was measured to need
/// ([`codex_scratch_login`]). That OpenCode then authenticates from the
/// access-only entry is NOT measured: this host's only OpenCode OAuth login
/// had expired when this was written, and the default test model is
/// `anthropic/…` from `ANTHROPIC_API_KEY`, which no stored login affects.
pub(crate) fn opencode_scratch_auth(
    mut auth: serde_json::Value,
    now: std::time::SystemTime,
) -> (serde_json::Value, Vec<(String, String)>) {
    const REMEDY: &str = "run `opencode auth login` to refresh the host login; the test \
                          copy carries no refresh token, so it cannot refresh on its own";
    let mut dropped = Vec::new();
    let Some(providers) = auth.as_object_mut() else {
        return (auth, dropped);
    };
    providers.retain(|provider, entry| {
        let Some(fields) = entry.as_object_mut() else {
            return true;
        };
        if !fields.keys().any(|key| is_refresh_token_key(key)) {
            return true;
        }
        let verdict = match fields.get("expires").and_then(serde_json::Value::as_u64) {
            None => Err(format!(
                "it has a refresh token but no `expires` time, so the harness cannot tell \
                 whether its access token lasts the run; {REMEDY}"
            )),
            Some(expires) => scratch_login_lasts_the_run(
                u128::from(expires),
                epoch_ms(now),
                "the stored login",
                REMEDY,
            ),
        };
        match verdict {
            Ok(()) => {
                for (key, value) in fields.iter_mut() {
                    if is_refresh_token_key(key) {
                        *value = serde_json::Value::String(String::new());
                    }
                }
                true
            }
            Err(why) => {
                dropped.push((provider.clone(), why));
                false
            }
        }
    });
    (auth, dropped)
}

/// The isolated OpenCode config every seeded HOME gets: the test model and
/// nothing else, so no host plugin, MCP command or provider block can follow
/// the credentials in.
fn write_minimal_opencode_config(test_home: &Path) -> std::io::Result<()> {
    let dst_cfg_dir = test_home.join(".config").join("opencode");
    std::fs::create_dir_all(&dst_cfg_dir)?;
    std::fs::write(dst_cfg_dir.join("opencode.json"), minimal_opencode_config())
}

fn import_opencode_credentials(test_home: &Path) -> std::io::Result<Vec<String>> {
    match import_opencode_credentials_from(&host_home(), test_home) {
        // Issue #502/#785, the OpenCode half of the coupling described on
        // `import_claude_credentials`: this runs inside the `launch_with_fixture`
        // path that panics on `Err`, so `check_opencode_available` accepting an
        // env key without this would turn two clean skips into two panics on a
        // key-only host. There is no auth file to copy and that is the
        // AUTHORISED state, not a failure — the isolated config is still
        // written, so the host's plugins and MCP commands stay out either way.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound && opencode_env_key_authorises() => {
            write_minimal_opencode_config(test_home)?;
            Ok(Vec::new())
        }
        other => other,
    }
}

/// Copy only Codex's authentication state into the isolated test HOME and seed
/// the fixture working directory as trusted. User configuration is deliberately
/// not imported; real-agent tests pin their model for deterministic behavior.
///
/// Issue #243: also seeds `version.json` — see [`codex_update_notice_dismissal`]
/// for why an isolated HOME without it can wedge a real-agent Codex test in a
/// way that looks like a delivery failure.
///
/// # Returns the credential values the recording must redact (issue #502/#785)
///
/// It used to return nothing, which was survivable while `~/.codex/auth.json`
/// was only ever a developer's own ChatGPT session. It stopped being survivable
/// once that file could be PRODUCED from the raw `OPENAI_API_KEY` on a key-only
/// host:
/// this function copies those bytes verbatim into every isolated Codex HOME, so
/// anything that renders codex's auth state — codex itself, an API error body,
/// a test dumping the file — puts the raw key into `final-grid.*` and
/// `full-stream.cast`. Same treatment as the OpenCode and Devin importers,
/// through the same `collect_credential_values` policy, and registered for
/// DIAGNOSTIC redaction here as well so an in-process caller with no `TuiDeck`
/// (`e2e_codex_worker.rs`) is covered without having to remember to.
///
/// An unparsable auth document is a hard refusal rather than "no redactions",
/// mirroring `opencode_recording_redactions`: a credential file we cannot read
/// is a credential file we cannot redact, and that is precisely the sink. It is
/// also not a state a working host reaches — `check_codex_available` ends in a
/// live model probe against this very file, so a host that got here has one
/// codex itself just authenticated from.
///
/// **The `auth.json` written is access-only (issue #1731)** — see
/// [`seed_codex_scratch_auth`].
pub fn import_codex_credentials(test_home: &Path) -> std::io::Result<Vec<String>> {
    let dst = test_home.join(".codex");
    let redactions = seed_codex_scratch_auth(&dst)?;

    let project = test_home.parent().ok_or_else(|| {
        std::io::Error::other("isolated Codex HOME has no fixture working directory")
    })?;
    let config = format!(
        "[projects.\"{}\"]\ntrust_level = \"trusted\"\n",
        toml_escape(project.to_str().ok_or_else(|| {
            std::io::Error::other("isolated Codex fixture path is not UTF-8")
        })?)
    );
    write_credential_file_atomic_0o600(&dst.join("config.toml"), config.as_bytes())?;

    // Issue #243: dismiss the update notice in the ISOLATED home.
    //
    // Everything else here is deliberately minimal — auth plus a trust entry,
    // nothing else — and `version.json` looks like user state that a test has no
    // business inheriting. It is not: with the file absent, codex-cli 0.149.0
    // paints a blocking "✨ Update available! … Press enter to continue"
    // interstitial INSTEAD of its composer, so the pane looks alive while no
    // agent is behind it and an injected prompt goes into the interstitial. The
    // failure surfaces as "the worker never submitted the pointer" — a delivery
    // symptom with a boot cause, which cost #243's implementer two runs to spot
    // and would misattribute an `orchestration/delegate/009` red to the readiness
    // gate. Nobody meets it interactively because the host HOME has the file.
    //
    // Best-effort by design: it is an ergonomic, not a credential, and a test
    // that cannot write it should still run rather than fail with an error about
    // a notice. The host's own file is not copied — it carries a
    // `last_checked_at` timestamp and whatever version the developer happens to
    // be on, neither of which a test wants to inherit.
    let _ = std::fs::write(dst.join("version.json"), codex_update_notice_dismissal());
    Ok(redactions)
}

/// Write an access-only copy of the host's `~/.codex/auth.json` into
/// `codex_dir` (a scratch `CODEX_HOME`), mode 0600, and return the values a
/// recording must redact: every value of the HOST document, refresh token
/// included, registered for diagnostic redaction before anything is written or
/// refused. [`import_codex_credentials`] and [`check_codex_available`]'s probe
/// both seed through here, so the probe measures the login a test gets.
///
/// An API-key login (no `tokens`) is copied byte for byte; a ChatGPT login goes
/// through [`codex_scratch_login`].
pub(crate) fn seed_codex_scratch_auth(codex_dir: &Path) -> std::io::Result<Vec<String>> {
    let src = host_home().join(".codex").join("auth.json");
    let bytes = read_credential_file_no_symlink(
        &src,
        "Codex credentials not found at ~/.codex/auth.json — log in with `codex login`",
        "~/.codex/auth.json",
    )?;
    let redactions = codex_recording_redactions(&bytes, "~/.codex/auth.json")?;
    register_diagnostic_redactions(redactions.clone());
    // `codex_recording_redactions` refused anything that does not parse.
    let auth: serde_json::Value = serde_json::from_slice(&bytes).map_err(std::io::Error::other)?;
    let scratch = codex_scratch_login(auth.clone(), std::time::SystemTime::now())
        .map_err(std::io::Error::other)?;
    let written = if scratch == auth {
        bytes
    } else {
        serde_json::to_vec(&scratch).map_err(std::io::Error::other)?
    };
    std::fs::create_dir_all(codex_dir)?;
    write_credential_file_atomic_0o600(&codex_dir.join("auth.json"), &written)?;
    Ok(redactions)
}

/// The copy of a host Codex `auth.json` that a scratch `CODEX_HOME` gets (issue
/// #1731): every refresh-token member of `tokens` blanked to `""`, and refused
/// unless the `access_token`'s JWT `exp` is at least
/// [`SCRATCH_LOGIN_RUN_MARGIN`] after `now`. A document with no `tokens` object
/// (an API-key login) has nothing to refresh and comes back unchanged.
///
/// **Blanked, not removed, and measured** (codex-cli 0.164.0, 2026-11-10, a
/// scratch `CODEX_HOME` holding a copy of a live ChatGPT login): with the
/// member removed, `codex login status` fails on `missing field
/// \`refresh_token\`` and `codex exec` answers 401; with it `""`, both succeed
/// and a one-turn `codex exec` answers — including with `last_refresh` nine
/// days old, so a stale `last_refresh` does not make Codex try a refresh it
/// cannot make. The id token is left as it is: Codex accepted one already
/// expired.
///
/// **Why no refresh token**, the reason [`pi_scratch_login`] gives: a refresh
/// in the copy writes the rotated tokens only into the scratch home, which is
/// deleted at teardown, leaving the host login holding a refresh token OpenAI
/// has already spent — which Codex reports as "refresh token was already
/// used". The refusal names no value from the document.
pub(crate) fn codex_scratch_login(
    mut auth: serde_json::Value,
    now: std::time::SystemTime,
) -> Result<serde_json::Value, String> {
    const REMEDY: &str = "run `codex login` to refresh the host login; the test copy \
                          carries no refresh token, so it cannot refresh on its own";
    let Some(tokens) = auth
        .get_mut("tokens")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return Ok(auth);
    };
    let Some(expires_secs) = tokens
        .get("access_token")
        .and_then(serde_json::Value::as_str)
        .and_then(jwt_expiry_secs)
    else {
        return Err(format!(
            "the Codex login at ~/.codex/auth.json has no access token with a readable \
             expiry, so the harness cannot tell whether it lasts the run; {REMEDY}"
        ));
    };
    scratch_login_lasts_the_run(
        u128::from(expires_secs) * 1000,
        epoch_ms(now),
        "the Codex login at ~/.codex/auth.json",
        REMEDY,
    )?;
    for (key, value) in tokens.iter_mut() {
        if is_refresh_token_key(key) {
            *value = serde_json::Value::String(String::new());
        }
    }
    Ok(auth)
}

/// The credential values inside a Codex `auth.json` that a recording must
/// redact. Same policy and same helper as [`opencode_recording_redactions`] —
/// `OPENAI_API_KEY` matches on its key name, the OAuth `id_token` /
/// `access_token` / `refresh_token` members match on theirs, and the 16-byte
/// floor sweeps up anything token-shaped a future codex release adds under a
/// name this list does not know.
fn codex_recording_redactions(
    bytes: &[u8],
    redacted_display: &str,
) -> std::io::Result<Vec<String>> {
    let auth: serde_json::Value = serde_json::from_slice(bytes).map_err(|error| {
        std::io::Error::other(format!(
            "refusing to import {redacted_display}: auth file is not valid JSON: {error}"
        ))
    })?;
    let mut values = Vec::new();
    collect_credential_values(
        &auth,
        None,
        CredentialScope::AuthDocument,
        false,
        &mut values,
    );
    normalise_redactions(&mut values);
    Ok(values)
}

/// The `version.json` body that suppresses codex-cli's update notice in an
/// isolated HOME: a `latest_version` BELOW every real release, so there is
/// nothing newer to announce whatever the CLI is actually running, plus a
/// matching `dismissed_version` for the same claim by the other route.
///
/// `0.0.0` rather than a high sentinel, and that is measured rather than
/// stylistic: seeding `9999.0.0` (dismissed equal to latest, the shape the host's
/// own file has) does NOT suppress the notice — codex-cli 0.149.0 rendered
/// `✨ Update available! 0.149.0 -> 9999.0.0` above its composer on
/// `orchestration/delegate/009`, i.e. the seed manufactured the very banner it
/// was meant to remove. Nothing can be newer than what is running if the
/// recorded latest is `0.0.0`.
///
/// `last_checked_at` is far in the future so the CLI has no reason to re-check
/// and overwrite this, and so a test HOME never depends on the wall clock.
fn codex_update_notice_dismissal() -> &'static str {
    r#"{"latest_version":"0.0.0","last_checked_at":"2099-01-01T00:00:00.000000000Z","dismissed_version":"0.0.0"}"#
}

/// Write a minimal `session.toml` containing exactly one pane that
/// runs `command` in `work_dir`. The deck reads this when launched
/// with `--continue`.
fn write_continue_session_file(
    session_toml_path: &Path,
    work_dir: &Path,
    pane_name: &str,
    command: &str,
) -> std::io::Result<()> {
    // Hand-rolled TOML so we don't need a runtime dep on toml in the
    // harness module. Field names match `dot_agent_deck::config::SavedPane`.
    let mut s = String::new();
    s.push_str("[[panes]]\n");
    s.push_str(&format!(
        "dir = \"{}\"\n",
        toml_escape(work_dir.to_str().expect("work dir is UTF-8"))
    ));
    s.push_str(&format!("name = \"{}\"\n", toml_escape(pane_name)));
    s.push_str(&format!("command = \"{}\"\n", toml_escape(command)));
    std::fs::write(session_toml_path, s)
}

/// Escape `s` so it can be embedded as a TOML basic string between
/// `"…"`. M3.1 auditor Nit 3 — the original two-replace shape missed
/// control characters and BS/FF/LF/CR/TAB, any of which would
/// produce an invalid TOML file. We follow the TOML 1.0 spec: `\b`,
/// `\t`, `\n`, `\f`, `\r`, `\\`, `\"` are the literal escapes; other
/// control chars (U+0000..=U+001F minus the named ones, plus U+007F)
/// take the `\uXXXX` form. UTF-8 codepoints above the C0 range are
/// allowed in basic strings as-is.
pub(crate) fn toml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\u{0008}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{000c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            other => out.push(other),
        }
    }
    out
}

/// Helper for L2 tests: send a single JSON line to the deck's hook
/// socket. Connects, writes the line + newline, and drops the
/// connection. Synthetic-event tests use this to inject events
/// without going through the `hook` subcommand.
#[cfg(unix)]
pub fn write_hook_line(socket: &Path, json_line: &str) -> std::io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    // The daemon binds the hook socket asynchronously after the TUI
    // is up; retry briefly if it is not yet present.
    let mut last_err = None;
    while Instant::now() < deadline {
        match std::os::unix::net::UnixStream::connect(socket) {
            Ok(mut stream) => {
                stream.write_all(json_line.as_bytes())?;
                if !json_line.ends_with('\n') {
                    stream.write_all(b"\n")?;
                }
                stream.flush()?;
                return Ok(());
            }
            Err(e) => {
                last_err = Some(e);
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("timed out waiting for hook socket")))
}

// ---------------------------------------------------------------------------
// Legacy test helpers
// ---------------------------------------------------------------------------
//
// Carried forward from the pre-M1 `tests/common/mod.rs`. The M1 audit moved
// the originals into `tmp/legacy-tests/` (Decision 10), but a subset of
// integration tests on `main` — `tests/daemon_protocol.rs`,
// `tests/rehydration.rs`, `tests/spawn_time_role_prompt_submit_after_session_start.rs`,
// `tests/snapshot_replay_dims.rs` — keep calling these helpers via
// `common::*`. Restored here so the merge with `main` builds. Per the
// M5+ "absorbed into per-PRD test maintenance" decision, the legacy
// integration tests are grandfathered until a future PRD refactors
// them onto the PRD #77 harness.
//
// The `dot_agent_deck::daemon::run_daemon_with` lock-root context that
// drove the original helpers (`flock(2)` over a per-socket `.lock`
// resolved via `XDG_RUNTIME_DIR` / `$HOME/.cache`) is documented in
// `tmp/legacy-tests/tests/common/mod.rs`; only the surface those tests
// import is reproduced here.

use std::sync::OnceLock;

#[cfg(unix)]
mod hook_capability;
#[cfg(unix)]
#[allow(unused_imports)]
pub use hook_capability::{capability_export_command, recorded_hook_capability};

#[allow(dead_code)]
static LOCK_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Env vars that tie a process to a *specific* deck — its daemon's endpoints,
/// and the pane identity and capability that daemon issued.
///
/// `DOT_AGENT_DECK_PANE_CAPABILITY` (issue #1077) is here for the reason
/// `src/test_isolation.rs` gives at length: inherited from a live pane, it is
/// forwarded by any CLI a test launches and refused by the test's own daemon as a
/// token it never minted — a refusal the `warn` policy does not relax.
#[allow(dead_code)]
const DECK_ENDPOINT_VARS: [&str; 5] = [
    "DOT_AGENT_DECK_SOCKET",
    "DOT_AGENT_DECK_ATTACH_SOCKET",
    "DOT_AGENT_DECK_PANE_ID",
    "DOT_AGENT_DECK_AGENT_ID",
    "DOT_AGENT_DECK_PANE_CAPABILITY",
];

/// Detach this test process from any real deck before it can spawn anything.
///
/// Running the suite from inside a deck pane means the shell carries that pane's
/// `DOT_AGENT_DECK_SOCKET` / `_PANE_ID`. Anything a test spawns inherits them
/// unless every spawn site overrides them, and then its hooks post into the
/// developer's LIVE deck: a card appears for a fixture pane id and vanishes
/// again. Observed repeatedly in the wild — a real `deck.log` shows 48 such
/// events across `worker-pane`, `codex-trust-test-pane`,
/// `pane-live-transition`, `pane-stream-postlock` and
/// `pane-rebound-before-delivery`.
///
/// `ff5170d` scrubs these in `agent_pty::spawn`, which is necessary but not
/// sufficient: four of those five ids leaked from a tree that already had that
/// fix, via other spawn paths (harness-launched binaries, hook-posting helpers).
/// Removing the vars from the test process itself covers every spawn path at
/// once, including ones added later, because there is nothing left to inherit.
///
/// **And removing them is not enough either** (issue #1473): with the variables
/// gone, the endpoint resolvers fall back to `$XDG_RUNTIME_DIR/dot-agent-deck.sock`
/// — the developer's live daemon — or, with `XDG_RUNTIME_DIR` unset, to
/// `${TMPDIR:-/tmp}/dot-agent-deck-<uid>/` and the legacy `/tmp` spellings.
/// `orchestration/delegate/039` called this function and its wrapped Codex worker
/// still posted a `SessionStart` there: the ghost "Codex" card. So
/// [`detach_before_main`] also points `XDG_RUNTIME_DIR` beneath `/dev/null`,
/// where nothing can exist ([`unreachable_runtime_dir`]); with it set, the resolvers
/// never reach the `TMPDIR` or legacy rungs, so one write closes all three — for
/// this process and every child that inherits its environment.
///
/// **Both halves run before `main`**, in [`detach_before_main`], so a test that
/// never calls this function — or [`init_test_env`], or [`TuiDeck::builder`] —
/// is covered too. It does not cover a child started with `env_clear`, which
/// inherits neither half — the deck launches below set their endpoints
/// explicitly for that.
///
/// **This function writes nothing** (issue #678). It used to re-scrub the
/// identity variables at run time, for a test that had set them itself, under a
/// SAFETY argument — "one process per test, so only this test's threads exist"
/// — that did not establish what it claimed: one process per test is not one
/// thread per process, and [`init_test_env`] is reached from inside
/// multi-threaded Tokio runtimes whose workers already exist
/// ([`spawn_inprocess_daemon`], and `delegate_prompt_injection.rs`'s
/// `#[tokio::test(flavor = "multi_thread")]` bodies). What is left is the part
/// that needs no write: print the note naming what [`detach_before_main`]
/// cleared, and **refuse** — panic — if a variable is set again by the time a
/// test calls this, because then this process would hand a live-deck route to
/// everything it spawns. The remedy that message names is the one every test
/// here already uses: set an endpoint on the child (`Command::env`), never on
/// this process.
///
/// Tests that need an endpoint set it explicitly per-child (`Command::env`), so
/// the ambient value being absent changes nothing for them.
fn detach_from_any_live_deck() {
    assert_linked_before_main();
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let leaked: Vec<&str> = CLEARED_BEFORE_MAIN.get().cloned().unwrap_or_default();
        if !leaked.is_empty() {
            // Loud on purpose: the run is safe, but the contributor should know
            // their shell was pointed at a live deck.
            eprintln!(
                "note: detaching this test process from a live deck — cleared {}. \
                 Tests set endpoints per-child; the inherited values would have \
                 sent fixture hook events into your running dashboard.",
                leaked.join(", ")
            );
        }
    });
    let reset: Vec<&str> = DECK_ENDPOINT_VARS
        .into_iter()
        .filter(|var| std::env::var_os(var).is_some())
        .collect();
    assert!(
        reset.is_empty(),
        "{} set in this test process after `main` — `detach_before_main` cleared the \
         inherited copies, so something in this process put them back, and every child \
         it spawns would inherit a route to a deck. Set an endpoint on the child \
         (`Command::env`) instead; the harness no longer scrubs this process at run \
         time, because doing so races any thread already reading the environment \
         (issue #678)",
        reset.join(", ")
    );
}

/// Where [`detach_before_main`] points `XDG_RUNTIME_DIR`: a path beneath
/// `/dev/null`, so every lookup through it fails with `ENOTDIR` and no entry
/// can ever exist there — nothing another user could plant as a symlink back to
/// the live runtime dir, and nothing left behind. Mirrors
/// `src/test_isolation.rs`'s function of the same name, which has the reasoning;
/// the two cannot share it because that one is `#[cfg(test)]` in the library.
#[cfg(unix)]
fn unreachable_runtime_dir() -> PathBuf {
    PathBuf::from("/dev/null/dot-agent-deck-test-no-live-deck")
}

/// The identity variables [`detach_before_main`] found set, so the note in
/// [`detach_from_any_live_deck`] can still name them. `Some` once it has run.
static CLEARED_BEFORE_MAIN: OnceLock<Vec<&'static str>> = OnceLock::new();

/// Whether this process ran [`detach_before_main`] before `main`, which it does
/// exactly when the test binary invoked [`link!`] (issue #2083).
pub fn linked_before_main() -> bool {
    CLEARED_BEFORE_MAIN.get().is_some()
}

/// Panic unless [`link!`]'s constructor ran in this process.
///
/// Without it this process still carries any live deck's endpoints and no
/// wrapped-child lifetime cap, and every child it spawns inherits both — the
/// two leaks issues #1473 and #668 closed. Nothing else in the process would
/// notice, so the harness's entry points check.
fn assert_linked_before_main() {
    assert!(
        linked_before_main(),
        "the test harness's pre-main set-up did not run in this test binary: put \
         `dot_agent_deck_test_harness::link!();` at the root of the test file instead of \
         naming the harness crate directly. Without it this process keeps any live deck's \
         endpoints and pins no lifetime cap for the agents it spawns (issues #1473, #668, \
         #2083)"
    );
}

/// Issue #1473: detach every test process that links this harness from any
/// live deck before `main` — scrub [`DECK_ENDPOINT_VARS`] and redirect
/// `XDG_RUNTIME_DIR` (see [`detach_from_any_live_deck`]).
///
/// Called from the constructor [`link!`] defines in each test binary, and from
/// nowhere else. Prints nothing: stderr is not promised to be usable before
/// `main`.
///
/// # Safety
///
/// Call it only from a pre-main constructor, before any thread exists: it
/// writes the process environment.
#[doc(hidden)]
pub unsafe fn detach_before_main() {
    let leaked: Vec<&'static str> = DECK_ENDPOINT_VARS
        .into_iter()
        .filter(|v| std::env::var_os(v).is_some())
        .collect();
    // SAFETY: a constructor runs before `main`, so before libtest or any
    // code in this binary has started a thread, and nothing can observe
    // the environment mid-write (see `child_lifetime_bound`'s constructor
    // for what was measured). This is the only place the harness writes these
    // variables: `detach_from_any_live_deck` checks them and writes
    // nothing (issue #678).
    unsafe {
        for var in DECK_ENDPOINT_VARS {
            std::env::remove_var(var);
        }
        #[cfg(unix)]
        std::env::set_var("XDG_RUNTIME_DIR", unreachable_runtime_dir());
    }
    let _ = CLEARED_BEFORE_MAIN.set(leaked);
}

/// Issue #2132: names a directory of agent executables (`claude`, `codex`,
/// `opencode`, `pi`, or links to them) that a test run must use before any
/// other copy on `PATH`. Set it on the command that runs the tests:
/// `DAD_AGENT_BIN=~/pinned cargo test-e2e-live <filter>`.
///
/// It exists because `PATH` order is not the caller's to decide: `devbox run`
/// puts `~/.local/bin` first inside every devbox layer (`devbox.json`'s
/// `init_hook`), so a `PATH` prefix set before `devbox run -- cargo …`, or
/// before a launcher such as `devbox run codex-big` starts the agent that runs
/// the tests, is put second. An ordinary variable survives those launchers
/// where a `PATH` prefix does not (`docs/develop/local-run.md` measured the
/// same for `DAD_DEV_BIN`), and [`pin_agent_bin_before_main`] applies it inside
/// the test process, after every launcher has had its turn.
pub const AGENT_BIN_ENV: &str = "DAD_AGENT_BIN";

/// The directory [`pin_agent_bin_before_main`] put first on this process's
/// `PATH`, or why it refused [`AGENT_BIN_ENV`]'s value. Unset when the
/// variable was not set.
static AGENT_BIN_PIN: OnceLock<Result<PathBuf, String>> = OnceLock::new();

/// Issue #2132: put [`AGENT_BIN_ENV`]'s directory first on this test process's
/// `PATH`, before `main`.
///
/// One change to the process's own `PATH` is what makes the pin hold for every
/// lookup at once. The harness and the test files read `PATH` in many places —
/// the credential preflights run `claude --version` and `codex login status`
/// by name, the `--version` readers that print the release under test, every
/// deck's environment (`INHERIT_PASS`), [`path_with_binary_dir`], and the
/// `PATH`s the test files build themselves — and the agent a deck spawns
/// resolves on the deck's `PATH`, so the release the deck latches from the
/// agent's header is the pinned one too.
///
/// A value that is empty or only whitespace is treated as unset. One that is
/// not an absolute path to an existing directory changes nothing here and is
/// recorded instead, so that [`assert_agent_bin_pin_usable`] fails the test at
/// its first harness call or agent preflight: a pin that silently fell back to
/// `PATH` order would run the very release it was set to avoid.
///
/// Called from the constructor [`link!`] defines in each test binary, after
/// [`detach_before_main`]. Prints nothing: stderr is not promised to be usable
/// before `main`.
///
/// # Safety
///
/// Call it only from a pre-main constructor, before any thread exists: it
/// writes the process environment.
#[doc(hidden)]
pub unsafe fn pin_agent_bin_before_main() {
    let Some(raw) = std::env::var_os(AGENT_BIN_ENV) else {
        return;
    };
    if raw.to_string_lossy().trim().is_empty() {
        return;
    }
    let pin = agent_bin_dir(Path::new(&raw));
    if let Ok(dir) = &pin {
        let host = std::env::var_os("PATH").unwrap_or_default();
        let joined =
            std::env::join_paths(std::iter::once(dir.clone()).chain(std::env::split_paths(&host)));
        match joined {
            // SAFETY: a constructor runs before `main`, so no other thread
            // exists and nothing can observe the environment mid-write (see
            // `detach_before_main`).
            Ok(path) => unsafe { std::env::set_var("PATH", path) },
            Err(e) => {
                let _ = AGENT_BIN_PIN.set(Err(format!(
                    "{AGENT_BIN_ENV}={} cannot be put on PATH: {e}",
                    dir.display()
                )));
                return;
            }
        }
    }
    let _ = AGENT_BIN_PIN.set(pin);
}

/// [`pin_agent_bin_before_main`]'s check of [`AGENT_BIN_ENV`]'s value: an
/// absolute path to an existing directory, returned as given (not
/// canonicalized, so a pin directory of links resolves each link the way the
/// spawned agent's `PATH` lookup will).
pub(crate) fn agent_bin_dir(raw: &Path) -> Result<PathBuf, String> {
    if !raw.is_absolute() {
        return Err(format!(
            "{AGENT_BIN_ENV}={} is not an absolute path; name the directory that holds the \
             agent executables to run, e.g. {AGENT_BIN_ENV}=$HOME/pinned",
            raw.display()
        ));
    }
    if !raw.is_dir() {
        return Err(format!(
            "{AGENT_BIN_ENV}={} is not a directory; it names the directory that holds the \
             agent executables to run (`claude`, `codex`, …), not one executable",
            raw.display()
        ));
    }
    // `contain_path` drops these from every `PATH` the harness gives a deck, so
    // a pin there would reach the preflight but not the pane: the preflight
    // would check one agent while the pane ran another.
    if is_inside_checkout(&resolved_entry(raw)) || is_deck_telemetry_shim_dir(raw) {
        return Err(format!(
            "{AGENT_BIN_ENV}={} is inside the checkout or a deck's telemetry shim directory, \
             which the harness keeps out of every deck's PATH, so the agent a pane runs would \
             not be the pinned one; put the pin directory outside the checkout",
            raw.display()
        ));
    }
    Ok(raw.to_path_buf())
}

/// The directory [`AGENT_BIN_ENV`] pinned first on this process's `PATH`, when
/// it was set and usable.
pub fn agent_bin_pin() -> Option<&'static Path> {
    match AGENT_BIN_PIN.get() {
        Some(Ok(dir)) => Some(dir.as_path()),
        _ => None,
    }
}

/// Panic when [`AGENT_BIN_ENV`] was set to a value [`pin_agent_bin_before_main`]
/// refused. Not a skip, even without `DOT_AGENT_DECK_REQUIRE_REAL_E2E`: the
/// variable is set only by someone asking for a particular agent release, and
/// running whatever `PATH` holds instead would answer a question they did not
/// ask.
pub fn assert_agent_bin_pin_usable() {
    if let Some(Err(why)) = AGENT_BIN_PIN.get() {
        panic!("{why}");
    }
}

/// Issue #668: the wrapped-agent lifetime bound, in a file small enough for the
/// test binaries that deliberately do NOT link this harness to
/// `#[path]`-include on their own. For a binary that links this harness, the
/// constructor [`link!`] defines calls [`child_lifetime_bound::pin_before_main`]
/// (issue #678), which pins the cap; `init_test_env` below calls
/// [`child_lifetime_bound::arm`] to check it ran, so there is one
/// implementation and one SAFETY argument rather than one per spawn-owning
/// crate.
///
/// `pub` so `tests/agent_lifetime_bound.rs` can unit-test
/// [`child_lifetime_bound::clamped`] in ONE crate. The alternative — a
/// `#[cfg(test)] mod tests` in the file itself — would run those pure-function
/// cases once per including crate, which is the multiplication
/// `src/test_temp.rs`'s header already reasons about avoiding.
pub mod child_lifetime_bound;

/// Link this harness into a test binary. Write it once, at the root of every
/// `tests/*.rs` file that uses the harness, in place of the `mod common;` it
/// replaced (issue #2083):
///
/// ```ignore
/// dot_agent_deck_test_harness::link!();
/// ```
///
/// A test binary that also runs as a fixture child (a copy of itself
/// standing in for an agent, chosen by an environment variable before
/// libtest starts) names that entry point, and the constructor calls it once
/// the harness is set up — the entry uses harness helpers, and reads its own
/// initial environment back from `/proc/self/environ` for what the detach
/// removed:
///
/// ```ignore
/// dot_agent_deck_test_harness::link!(then = live::native_entry);
/// ```
///
/// A separate constructor would not do: the order two constructors run in is
/// not something either can rely on, and these binaries failed on Linux when
/// the entry ran first.
///
/// It does three things. It names this crate `common` at the test crate's
/// root, so `common::…` and `crate::common::…` paths read as they did when the
/// harness was a module. It imports [`skip_unless!`] there, where test bodies
/// call it unqualified. And it defines, **inside the test binary**, the
/// pre-main constructor that runs [`detach_before_main`] (issue #1473),
/// [`pin_agent_bin_before_main`] (issue #2132) and
/// [`child_lifetime_bound::pin_before_main`] (issue #678), and hands this
/// crate the compile-time values only the test crate can see
/// ([`register_test_crate`]).
///
/// **The constructor has to live in the test binary, not here.** A constructor
/// is a function the linker keeps because of the section it sits in, but only
/// once it has pulled in the object file holding it — and from a library
/// archive the linker pulls in an object only when the binary references a
/// symbol defined in it. A constructor left in this crate would therefore run
/// in a binary that happened to call something in the same codegen unit and in
/// no other, and which binaries those are depends on how rustc partitions the
/// crate. The test binary's own objects are always linked, so a constructor
/// defined there always runs. [`init_test_env`] and the temp-root set-up fail
/// loudly if it did not, so a file that names this crate without the macro
/// fails its first harness call rather than spawning agents unbounded.
#[macro_export]
macro_rules! link {
    () => {
        $crate::link!(then = $crate::__no_fixture_entry);
    };
    (then = $entry:path) => {
        #[allow(unused_imports)]
        use $crate as common;
        #[allow(unused_imports)]
        use $crate::skip_unless;

        $crate::__ctor::declarative::ctor! {
            /// The harness's pre-main set-up for this test binary (issue
            /// #2083): see `dot_agent_deck_test_harness::link!`.
            #[ctor(unsafe)]
            fn __dot_agent_deck_test_harness_before_main() {
                // SAFETY: this is a pre-main constructor, so no other thread
                // exists yet — the condition both functions document.
                unsafe {
                    $crate::detach_before_main();
                    $crate::pin_agent_bin_before_main();
                    $crate::child_lifetime_bound::pin_before_main();
                }
                $crate::register_test_crate(
                    env!("CARGO_BIN_EXE_dot-agent-deck"),
                    env!("DAD_BUILD_ID"),
                );
                // A binary that also runs as a fixture child picks that role
                // here, with the harness already set up; the normal test
                // process returns from it.
                $entry();
            }
        }
    };
}

/// [`link!`]'s default fixture entry: this binary is never a fixture child.
#[doc(hidden)]
pub fn __no_fixture_entry() {}

// The harness's own unit-test binary is this crate, so it cannot invoke
// `link!` on itself; it gets the same constructor directly, which is always
// linked for the same reason: the binary's own objects always are.
#[cfg(test)]
ctor::declarative::ctor! {
    #[ctor(unsafe)]
    fn harness_unit_tests_before_main() {
        // SAFETY: a pre-main constructor, so no other thread exists yet.
        unsafe {
            detach_before_main();
            pin_agent_bin_before_main();
            child_lifetime_bound::pin_before_main();
        }
        // Cargo builds no `dot-agent-deck` binary for this crate's own tests
        // (a dependency's binaries are not built) and sets no
        // `CARGO_BIN_EXE_*` for them, so there is no deck to register. These
        // tests never launch one; the ones that reach this path link or copy
        // it into the harness root and reason about where it lives. So
        // register this test binary itself: a file that always exists, even
        // in a fresh target directory where nothing else was built.
        let deck = std::env::current_exe()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        register_test_crate(Box::leak(deck.into_boxed_str()), "harness-unit-tests");
    }
}

/// The `ctor` crate, for [`link!`]'s expansion, so a test crate needs no
/// `ctor` dependency of its own to link the harness.
#[doc(hidden)]
pub use ctor as __ctor;

/// The paths and values a test binary knows at compile time and this crate
/// does not, registered by [`link!`]'s constructor (issue #2083).
///
/// Cargo sets `CARGO_BIN_EXE_dot-agent-deck` only when compiling the root
/// package's integration tests, and the root's `build.rs` sets `DAD_BUILD_ID`
/// only for the root package's own targets, so neither is visible while this
/// crate compiles. `link!` expands inside the test crate, where both are, and
/// hands them over before `main`.
struct TestCrate {
    deck_binary: &'static str,
    build_id: &'static str,
}

static TEST_CRATE: OnceLock<TestCrate> = OnceLock::new();

/// Called by [`link!`]'s constructor; not for direct use.
#[doc(hidden)]
pub fn register_test_crate(deck_binary: &'static str, build_id: &'static str) {
    let _ = TEST_CRATE.set(TestCrate {
        deck_binary,
        build_id,
    });
}

fn registered_test_crate() -> &'static TestCrate {
    TEST_CRATE.get().expect(
        "no test binary registered with the harness: this process did not run \
         `dot_agent_deck_test_harness::link!()`'s constructor, so the path of the binary \
         under test is unknown (issue #2083)",
    )
}

/// The `dot-agent-deck` binary cargo built for this test run — what
/// `env!("CARGO_BIN_EXE_dot-agent-deck")` reads in the test binary.
pub fn deck_binary_path() -> &'static str {
    registered_test_crate().deck_binary
}

/// The test binary's compile-time `DAD_BUILD_ID`.
fn test_crate_build_id() -> &'static str {
    registered_test_crate().build_id
}

/// The repository checkout this harness was compiled from. This crate's own
/// manifest is at `tests/common/Cargo.toml`, two levels below it.
pub fn checkout_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("the harness crate sits two levels below the checkout root")
}

/// Idempotent setup hook for legacy daemon-spawning tests. Creates the
/// per-process lock dir on first call; subsequent calls are no-ops.
pub fn init_test_env() {
    detach_from_any_live_deck();
    child_lifetime_bound::arm();
    LOCK_DIR.get_or_init(|| {
        // A plain subdirectory of the harness root rather than its own
        // `TempDir`: this has to stay alive for the whole process, and a
        // process-lifetime `TempDir` can only live in a `static`, which is
        // exactly the leak that issue #322 traced. The harness root's
        // `atexit` hook removes it instead.
        let dir = harness_temp_root().join("daemon-lock");
        std::fs::create_dir_all(&dir).expect("create per-process lock dir");
        harden_dir_0700(&dir);
        dir
    });
}

/// Path to the per-process lock dir, for passing to
/// `dot_agent_deck::daemon::Daemon::with_lock_dir_override` (in-process
/// tests) or to `Command::env` for subprocess-based tests. Returns
/// `None` if [`init_test_env`] was never called.
#[allow(dead_code)]
pub fn lock_dir_path() -> Option<PathBuf> {
    LOCK_DIR.get().cloned()
}

/// Race-safe `harness_tempdir()` wrapper: re-applies 0o700 after
/// creation so the per-test directory survives the daemon's
/// `bind_socket` umask flip. Mirrors `src/daemon_attach.rs`'s
/// same-named helper; promoted here so every legacy daemon-spawning
/// test binary gets the fix without duplicating the workaround.
///
/// Cross-platform: the 0o700 chmod is Unix-only (mode bits). On Windows there
/// are no POSIX mode bits and no umask race to close, so the chmod is skipped
/// (the ACL-based equivalent is deferred to #163/#164). Unix behavior is
/// unchanged.
#[allow(dead_code)]
pub fn race_safe_tempdir() -> tempfile::TempDir {
    harness_tempdir().expect("create tempdir")
}

/// Drop-in replacement for `harness_tempdir()` that is correct **whatever
/// order a test does things in** — the whole point, and what the bare
/// constructor cannot promise.
///
/// The harness redirects `tempfile`'s process-global default temp dir at its own
/// per-process root, but it can only do so from inside [`harness_temp_root`]'s
/// lazy initialisation. nextest runs one process per test, so a bare
/// `harness_tempdir()` that happens to be the *first* allocation in that
/// process runs before the redirect is installed and lands in the OS temp dir:
/// the RAM-backed `/tmp` this issue is about, at `tempfile`'s default mode
/// instead of 0o700, outside the free-space pre-flight, and left behind on
/// SIGKILL under `.tmp*` — a prefix the reaper will not touch by default because
/// it belongs to every Rust program on the machine. Measured on `a0b616c`:
/// reversing the ordering put the dir at `/tmp/.tmpz5pszS` while the root was
/// `/var/tmp/dad-e2e-1000/dad-tests-…`, in all 13 fast-tier binaries.
///
/// Retrofitting that with a lazy global was the mistake. This calls
/// [`harness_temp_root`] *first* and then allocates inside the value it returns,
/// so containment is by construction rather than by ordering. The redirect stays
/// installed as defence in depth for allocations the suite does not make itself;
/// `linkage-check` rule 8 is what keeps bare constructors from coming back.
///
/// Returns `io::Result` rather than panicking so it substitutes for
/// `harness_tempdir()` at a call site without disturbing its `.expect(…)`.
#[allow(dead_code)]
pub fn harness_tempdir() -> std::io::Result<tempfile::TempDir> {
    let dir = tempfile::Builder::new().tempdir_in(harness_temp_root())?;
    harden_dir_0700(dir.path());
    Ok(dir)
}

/// The single-*file* counterpart of [`harness_tempdir`], and correct for the
/// same reason: it resolves [`harness_temp_root`] before it allocates.
///
/// `tempfile::NamedTempFile::new()` is a bare constructor exactly like
/// `tempfile::tempdir()` — it lands in the OS temp dir when it is the process's
/// first allocation — but rule 8 did not match it, so it sat inside the rule's
/// own scope unnoticed. Measured on `5e8e0ed`: the Codex-auth pre-flight
/// created four zero-byte `/tmp/.tmp*` files, because the pre-flight can run
/// before anything has asked the harness for a directory. Zero bytes is not the
/// point — an asserted guarantee that a measurement disproves is.
///
/// `NamedTempFile` already creates its file 0600, so there is no mode to
/// re-apply the way [`harden_dir_0700`] does for a directory.
#[allow(dead_code)]
pub fn harness_tempfile() -> std::io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new().tempfile_in(harness_temp_root())
}

/// Re-apply 0o700 to a harness-created directory.
///
/// Factored out of [`race_safe_tempdir`] so the harness root and the lock dir
/// get the same treatment. The lock dir previously skipped it and was left at
/// the umask default — on this repo's machine 474 of 521 leftovers were
/// `drwxrwxr-x`, i.e. world-traversable (issue #358).
///
/// Unix-only: Windows has no POSIX mode bits and no umask race to close, so
/// the chmod is skipped there (the ACL equivalent is deferred to #163/#164).
fn harden_dir_0700(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .expect("chmod harness dir to 0o700");
    }
    #[cfg(not(unix))]
    let _ = path;
}

// ---------------------------------------------------------------------------
// Issue #322 — one harness-owned temp root per test process
// ---------------------------------------------------------------------------
//
// Every temp dir the harness creates nests under a single per-process root, so
// that:
//
//   * a process exiting normally removes the whole tree via the `atexit(3)`
//     hook below — including state that outlives any individual `TempDir`;
//   * a process that is SIGKILLed (nextest's `slow-timeout terminate-after`,
//     or a killed run) leaves behind exactly ONE directory, under a name this
//     repo owns, which `cargo xtask clean-e2e-tmp` can reap without guessing;
//   * leftovers are distinguishable from other tooling's. The `tempfile`
//     crate's default prefix is `.tmp`, so bare `/tmp/.tmp*` dirs belong to
//     every Rust program on the machine — a reaper globbing those could delete
//     a live temp dir owned by something else entirely.
//
// Why `atexit` and not a `Drop` guard: the lock dir this replaces was held in a
// `static OnceLock<TempDir>`, and Rust does not drop statics at process exit,
// so its `TempDir::drop` never ran. nextest runs one process per TEST, so that
// leaked one directory per test even on a fully GREEN run — measured at 13 dirs
// from 56 passing tests, and 6,667 accumulated on the dev machine over eight
// days. `atexit` runs on the normal-exit path libtest takes through
// `std::process::exit`, which a static's destructor does not.
//
// The prefix is kept short deliberately: these paths hold Unix domain sockets,
// which cap at ~108 bytes, and the root adds a nesting level to every one.

static HARNESS_TEMP_ROOT: OnceLock<PathBuf> = OnceLock::new();

// --- Where the root lives ---------------------------------------------------
//
// It used to be `std::env::temp_dir()`, i.e. `/tmp`. On this repo's dev box
// `/tmp` is a 14 GB *tmpfs*, so every ~280 MB per-test root is resident RAM,
// and a run that never reaches its cleanup hook holds that RAM until a human
// notices: 280 leaked roots / 6.2 GB in four hours, with swap down to 5 MiB
// free; reaping them handed back 3.8 GiB of swap. The visible symptom is not
// "out of space" but dozens of unrelated-looking failures — `dispatch_013` went
// 122s FAIL -> PASS in 8.9s with nothing changed but the temp location.
//
// The default is therefore `/var/tmp/dad-e2e-<uid>`. `/var/tmp` is short, and
// the FHS requires it to survive reboots, so a compliant system does not back
// it with a tmpfs.
//
// Two things this deliberately does NOT do.
//
// It does not put temp dirs under the repo's own `target/`. That was the first
// attempt at this fix and it is worse than it looks: every fixture the harness
// seeds would then be a *descendant of the real checkout*, which carries
// `CLAUDE.md`, `AGENTS.md`, `.claude/` and `.agents/`. Real agents walk
// ancestors and would discover genuine project instructions and skills; the
// real Codex worker runs `workspace-write` from such a directory, so a test's
// effective writable workspace could be the live repo. A nested `git init` does
// not close that — a git root is not a filesystem boundary, and several
// real-agent tests (`e2e_delegate_work_done_chain`, `e2e_pi_worker`,
// `e2e_codex_worker`, `e2e_pi_orchestrator`) call `race_safe_tempdir()`
// directly with no `git init` anywhere near them. Anyone who genuinely wants a
// target-local base can point `DAD_E2E_TMPDIR` at one explicitly.
//
// It also does not put the roots directly in `/var/tmp`, which is mode 1777 —
// world-writable, sticky, shared system-wide. Everything nests inside a 0700
// parent scoped to the effective UID, so nothing under it can belong to another
// user *by construction*. That is what lets the reaper decide what is safe to
// delete without inspecting ownership per directory, and it bounds the exposure
// of the real agent credentials the harness copies into seeded HOMEs (#358) to
// this user even though `/var/tmp` survives a reboot.
//
// The one thing that can veto a candidate is *path length*. These directories
// hold Unix domain sockets, and `sockaddr_un::sun_path` caps at 108 bytes on
// Linux (104 on macOS/BSD). Where `/tmp` costs 4 characters, a
// `<worktree>/target/tmp` cost 60+, and this repo's own worktree scheme
// (`../<repo>-<suffix>`, used by `/worktree-prd` and `/verify-pr`) reaches that
// easily — measured in `dot-agent-deck-dispatch-tmpfs-322`, an `attach.sock` at
// the harness's usual depth is 115 bytes and `bind(2)` fails outright with
// `AF_UNIX path too long`. `/var/tmp/dad-e2e-1000` is 21 bytes and leaves 34 to
// spare against the budget below.

/// Explicit override for the harness temp base. Wins over every other
/// candidate, *including* the socket-length veto: pointing it somewhere too
/// deep is your call, so it warns rather than silently relocating. It is still
/// validated first — see [`validated_override_base`] — and a value that fails
/// validation is fatal rather than ignored ([`refused_override_message`]).
pub(crate) const TEMP_BASE_ENV: &str = "DAD_E2E_TMPDIR";

/// The shared, world-writable directory the private parent is created in.
/// Unix-only: `/var/tmp` is an FHS path and means nothing on Windows.
pub(crate) const SHARED_VAR_TMP: &str = "/var/tmp";

/// Name of the private, UID-scoped parent created inside [`SHARED_VAR_TMP`].
///
/// Deliberately short — it is charged against the socket budget below on every
/// bind. `dad-e2e-1000` brings the base to 21 bytes; even a 10-digit UID only
/// reaches 27, against a 55-byte allowance.
pub(crate) fn private_parent_name(uid: u32) -> String {
    format!("dad-e2e-{uid}")
}

/// Usable bytes in `sockaddr_un::sun_path`, excluding the NUL terminator.
/// Linux allows 108 bytes (107 usable), macOS/BSD 104 (103). The smaller figure
/// is used everywhere so a layout that binds on Linux cannot fail on a Mac.
pub(crate) const SUN_PATH_USABLE: usize = 103;

/// Worst case the harness appends to its base before **binding** a socket:
///
/// | segment | bytes | |
/// |---|---|---|
/// | `/dad-tests-<pid>-<rand6>` | 25 | 7-digit PID; Linux's default `pid_max` is 4194304 |
/// | `/.tmp<rand6>` | 11 | the per-test dir `race_safe_tempdir` (and, since the redirect in [`harness_temp_root`], a bare `harness_tempdir()`) allocates |
/// | `/attach.sock` | 12 | longest socket name the harness *binds* — `hook.sock` and the scripted `daemon.sock` are shorter |
///
/// **Bound endpoints only.** `tests/e2e_delegate_work_done_chain.rs` composes a
/// `no-listener.sock` — 17 bytes with its separator, 5 over this budget — that
/// is deliberately never bound and only ever sent to in the expectation that
/// the send is a no-op, so an `AF_UNIX path too long` there is indistinguishable
/// from the `ECONNREFUSED` the test is actually asserting. Any *new* endpoint
/// that gets bound must fit this budget or the constant has to move with it;
/// `socket_budget_*` below is what fails if it does not.
pub(crate) const HARNESS_SOCKET_OVERHEAD: usize = 48;

/// Longest base that still leaves room for a bound socket underneath it.
pub(crate) const MAX_TEMP_BASE_LEN: usize = SUN_PATH_USABLE - HARNESS_SOCKET_OVERHEAD;

/// Whether a Unix socket bound under `base` still fits in `sun_path`.
pub(crate) fn fits_socket_budget(base: &Path) -> bool {
    base.as_os_str().len() <= MAX_TEMP_BASE_LEN
}

/// The chosen temp base, plus any explanation of why a preferred candidate was
/// passed over. Warnings are printed once per test process, never fatal.
pub(crate) struct TempBaseChoice {
    pub(crate) path: PathBuf,
    pub(crate) warnings: Vec<String>,
}

/// Pure decision half of [`harness_temp_base`] — no filesystem access, so the
/// precedence can be unit-tested with injected paths. Both candidates arrive
/// already validated (the override) or already created and verified (the
/// private parent); this function only orders them.
///
/// Precedence, highest first:
///
/// 1. `DAD_E2E_TMPDIR`, once validated. An explicit choice is not
///    second-guessed on length — it warns and is honoured.
/// 2. `/var/tmp/dad-e2e-<uid>` — the default. Short, disk-backed, and private
///    to this user by construction. `None` when there is no such rung at all:
///    a non-Unix platform, no `/var/tmp`, or a parent that genuinely could not
///    be created. A parent that *exists* and fails verification never reaches
///    here — that is fatal, see [`PrivateParentProblem`].
/// 3. `std::env::temp_dir()` (i.e. `TMPDIR`, else `/tmp`) — last resort, and
///    the one outcome that can put the suite back on a RAM-backed filesystem,
///    so it always warns.
pub(crate) fn choose_temp_base(
    env_override: Option<&Path>,
    private_parent: Option<&Path>,
    system_tmp: &Path,
) -> TempBaseChoice {
    if let Some(explicit) = env_override {
        let warnings = Vec::from_iter((!fits_socket_budget(explicit)).then(|| {
            format!(
                "{TEMP_BASE_ENV}={} leaves no room for a Unix socket path \
                 (needs {} bytes, budget {SUN_PATH_USABLE}); expect \
                 `AF_UNIX path too long`.",
                explicit.display(),
                explicit.as_os_str().len() + HARNESS_SOCKET_OVERHEAD,
            )
        }));
        return TempBaseChoice {
            path: explicit.to_path_buf(),
            warnings,
        };
    }
    let reason = match private_parent {
        Some(parent) if fits_socket_budget(parent) => {
            return TempBaseChoice {
                path: parent.to_path_buf(),
                warnings: Vec::new(),
            };
        }
        Some(parent) => format!(
            "{} would need {} bytes for a Unix socket path and the budget is \
             {SUN_PATH_USABLE}",
            parent.display(),
            parent.as_os_str().len() + HARNESS_SOCKET_OVERHEAD,
        ),
        None => format!("no private parent under {SHARED_VAR_TMP} is available"),
    };
    TempBaseChoice {
        path: system_tmp.to_path_buf(),
        warnings: vec![format!(
            "harness temp dirs fall back to {} — {reason}. If that is a tmpfs \
             this is exactly what issue #322 is about: point {TEMP_BASE_ENV} at \
             a short, disk-backed directory you own.",
            system_tmp.display(),
        )],
    }
}

/// This process's effective UID — the identity every harness-created directory
/// must be owned by.
#[cfg(unix)]
pub fn effective_uid() -> u32 {
    // SAFETY: `geteuid` takes no arguments, always succeeds, and cannot fail or
    // touch memory this process owns.
    unsafe { libc::geteuid() }
}

/// Create `path` (and any missing ancestor) owner-only.
///
/// `DirBuilder` applies the mode in the `mkdir(2)` that publishes each entry,
/// and a umask can only clear bits and never add them, so no component is ever
/// visible at the umask default even briefly — which is the window §3 of the
/// audit is about. `recursive(true)` is a no-op on a component that already
/// exists, so this is create-or-adopt; verifying an adopted directory is the
/// caller's job.
fn create_dir_private(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(path)
    }
}

/// Why a directory the harness intends to own is not safe to adopt: it must be
/// ours and **exactly** `0o700`. Pure, so the rule can be unit-tested without
/// manufacturing foreign-owned directories.
///
/// The exactness is deliberate and was not always here. Testing only
/// `mode & 0o077 == 0` — "no group or other bits" — accepts `0o500`, `0o300`,
/// `0o000` and `0o1700` as well, while every diagnostic, the docs and
/// [`refused_private_parent_message`] all say `0o700`. Confidentiality was never
/// the gap (`mkdir(2)` applies the mode and a umask can only clear bits, so
/// there is no group-visible window either way); the gap was that a pre-existing
/// `0o500` parent sailed through the pre-flight whose entire job is to name the
/// problem up front, and then failed later as a bare `Permission denied` from
/// somewhere deep inside a test. So the check now enforces what it claims, and
/// the message names the one *innocent* way a directory the harness created can
/// land here — a umask clearing owner bits.
#[cfg(unix)]
pub(crate) fn private_dir_objection(uid: u32, mode: u32, euid: u32) -> Option<String> {
    if uid != euid {
        return Some(format!("owned by uid {uid}, not {euid}"));
    }
    if mode & 0o7777 != 0o700 {
        return Some(format!(
            "mode is 0o{mode:o}, not the 0o700 the harness requires: {}",
            if mode & 0o077 != 0 {
                "group/other bits would expose the real agent credentials seeded \
                 under it — `chmod 700` it, or point DAD_E2E_TMPDIR elsewhere"
            } else {
                "the group/other bits are clear but the OWNER bits are not \
                 rwx. If the harness created this directory, the cause is a \
                 umask clearing owner bits (`umask 0200` yields 0o500) — check \
                 `umask`, then `chmod 700` it"
            },
        ));
    }
    None
}

/// Why a directory on the way to an explicit override is not safe to traverse.
///
/// Laxer than [`private_dir_objection`] on purpose: `/`, `/home` and `/var` are
/// root-owned and world-readable, so demanding sole ownership would reject every
/// real path. What matters is that no *other* unprivileged user can rename or
/// replace the component underneath us, which is what a world-writable
/// directory without the sticky bit allows. Sticky 1777 directories (`/tmp`,
/// `/var/tmp`) are accepted: the sticky bit is precisely the guarantee that only
/// an entry's owner may remove or rename it, which closes the swap window.
#[cfg(unix)]
pub(crate) fn traversal_objection(uid: u32, mode: u32, euid: u32) -> Option<String> {
    if uid != euid && uid != 0 {
        return Some(format!("owned by uid {uid}, neither {euid} nor root"));
    }
    if mode & 0o022 != 0 && mode & 0o1000 == 0 {
        return Some(format!(
            "mode is 0o{mode:o} — group/world-writable without the sticky bit"
        ));
    }
    None
}

/// Which rule one directory in a candidate chain is judged by.
///
/// Ancestors of the base are ordinary system directories — `/`, `/var`, sticky
/// `/var/tmp`, somebody's `$HOME` — so they are judged by
/// [`traversal_objection`]: root-owned and sticky are normal, what matters is
/// that no *other* unprivileged user can rename or replace them underneath us.
/// The base itself, and every directory the harness creates or adopts on the way
/// down to it, is where the harness puts its own credential-bearing state, so it
/// is judged by [`private_dir_objection`] — ours, with no group or other bits at
/// all, the same bar the default `/var/tmp/dad-e2e-<uid>` parent has to meet.
#[cfg(unix)]
#[derive(Clone, Copy)]
enum ChainRole {
    Ancestor,
    Ours,
}

/// How every directory in the walk below is opened: one component at a time,
/// relative to an already-open parent, never following a symlink at the end.
///
/// `O_PATH` where the platform has it, because it needs only *search* permission
/// on the directory — exactly what the `stat` walk this replaces needed. An
/// ancestor that is traversable but not readable (`/home` at 0711 is a real
/// configuration) must not turn into a refusal just because the check got
/// stricter about *when* it looks. Elsewhere `O_RDONLY` is the portable
/// spelling.
#[cfg(all(unix, any(target_os = "linux", target_os = "android")))]
const DIR_HANDLE_FLAGS: libc::c_int =
    libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
const DIR_HANDLE_FLAGS: libc::c_int =
    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

/// One path component as a C string, for the `*at` calls below.
#[cfg(unix)]
fn component_name(name: &std::ffi::OsStr) -> Result<std::ffi::CString, String> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(name.as_bytes())
        .map_err(|_| format!("{} contains a NUL byte", Path::new(name).display()))
}

/// `openat(2)` a single component below `parent` — or an absolute path, when
/// `parent` is `None` — without following a symlink at the end of it.
///
/// Returning the descriptor rather than the name is the whole point: a
/// descriptor names an *inode*, so once it is open the entry it came from cannot
/// be renamed or replaced underneath the next step, and the permission check
/// runs against the very object the next `openat` resolves from. A `stat` of a
/// path followed by a *use* of that same path is two lookups, and anything with
/// write access to a component can swap what the second one finds.
#[cfg(unix)]
fn open_dir_nofollow(
    parent: Option<&std::fs::File>,
    name: &std::ffi::CStr,
) -> std::io::Result<std::fs::File> {
    use std::os::unix::io::AsRawFd;
    use std::os::unix::io::FromRawFd;
    let dirfd = parent.map_or(libc::AT_FDCWD, |dir| dir.as_raw_fd());
    // SAFETY: `name` is NUL-terminated and outlives the call, which only reads
    // it; `dirfd` is either `AT_FDCWD` or a descriptor owned by the live `File`
    // borrowed above.
    let fd = unsafe { libc::openat(dirfd, name.as_ptr(), DIR_HANDLE_FLAGS) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `fd` is a fresh descriptor this call owns and hands over exactly
    // once, so the `File` is its sole owner.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// `mkdirat(2)` a single component below `parent`, owner-only.
///
/// Deliberately *not* `create_dir_all` semantics: this fails with `EEXIST`
/// rather than accepting whatever already occupies the name, which is what lets
/// the caller judge an entry that appeared in the meantime instead of adopting
/// it sight unseen. The mode is applied by `mkdir(2)` itself and a umask can
/// only clear bits, so the directory is never visible at anything looser, even
/// briefly.
#[cfg(unix)]
fn mkdir_owner_only_at(parent: &std::fs::File, name: &std::ffi::CStr) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    // SAFETY: as in `open_dir_nofollow` — a live directory descriptor and a
    // NUL-terminated name the call only reads.
    if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Judge an already-open directory by `fstat(2)` **on its descriptor** — never
/// by a second lookup of its name, which is exactly the window this avoids.
#[cfg(unix)]
fn open_dir_objection(dir: &std::fs::File, role: ChainRole, euid: u32) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::fs::PermissionsExt;
    let meta = match dir.metadata() {
        Ok(meta) => meta,
        Err(e) => return Some(format!("cannot be stat'ed: {e}")),
    };
    let mode = meta.permissions().mode() & 0o7777;
    match role {
        ChainRole::Ancestor => traversal_objection(meta.uid(), mode, euid),
        ChainRole::Ours => private_dir_objection(meta.uid(), mode, euid),
    }
}

/// Word an `openat` failure. The refusal has already happened — in the kernel,
/// because `O_NOFOLLOW | O_DIRECTORY` would not open the entry — so the extra
/// look this takes to distinguish a symlink from a plain file decides nothing
/// but the message. (`O_NOFOLLOW` reports a symlink as `ELOOP`, except under
/// `O_PATH`, where `O_DIRECTORY` rejects it as `ENOTDIR` instead.)
#[cfg(unix)]
fn unopenable_component_message(path: &Path, e: &std::io::Error) -> String {
    let is_symlink =
        || std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink());
    match e.raw_os_error() {
        Some(libc::ELOOP) => format!("{} is a symlink", path.display()),
        Some(libc::ENOTDIR) if is_symlink() => format!("{} is a symlink", path.display()),
        Some(libc::ENOTDIR) => format!("{} is not a directory", path.display()),
        _ => format!("cannot open {}: {e}", path.display()),
    }
}

/// Open one component below `parent` and judge what came back, appending it to
/// `walked` so every message names the path as far as it got.
#[cfg(unix)]
fn descend_into(
    parent: &std::fs::File,
    name: &std::ffi::OsStr,
    walked: &mut PathBuf,
    role: ChainRole,
    euid: u32,
) -> Result<std::fs::File, String> {
    let c_name = component_name(name)?;
    walked.push(name);
    let dir = open_dir_nofollow(Some(parent), &c_name)
        .map_err(|e| unopenable_component_message(walked, &e))?;
    match open_dir_objection(&dir, role, euid) {
        Some(why) => Err(format!("{} — {why}", walked.display())),
        None => Ok(dir),
    }
}

/// Create one component of the base below `parent`, or adopt what is already
/// there — and judge what was *actually* got, on its descriptor, either way.
///
/// This is the answer to the adoption race: a component that was missing when
/// the path was resolved can be created by another local user before the harness
/// reaches it, and a recursive create would then adopt their directory (or their
/// symlink) without ever looking at it. `mkdirat(2)` fails with `EEXIST` instead,
/// and `EEXIST` is not treated as success — it falls through to the same
/// open-and-judge a freshly created directory gets, under the strict
/// [`ChainRole::Ours`] rule. Whoever won the race, what the harness ends up
/// holding is a directory it has validated at the moment it adopted it.
#[cfg(unix)]
pub(crate) fn create_or_adopt_component(
    parent: &std::fs::File,
    name: &std::ffi::OsStr,
    walked: &mut PathBuf,
    euid: u32,
) -> Result<std::fs::File, String> {
    let c_name = component_name(name)?;
    match mkdir_owner_only_at(parent, &c_name) {
        Ok(()) => {}
        // Somebody got there first — us on an earlier run, or someone else.
        // Which of those it was is decided by the judgement below, not here.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => {
            walked.push(name);
            return Err(format!("cannot create {}: {e}", walked.display()));
        }
    }
    descend_into(parent, name, walked, ChainRole::Ours, euid)
}

/// Why a **symlink** on the way to the base must not be followed.
///
/// Pure, so the rule can be unit-tested with injected owners — the dangerous
/// shape is a link owned by *another* user, and `chown` is privileged, so it
/// cannot be built on disk by an unprivileged test.
///
/// A symlink is the one entry in the chain whose own permission bits decide
/// nothing: Linux fixes them at 0o777 and never consults them. Its **owner** is
/// the whole question, and it is only answerable at all because the parent this
/// link was found in has already passed [`traversal_objection`] — no other
/// unprivileged user could have replaced the parent itself.
///
/// Root is accepted because macOS's own `/var -> private/var` is exactly that,
/// and refusing it would reject the platform. Anyone else is refused: in a
/// sticky 1777 directory (`/tmp`, `/var/tmp`) another local user may *create*
/// entries freely, and the sticky bit then works against us — it stops the
/// victim removing or renaming the planted link. See
/// [`walk_to_validated_base`].
#[cfg(unix)]
pub(crate) fn symlink_hop_objection(path: &Path, uid: u32, euid: u32) -> Option<String> {
    (uid != euid && uid != 0).then(|| {
        format!(
            "{} is a symlink owned by uid {uid}, neither {euid} nor root — \
             another local user could have planted it to redirect the harness",
            path.display(),
        )
    })
}

/// Read a symlink's owner and target **relative to an already-open parent**,
/// without following it. `None` when the entry is not a symlink at all.
///
/// `fstatat`/`readlinkat` against the parent descriptor rather than
/// `symlink_metadata`/`read_link` of a path: the parent is pinned to an inode
/// the walk has already judged, so nothing above this entry can be swapped
/// between the judgement and the read.
#[cfg(unix)]
fn read_link_at(
    parent: &std::fs::File,
    name: &std::ffi::CStr,
) -> std::io::Result<Option<(u32, PathBuf)>> {
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::io::AsRawFd;
    let dirfd = parent.as_raw_fd();
    // SAFETY: `st` is a correctly-sized, zeroed `stat` the call fills in;
    // `name` is NUL-terminated and only read; `dirfd` is owned by the live
    // `File` borrowed above.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatat(dirfd, name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if st.st_mode & libc::S_IFMT != libc::S_IFLNK {
        return Ok(None);
    }
    // `st_size` is the target length for a symlink, but it is a hint, not a
    // contract (procfs reports 0), so the buffer grows until the result is
    // provably not truncated.
    let mut cap = if st.st_size > 0 {
        st.st_size as usize + 1
    } else {
        libc::PATH_MAX as usize
    };
    loop {
        let mut buf = vec![0u8; cap];
        // SAFETY: `buf` is `cap` writable bytes and the call writes at most
        // that many; it never NUL-terminates, hence the truncation check.
        let n = unsafe {
            libc::readlinkat(
                dirfd,
                name.as_ptr(),
                buf.as_mut_ptr().cast::<libc::c_char>(),
                cap,
            )
        };
        if n < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let n = n as usize;
        if n < cap {
            buf.truncate(n);
            return Ok(Some((
                st.st_uid,
                PathBuf::from(std::ffi::OsString::from_vec(buf)),
            )));
        }
        cap *= 2;
    }
}

/// How many symlinks the walk below will follow before giving up, mirroring the
/// kernel's own `ELOOP` cap. A cycle of links the harness itself resolves would
/// otherwise spin forever where `canonicalize` used to return `ELOOP`.
#[cfg(unix)]
const MAX_SYMLINK_HOPS: usize = 40;

/// Structural objections to an override value, before anything is stat'ed.
/// Pure — no filesystem access.
///
/// A relative value would resolve against whatever working directory the test
/// binary happens to have, and `..` silently widens the scope of everything
/// downstream (the reaper included), so both are refused rather than normalised.
/// `.` and repeated separators are *not* refused: `Path::components` drops them,
/// and [`validated_override_base`] returns that normalized form, so they cannot
/// reach anything downstream in the first place.
pub(crate) fn override_shape_objection(raw: &Path) -> Option<String> {
    use std::path::Component;
    if !raw.is_absolute() {
        return Some(format!("{} is not an absolute path", raw.display()));
    }
    raw.components()
        .any(|c| c == Component::ParentDir)
        .then(|| format!("{} contains a `..` component", raw.display()))
}

/// Walk `raw` from `/` one component at a time, validating **before** resolving,
/// and return the descriptor the walk finished on plus the resolved spelling.
///
/// The ordering is the whole point, and it is what the first cut of this got
/// wrong. That version handed the value to `canonicalize` first and only then
/// walked the *result* with descriptors — so a symlink somebody else had planted
/// at a component was resolved away before its owner was ever looked at, and the
/// checkout (or tmpfs) it pointed to was then walked as a chain of perfectly
/// ordinary victim-owned ancestors and accepted. The sticky bit does not save
/// you there: sticky stops another user *removing or renaming* an entry, so on
/// `/var/tmp` it protects the attacker's pre-planted link from the person it
/// redirects. Accepting a sticky 1777 directory is only sound when the entry
/// found *below* it is judged, which is what this does.
///
/// So, per component:
///
/// - `openat(O_NOFOLLOW | O_DIRECTORY)` — a real directory is judged by `fstat`
///   **on that descriptor**, never by a second lookup of its name, so nothing is
///   adopted on the strength of an earlier `stat`. Ancestors must not be
///   replaceable by another unprivileged user ([`traversal_objection`]); the
///   base, and every component created on the way down to it, must be ours with
///   no group or other bits ([`private_dir_objection`]).
/// - Nothing there — `mkdirat`, which *fails* rather than adopting an entry that
///   appeared in between; `EEXIST` is judged, not trusted
///   ([`create_or_adopt_component`]).
/// - A symlink — inspected without following: only a link owned by root or by us
///   is resolved ([`symlink_hop_objection`]), and only then are its own
///   components pushed onto the front of the walk and traversed through
///   descriptors like any others. macOS's root-owned `/var -> private/var` still
///   works; an attacker-owned link in a sticky directory does not.
///
/// A `..` inside a *link target* is refused rather than resolved. Walking one
/// would mean stepping back above a component this function has already proved
/// safe, and no real system link the harness needs (macOS's `/var` included)
/// contains one.
#[cfg(unix)]
fn walk_to_validated_base(raw: &Path, euid: u32) -> Result<(std::fs::File, PathBuf), String> {
    use std::collections::VecDeque;
    use std::path::Component;

    let root = component_name(std::ffi::OsStr::new("/"))?;
    let mut walked = PathBuf::from("/");
    let mut dir =
        open_dir_nofollow(None, &root).map_err(|e| unopenable_component_message(&walked, &e))?;

    // `override_shape_objection` has already refused `..`, and `components()`
    // drops `.` and repeated separators, so what is left after the leading
    // `RootDir` is nothing but `Normal`.
    let mut pending: VecDeque<std::ffi::OsString> = raw
        .components()
        .skip(1)
        .map(|c| c.as_os_str().to_os_string())
        .collect();
    let mut hops = 0usize;

    while let Some(name) = pending.pop_front() {
        // The base is whatever component the walk ends on — which a symlink
        // expansion can move, so it is read off the queue rather than an index.
        let is_base = pending.is_empty();
        let role = if is_base {
            ChainRole::Ours
        } else {
            ChainRole::Ancestor
        };
        let c_name = component_name(&name)?;
        match open_dir_nofollow(Some(&dir), &c_name) {
            // An ordinary directory.
            Ok(opened) => {
                walked.push(&name);
                if let Some(why) = open_dir_objection(&opened, role, euid) {
                    return Err(format!("{} — {why}", walked.display()));
                }
                dir = opened;
            }
            // Nothing there — the harness makes it, strictly, and everything
            // below it likewise.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                dir = create_or_adopt_component(&dir, &name, &mut walked, euid)?;
            }
            // Something the kernel would not open no-follow. A symlink is the
            // one shape that is not automatically fatal — it is judged, and if
            // it is ours or root's it is expanded onto the walk.
            Err(e) => {
                let probed = walked.join(&name);
                let link = read_link_at(&dir, &c_name)
                    .map_err(|e| format!("cannot stat {}: {e}", probed.display()))?;
                let Some((uid, target)) = link else {
                    return Err(unopenable_component_message(&probed, &e));
                };
                if let Some(why) = symlink_hop_objection(&probed, uid, euid) {
                    return Err(why);
                }
                hops += 1;
                if hops > MAX_SYMLINK_HOPS {
                    return Err(format!(
                        "{} resolves through more than {MAX_SYMLINK_HOPS} symlinks",
                        raw.display(),
                    ));
                }
                if target.components().any(|c| c == Component::ParentDir) {
                    return Err(format!(
                        "{} is a symlink to {}, which contains a `..` component",
                        probed.display(),
                        target.display(),
                    ));
                }
                // An absolute target restarts the walk at `/`; a relative one
                // continues from the directory the link was found in. Either
                // way the target's own components go through this same loop, so
                // a link chain is validated hop by hop.
                if target.is_absolute() {
                    walked = PathBuf::from("/");
                    dir = open_dir_nofollow(None, &root)
                        .map_err(|e| unopenable_component_message(&walked, &e))?;
                }
                for component in target.components().rev() {
                    if let Component::Normal(part) = component {
                        pending.push_front(part.to_os_string());
                    }
                }
                // A link to `/` alone leaves nothing to walk; the root
                // descriptor is already open and is the answer.
                if pending.is_empty() {
                    return Ok((dir, walked));
                }
            }
        }
    }
    Ok((dir, walked))
}

/// Validate `DAD_E2E_TMPDIR` and return the base to use.
///
/// Absolute and traversal-free (checked above), then walked from `/` by
/// [`walk_to_validated_base`] — validating each component before resolving it,
/// with descriptor-relative no-follow opens throughout.
///
/// Two things this deliberately does not claim. The descriptors are dropped when
/// it returns, so what the caller gets is a *validated path*, not a pinned
/// handle: every later use resolves the name again. What makes that safe is the
/// property proved on the way down — every ancestor is owned by us or by root
/// and is not writable by others except under the sticky bit, where only an
/// entry's own owner may rename or remove it, and every symlink among them was
/// owned by us or by root. And the returned path is the resolved one, so a
/// symlink the operator pointed at is followed exactly once, here, and never
/// again downstream.
#[cfg(unix)]
pub(crate) fn validated_override_base(raw: &Path) -> Result<PathBuf, String> {
    if let Some(why) = override_shape_objection(raw) {
        return Err(why);
    }
    let euid = effective_uid();
    let (dir, walked) = walk_to_validated_base(raw, euid)?;
    // The base itself, once the chain is complete — the check that has to hold
    // at the moment of *use*, whether the directory was just created, was
    // adopted, or was already there when the walk started. The loop already
    // judged the final component under `ChainRole::Ours`; re-reading the same
    // descriptor is what makes that true of the value being *returned*, not
    // merely of a component that happened to be last.
    if let Some(why) = open_dir_objection(&dir, ChainRole::Ours, euid) {
        return Err(format!("{} — {why}", walked.display()));
    }
    Ok(walked)
}

/// Whether an entry carries the Windows reparse-point attribute at all.
///
/// Broader on purpose than `FileType::is_symlink`, which on Windows is true only
/// for the two tags `std` classifies as links (`IO_REPARSE_TAG_SYMLINK` and
/// `IO_REPARSE_TAG_MOUNT_POINT`, i.e. junctions). Other tags also redirect —
/// cloud-file placeholders, `AppExecLink`, an app-execution alias — and the
/// harness has no business writing credentials through any of them. The
/// attribute bit itself is reachable from `std` via `MetadataExt`, so this costs
/// no new dependency; the ACL half of the same question is not, and is #163/#164.
#[cfg(windows)]
fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    /// `FILE_ATTRIBUTE_REPARSE_POINT`, spelled out rather than pulled in from
    /// `windows-sys` — one documented constant is not worth a dependency on a
    /// platform whose e2e tier does not run yet.
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Elsewhere there is no such attribute, and `is_symlink` already answers the
/// whole question.
#[cfg(not(windows))]
fn is_reparse_point(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Pure decision half of the by-name walk below: `Some(why)` when an entry with
/// these observed properties must be refused, `None` when it is an ordinary
/// directory the harness may walk through or use.
///
/// Taking the flags rather than a `Metadata` is what makes the reparse-point
/// rule testable at all — that shape only exists on Windows, and the Windows
/// arm cannot be exercised from the Unix host this suite runs on.
pub(crate) fn chain_entry_verdict(
    path: &Path,
    is_symlink: bool,
    is_reparse_point: bool,
    is_dir: bool,
) -> Option<String> {
    if is_symlink {
        return Some(format!("{} is a symlink", path.display()));
    }
    if is_reparse_point {
        return Some(format!("{} is a reparse point", path.display()));
    }
    (!is_dir).then(|| format!("{} is not a directory", path.display()))
}

/// Judge one `symlink_metadata` reading through [`chain_entry_verdict`].
fn chain_entry_verdict_for(path: &Path, meta: &std::fs::Metadata) -> Option<String> {
    chain_entry_verdict(
        path,
        meta.file_type().is_symlink(),
        is_reparse_point(meta),
        meta.is_dir(),
    )
}

/// Filesystem-facing adapter over [`chain_entry_verdict`]: stat `path` and judge
/// what came back. A missing entry is a refusal too — every caller reaches this
/// only for something that is supposed to be there by then.
fn chain_entry_objection(path: &Path) -> Option<String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => chain_entry_verdict_for(path, &meta),
        Err(e) => Some(format!("cannot stat {}: {e}", path.display())),
    }
}

/// Create one component of a by-name chain, or judge what is already there —
/// never adopt it sight unseen.
///
/// `create_dir` rather than `create_dir_all` is the whole point, and it is the
/// portable half of what `mkdirat` does for [`create_or_adopt_component`]: it
/// fails with `AlreadyExists` instead of accepting whatever occupies the name,
/// so an entry another local user planted between the walk and this moment is
/// *looked at* rather than used. Windows reports `ERROR_ALREADY_EXISTS` for a
/// file, a directory, a junction and a symlink alike, so every shape an attacker
/// could leave arrives here and is judged.
pub(crate) fn create_or_refuse_component(path: &Path) -> Result<(), String> {
    match std::fs::create_dir(path) {
        Ok(()) => Ok(()),
        // Somebody got there first — an earlier run, or someone else. Which of
        // those it was is not answerable by name alone; what *is* answerable is
        // whether the entry redirects somewhere, and that is refused.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            chain_entry_objection(path).map_or(Ok(()), Err)
        }
        Err(e) => Err(format!("cannot create {}: {e}", path.display())),
    }
}

/// The by-name equivalent of [`validated_override_base`]'s descriptor walk, for
/// platforms where `std` offers no `openat`.
///
/// Kept free of `cfg` so it compiles — and is unit-tested — on the Unix host
/// this suite actually runs on, even though only the `#[cfg(not(unix))]` arm
/// calls it. The logic is plain `std::fs`, so what a Linux test observes here is
/// what Windows executes; the two Windows-only pieces are the reparse-point
/// attribute (pinned separately through [`chain_entry_verdict`]) and the exact
/// error codes `CreateDirectoryW` returns.
///
/// **What this closes.** Nothing is adopted silently any more: every component,
/// existing or created, is stat'ed with `symlink_metadata` and refused if it is
/// a symlink, a junction, any other reparse point, or not a directory. That is
/// the redirection Greptile's finding names — a pre-planted entry at a missing
/// component aiming the credential-bearing harness tree at storage somebody else
/// chose.
///
/// Unlike the Unix arm, a symlinked **ancestor** is refused rather than resolved
/// — the behaviour this arm already had. Resolving is a concession the Unix side
/// has to make because macOS's own `/var` is a symlink to `/private/var`, so
/// refusing it rejected the platform; Windows has no such component on a healthy
/// machine, and `canonicalize` there returns a `\\?\` verbatim path that would
/// then be the spelling every downstream message and length budget used. Strict
/// is both simpler and safer here.
///
/// **What it does not close, and cannot from `std`.** Three things, stated
/// plainly rather than implied:
///
/// 1. The judgement is a **second lookup of the name**, not an `fstat` of the
///    descriptor the entry was opened with. Between the `AlreadyExists` and the
///    `symlink_metadata` — and again between that and every later use — the name
///    can be swapped. The window is narrowed, not removed.
/// 2. There is **no ownership check**. A plain directory another local user
///    planted at a missing component is still adopted, because Windows ACLs are
///    not reachable from `std` and there is no `uid` to compare. Redirection is
///    refused; a co-located directory owned by somebody else is not detected.
/// 3. Directories are created with **inherited ACLs**, not the 0700 equivalent
///    `mkdir(2)` gives the Unix arm, so a permissive parent stays permissive.
///
/// All three are the ACL-and-handle work tracked by #163/#164. Deliberately not
/// fixed here with `windows-sys`: that is a real dependency decision for a
/// platform whose L2 tier does not run yet.
pub(crate) fn override_base_by_name(raw: &Path) -> Result<PathBuf, String> {
    if let Some(why) = override_shape_objection(raw) {
        return Err(why);
    }
    // Normalized, so nothing downstream — the socket-length budget included —
    // sees a spelling the filesystem does not.
    let normalized: PathBuf = raw.components().collect();
    let mut walked = PathBuf::new();
    for component in normalized.components() {
        walked.push(component);
        // The anchor — `/`, a drive root, a UNC share — is not something the
        // harness can create or could meaningfully judge, and `CreateDirectoryW`
        // on a drive root reports access denied rather than "already exists", so
        // trying would fail every Windows path. `components()` yields these
        // first and nothing but `Normal` after, so the skip is exact.
        if !matches!(component, std::path::Component::Normal(_)) {
            continue;
        }
        let existing = match std::fs::symlink_metadata(&walked) {
            Ok(meta) => Some(meta),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("cannot stat {}: {e}", walked.display())),
        };
        match existing {
            // Already there: judged, never created over. Attempting a create on
            // every existing ancestor would buy nothing and would make the walk
            // depend on which of `EEXIST` and `EROFS`/`EACCES` a filesystem
            // reports first.
            Some(meta) => {
                if let Some(why) = chain_entry_verdict_for(&walked, &meta) {
                    return Err(why);
                }
            }
            // Missing, so the harness makes it — and refuses to adopt whatever
            // may have appeared between that stat and this create.
            None => create_or_refuse_component(&walked)?,
        }
    }
    // And the base itself, once the chain is complete — the check that has to
    // hold at the moment of *use*, whether the directory was just created or was
    // already there when the walk started.
    if let Some(why) = chain_entry_objection(&normalized) {
        return Err(why);
    }
    Ok(normalized)
}

/// Windows has neither POSIX ownership nor mode bits to judge a candidate by,
/// and no `openat`-shaped API reachable from `std`, so the value gets the shape
/// check and then the by-name walk above: created one component at a time, and
/// refused rather than adopted where something is already there. See
/// [`override_base_by_name`] for exactly what that does and does not buy; the
/// ACL-based equivalent of the Unix walk is #163/#164.
#[cfg(not(unix))]
pub(crate) fn validated_override_base(raw: &Path) -> Result<PathBuf, String> {
    override_base_by_name(raw)
}

/// Why the private `/var/tmp` parent could not be used — and, the load-bearing
/// part, whether that is survivable.
///
/// Refusing a suspect directory is right, but *silently* dropping to
/// `std::env::temp_dir()` afterwards is not: it converts a security refusal
/// into the capacity problem the whole ladder exists to avoid, announced only
/// by a stderr warning nextest interleaves across thousands of processes. The
/// operator then gets issue #322's original symptom — a wall of misleading
/// failures — with nothing pointing at the cause.
#[derive(Debug)]
pub(crate) enum PrivateParentProblem {
    /// An ordinary environment difference: no `/var/tmp` rung at all (non-Unix),
    /// no `/var/tmp` on this machine, or a parent that genuinely could not be
    /// created with *nothing* sitting at the path. Warn and fall through.
    Unavailable(String),
    /// The parent is there and cannot be trusted — a symlink, not a directory,
    /// foreign-owned, or carrying group/other bits. Carries the ready-made
    /// fatal message; the harness stops instead of falling through.
    Refused(String),
}

impl std::fmt::Display for PrivateParentProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(why) | Self::Refused(why) => f.write_str(why),
        }
    }
}

/// The hard-failure message for a private parent that exists but cannot be
/// trusted. Pure and separate from the stat, so its wording can be asserted on
/// without manufacturing a foreign-owned directory — which needs privileges the
/// test process does not have.
///
/// Framed like [`insufficient_temp_space_message`] and for the same reason: by
/// the time a wrong temp base surfaces in assertions it is indistinguishable
/// from a product regression, so the message has to say what it is before it
/// says anything else.
#[cfg(unix)]
fn refused_private_parent_message(path: &Path, observed: &str, euid: u32) -> String {
    let path = path.display();
    format!(
        "HARNESS PRE-FLIGHT FAILURE — this is the test harness refusing to start, \
         NOT a product regression.\n\n\
         {path} exists and is {observed}; the harness requires a real directory \
         owned by uid {euid} with mode 0o700 (no group or other bits).\n\n\
         No test has run. That directory is the parent every harness temp dir is \
         created under, and it is verified rather than repaired — chown'ing or \
         chmod'ing a directory in world-writable {SHARED_VAR_TMP} that may not be \
         yours is exactly what this check exists to prevent. The harness stops here \
         rather than falling back to the system temp dir (`TMPDIR`, else `/tmp`), \
         because that fallback is commonly a RAM-backed tmpfs and would turn this \
         refusal straight back into issue #322 — dozens of unrelated-looking \
         assertion failures with nothing pointing at the filesystem.\n\n\
         Look at it, and if it is not something you care about, remove it:\n\n    \
         ls -ld {path}\n    rm -rf {path}\n\n\
         If you cannot remove it, set {TEMP_BASE_ENV} to a short, absolute, \
         disk-backed directory you own and the harness will use that instead.",
    )
}

/// Pure decision half of the private-parent check, mirroring
/// [`temp_space_verdict`]: `Some(message)` when a parent with these stat fields
/// must be refused outright, `None` when it is exactly what the harness needs.
///
/// Taking the fields rather than a `Metadata` is what makes the foreign-owned
/// case testable at all — `chown` is privileged, so that shape cannot be built
/// on disk by a test.
#[cfg(unix)]
pub(crate) fn private_parent_verdict(
    path: &Path,
    is_symlink: bool,
    is_dir: bool,
    uid: u32,
    mode: u32,
    euid: u32,
) -> Option<String> {
    let observed = if is_symlink {
        "a symlink".to_string()
    } else if !is_dir {
        "not a directory".to_string()
    } else if private_dir_objection(uid, mode, euid).is_some() {
        format!("a directory owned by uid {uid} with mode 0o{mode:o}")
    } else {
        return None;
    };
    Some(refused_private_parent_message(path, &observed, euid))
}

/// Filesystem-facing adapter over [`private_parent_verdict`]: judge one
/// `symlink_metadata` reading of `path`.
#[cfg(unix)]
fn private_parent_verdict_for(path: &Path, meta: &std::fs::Metadata, euid: u32) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::fs::PermissionsExt;
    private_parent_verdict(
        path,
        meta.file_type().is_symlink(),
        meta.is_dir(),
        meta.uid(),
        meta.permissions().mode() & 0o7777,
        euid,
    )
}

/// The private, UID-scoped parent inside `shared`, created if absent and
/// verified if not. `shared` and `euid` are parameters purely so the tests can
/// drive every outcome against a scratch directory instead of the real
/// `/var/tmp`; [`private_temp_parent`] is the one production caller.
///
/// Adopting an existing directory is the dangerous case — `/var/tmp` is mode
/// 1777, so another user can own a plausibly-named directory there. It is
/// verified rather than repaired: a directory that is not ours is left exactly
/// as it is, and refusing it is `Refused`, not a fall-through.
#[cfg(unix)]
pub(crate) fn private_temp_parent_in(
    shared: &Path,
    euid: u32,
) -> Result<PathBuf, PrivateParentProblem> {
    if !shared.is_dir() {
        return Err(PrivateParentProblem::Unavailable(format!(
            "{} is not a directory",
            shared.display()
        )));
    }
    let parent = shared.join(private_parent_name(euid));
    if let Err(e) = create_dir_private(&parent) {
        // Classified by what is actually at the path: an entry the harness will
        // not touch is a refusal, nothing at all is an ordinary environment
        // problem (a read-only or full filesystem).
        let refusal = std::fs::symlink_metadata(&parent)
            .ok()
            .and_then(|meta| private_parent_verdict_for(&parent, &meta, euid));
        return Err(match refusal {
            Some(message) => PrivateParentProblem::Refused(message),
            None => PrivateParentProblem::Unavailable(format!(
                "cannot create {}: {e}",
                parent.display()
            )),
        });
    }
    // `symlink_metadata`: a symlink planted at this name would otherwise be
    // followed by both the creation above (which succeeds when the target is a
    // directory) and everything after it.
    let meta = match std::fs::symlink_metadata(&parent) {
        Ok(meta) => meta,
        Err(e) => {
            return Err(PrivateParentProblem::Unavailable(format!(
                "cannot stat {}: {e}",
                parent.display()
            )));
        }
    };
    match private_parent_verdict_for(&parent, &meta, euid) {
        Some(message) => Err(PrivateParentProblem::Refused(message)),
        None => Ok(parent),
    }
}

/// The private, UID-scoped parent inside `/var/tmp` for this process.
#[cfg(unix)]
pub(crate) fn private_temp_parent() -> Result<PathBuf, PrivateParentProblem> {
    private_temp_parent_in(Path::new(SHARED_VAR_TMP), effective_uid())
}

/// Windows has no `/var/tmp` and no POSIX mode bits to scope one with, so the
/// system temp dir is the only rung. That is an absence, never a refusal. The
/// ACL-based equivalent is #163/#164.
#[cfg(not(unix))]
pub(crate) fn private_temp_parent() -> Result<PathBuf, PrivateParentProblem> {
    Err(PrivateParentProblem::Unavailable(format!(
        "{SHARED_VAR_TMP} private parents are Unix-only (Windows ACL hardening \
         is tracked by #163/#164)"
    )))
}

/// The hard-failure message for a `DAD_E2E_TMPDIR` that cannot be honoured.
///
/// Fatal for the same reason a refused private parent is, only more so: the
/// operator *stated* where the harness temp dirs must go, so quietly putting
/// them somewhere else — typically the RAM-backed system temp dir — is both a
/// wrong answer and an unasked-for one. Every rejection reaches here, including
/// "could not be created": there is no reading of an explicit value under which
/// ignoring it is the helpful thing to do.
pub(crate) fn refused_override_message(raw: &Path, why: &str) -> String {
    format!(
        "HARNESS PRE-FLIGHT FAILURE — this is the test harness refusing to start, \
         NOT a product regression.\n\n\
         {TEMP_BASE_ENV}={} cannot be used: {why}.\n\n\
         No test has run. Setting {TEMP_BASE_ENV} states where every harness temp \
         dir must go, so a value that cannot be honoured is refused outright rather \
         than ignored: falling through would silently place them somewhere you did \
         not ask for — usually the system temp dir, which is commonly a RAM-backed \
         tmpfs and is exactly what issue #322 is about.\n\n\
         Point {TEMP_BASE_ENV} at a short, absolute, disk-backed directory you own \
         with no `..`, no component another unprivileged user could replace, and \
         no group or other permission bits on the directory itself (`chmod 700` — \
         the same bar the default parent has to meet, since this is where the \
         harness seeds real agent credentials) — or unset it to use the default \
         {SHARED_VAR_TMP}/dad-e2e-<uid>.",
        raw.display(),
    )
}

/// Resolve the temp base from the live environment. See [`choose_temp_base`]
/// for the precedence; this half does the validating and the creating, and is
/// where the two non-survivable outcomes stop the process.
pub(crate) fn harness_temp_base() -> TempBaseChoice {
    let mut warnings = Vec::new();
    let env_override = std::env::var_os(TEMP_BASE_ENV)
        .filter(|v| !v.is_empty())
        .map(|raw| {
            let raw = PathBuf::from(raw);
            validated_override_base(&raw)
                .unwrap_or_else(|why| panic!("{}", refused_override_message(&raw, &why)))
        });
    // Only attempted when it is actually going to be used: an explicit override
    // should not leave a directory behind in `/var/tmp` that nothing writes to.
    let private_parent = match env_override {
        Some(_) => None,
        None => match private_temp_parent() {
            Ok(parent) => Some(parent),
            Err(PrivateParentProblem::Unavailable(why)) => {
                warnings.push(why);
                None
            }
            Err(PrivateParentProblem::Refused(message)) => panic!("{message}"),
        },
    };
    let mut choice = choose_temp_base(
        env_override.as_deref(),
        private_parent.as_deref(),
        &std::env::temp_dir(),
    );
    warnings.append(&mut choice.warnings);
    choice.warnings = warnings;
    choice
}

/// Free space the e2e tier wants on the temp filesystem before it starts, in
/// MB. Peak demand is what matters, not per-test demand: one seeded HOME was
/// measured at 263-284 MB and nextest runs one process per core, so eight
/// concurrent tests already want ~2.2 GB and the roots a killed run leaves
/// behind are still occupying the same filesystem. 2 GB is deliberately below
/// true peak — it is a "this run is doomed" floor, not a capacity guarantee,
/// and set high enough to catch the exhausted-tmpfs case that produced a
/// 103-test red wall while staying under what a modest CI runner offers.
/// Override with `DAD_E2E_MIN_FREE_MB`; `0` disables the check.
#[cfg(unix)]
const E2E_MIN_FREE_MB: u64 = 2048;

/// Escape hatch for the pre-flight threshold; `0` disables the check entirely.
#[cfg(unix)]
pub(crate) const MIN_FREE_ENV: &str = "DAD_E2E_MIN_FREE_MB";

/// Space available to this user on the filesystem holding `path`.
#[cfg(unix)]
pub(crate) fn free_bytes(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `c_path` is a valid NUL-terminated path and `st` is a
    // correctly-sized, zeroed `statvfs` that the call fills in.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut st) } != 0 {
        return None;
    }
    // `f_bavail` (not `f_bfree`) is what an unprivileged process can actually use.
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

/// The explicit fail-fast message, kept separate from the `statvfs` call so it
/// can be asserted on without depending on the machine's actual free space.
///
/// It leads with "harness pre-flight" on purpose: the whole reason this check
/// exists is that an exhausted temp filesystem is indistinguishable from a
/// product regression by the time the assertions fail.
#[cfg(unix)]
pub(crate) fn insufficient_temp_space_message(free_mb: u64, need_mb: u64, path: &Path) -> String {
    format!(
        "HARNESS PRE-FLIGHT FAILURE — this is the test harness refusing to start, \
         NOT a product regression.\n\n\
         e2e needs ~{need_mb} MB free in {}; found {free_mb} MB.\n\n\
         No test has run. The harness stopped here because it cannot create its \
         per-test temp dirs, and an exhausted temp filesystem does not surface as \
         an out-of-space error — it surfaces as dozens of unrelated-looking \
         assertion failures (agents never becoming input-ready, `git init` \
         failing, daemons never booting), which is exactly the misleading red wall \
         this check exists to prevent.\n\n\
         Interrupted runs leave their temp roots behind — nextest SIGKILLs a test \
         that trips `slow-timeout terminate-after`, and a killed process never runs \
         its cleanup. Reclaim them with:\n\n    \
         cargo xtask clean-e2e-tmp --apply\n\n\
         That reaps the STANDARD roots only. The path above is a standard root \
         unless you set {TEMP_BASE_ENV}, in which case name it explicitly:\n\n    \
         cargo xtask clean-e2e-tmp --root {} --apply\n\n\
         Set {MIN_FREE_ENV} to change this threshold, or 0 to disable it; set \
         {TEMP_BASE_ENV} to put the harness temp dirs on a different filesystem.",
        path.display(),
        path.display(),
    )
}

/// Pure decision half of the pre-flight, separated from the `statvfs` call so
/// it can be unit-tested with injected numbers instead of a real full disk.
///
/// `None` — meaning "no objection" — when there is room, when the check is
/// disabled (`need_mb == 0`), or when free space could not be determined
/// (`free_mb == None`). That last case is deliberate: a filesystem `statvfs`
/// cannot answer for must never become a failure source of its own.
#[cfg(unix)]
pub(crate) fn temp_space_verdict(
    free_mb: Option<u64>,
    need_mb: u64,
    path: &Path,
) -> Option<String> {
    if need_mb == 0 {
        return None;
    }
    let free_mb = free_mb?;
    (free_mb < need_mb).then(|| insufficient_temp_space_message(free_mb, need_mb, path))
}

/// The configured threshold in MB, from `DAD_E2E_MIN_FREE_MB` or the default.
/// An unparseable value falls back to the default rather than failing.
#[cfg(unix)]
pub(crate) fn min_free_mb() -> u64 {
    std::env::var(MIN_FREE_ENV)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(E2E_MIN_FREE_MB)
}

/// Fail-fast pre-flight: `Some(message)` when the temp filesystem is too full
/// for the e2e tier to run meaningfully. One `statvfs` per test process, and
/// none at all when the check is switched off.
#[cfg(unix)]
pub(crate) fn temp_space_problem(path: &Path) -> Option<String> {
    let need_mb = min_free_mb();
    if need_mb == 0 {
        return None;
    }
    temp_space_verdict(free_bytes(path).map(|b| b / (1024 * 1024)), need_mb, path)
}

/// Per-process root owning every temp dir this test process creates.
/// The agent-config containment contract (PRD #1487) for an environment the
/// harness builds from scratch: the marker, and as owned roots this process's
/// harness root plus the places tests make scratch directories
/// (`config_write_guard::default_test_roots`). A process the test runner starts
/// is armed without this; a child started with `env_clear` is not, which is why
/// every such environment here carries it.
#[allow(dead_code)]
pub fn config_containment_env() -> [(&'static str, String); 2] {
    let roots = std::env::join_paths(
        std::iter::once(harness_temp_root().to_path_buf())
            .chain(dot_agent_deck::config_write_guard::default_test_roots()),
    )
    .expect("containment roots join as a PATH-style list");
    [
        (
            dot_agent_deck::config_write_guard::MARKER_ENV,
            "1".to_string(),
        ),
        (
            dot_agent_deck::config_write_guard::ROOT_ENV,
            roots.to_string_lossy().into_owned(),
        ),
    ]
}

/// The umask every harness process runs under (PRD #1666 part 3, act28):
/// group and others lose write, so the modes the harness's directories get
/// don't depend on the developer's umask.
#[cfg(unix)]
const HARNESS_UMASK: libc::mode_t = 0o022;

/// Sets the process umask to [`HARNESS_UMASK`], once per test process, from
/// [`harness_temp_root`]'s initialisation.
///
/// The composer probe's path rule (`src/composer_probe/path_rule.rs`) refuses
/// an export whose directories are group- or other-writable, and the harness
/// puts the agent's `TMPDIR`, `CODEX_HOME` and their parents under the
/// per-test HOME. Under a developer's `umask 0002` those directories, the
/// HOME included, were created `0775`, the path rule refused them, and 25
/// lane-1 tests in `e2e_probe_delivery` and `e2e_live_segments` failed
/// locally while passing in CI for the same tree. Pinning the umask
/// covers the directories the harness makes and those its daemon's children
/// (Python and Rust stand-ins) make, which a mode given at each of the
/// harness's own calls would not reach.
///
/// It runs once, so a test that sets another umask after its first harness
/// call keeps it. (`tests/context_publish.rs` sets and restores its own, but
/// it doesn't link this harness, so the pin doesn't reach it.)
///
/// What the pin also hides: the editor helper's own root falls back from
/// `<state_dir>/editor` to `$XDG_RUNTIME_DIR` when an ancestor of the state
/// root is group-writable (`src/composer_probe/instance.rs`), and the
/// harness's state roots, under its default temp base, no longer are, so
/// lane 2 doesn't exercise that fallback; lane 1 does
/// (`tests/e2e_editor_installation.rs`).
#[cfg(unix)]
fn pin_harness_umask() {
    // SAFETY: `umask(2)` swaps a per-process value and cannot fail. nextest
    // runs one process per test, and this runs inside a `OnceLock`
    // initialisation before the harness creates its temp root.
    unsafe {
        libc::umask(HARNESS_UMASK);
    }
}

pub fn harness_temp_root() -> &'static Path {
    HARNESS_TEMP_ROOT
        .get_or_init(|| {
            // Issue #2083: the choke point nearly every harness test passes
            // through, so a binary that names this crate without `link!` fails
            // here, before it can spawn anything.
            assert_linked_before_main();
            // Issue #2132: a `DAD_AGENT_BIN` the constructor refused fails here,
            // before the test runs an agent `PATH` order chose instead.
            assert_agent_bin_pin_usable();
            // Issue #701: this is the choke point every harness temp dir passes
            // through, including headless tests that never obtain a grid, so it
            // is where the panic hook — and with it the load baseline — gets
            // installed for them. Idempotent; a no-op when already installed.
            install_credential_redaction();
            // Before the first directory the harness makes, so that it, the
            // daemons it spawns and their stand-ins create everything at the
            // same modes whatever the developer's umask is.
            #[cfg(unix)]
            pin_harness_umask();
            let choice = harness_temp_base();
            for warning in &choice.warnings {
                eprintln!("[harness] WARNING: {warning}");
            }
            let base = choice.path;
            // Created before anything measures it: `std::env::temp_dir()`
            // reports `TMPDIR` without creating it, so a base that is not there
            // has to self-heal rather than fail every test on a missing
            // directory. Doing it first also gives the space probe below a real
            // directory to `statvfs` — on a path that does not exist the call
            // fails and the check silently no-ops. Owner-only, one component at
            // a time; a no-op when the base already exists.
            create_dir_private(&base)
                .unwrap_or_else(|e| panic!("create harness temp base {}: {e}", base.display()));
            // Checked here because this is the one choke point every harness
            // temp dir passes through, so no test can start doing real work
            // against an exhausted filesystem without first seeing why. It runs
            // against whatever base was actually chosen above, not a hardcoded
            // `/tmp`, and exactly once per test process.
            #[cfg(all(unix, feature = "e2e"))]
            if let Some(msg) = temp_space_problem(&base) {
                panic!("{msg}");
            }
            let prefix = format!("dad-tests-{}-", std::process::id());
            // 0o700 asked for at creation rather than chmod'ed afterwards. The
            // base can be shared (`std::env::temp_dir()` on the last rung), and
            // a root that is briefly 0o755 there is long enough for a local user
            // to enter it and plant fixed descendants — `daemon-lock`, a
            // pre-made socket path — that make later tests fail in ways nobody
            // would think to blame on the filesystem. Same pattern as the
            // per-test dir in `TuiDeck::try_launch_inner`.
            let root = {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    tempfile::Builder::new()
                        .prefix(&prefix)
                        .permissions(std::fs::Permissions::from_mode(0o700))
                        .tempdir_in(&base)
                }
                #[cfg(not(unix))]
                {
                    tempfile::Builder::new().prefix(&prefix).tempdir_in(&base)
                }
            }
            .unwrap_or_else(|e| panic!("create harness temp root in {}: {e}", base.display()))
            .keep();
            // Verified, not assumed: a future tempfile API rename would
            // otherwise silently drop the permission application and leave the
            // window above open again.
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                use std::os::unix::fs::PermissionsExt;
                let meta = std::fs::symlink_metadata(&root).expect("stat harness temp root");
                let mode = meta.permissions().mode() & 0o7777;
                if let Some(why) = private_dir_objection(meta.uid(), mode, effective_uid()) {
                    panic!("harness temp root {} is {why}", root.display());
                }
            }
            register_temp_root_cleanup();
            // Issue #322, defence in depth: point the `tempfile` crate's DEFAULT
            // temp dir at the root, so an allocation the suite does not make
            // itself — a dependency's, or a call site that slips past
            // `linkage-check` rule 8 — lands inside it too.
            //
            // This is NOT what contains the suite's own allocations, and
            // believing it was is what the late audit caught. The override is
            // installed at the end of this lazy initialiser, so it is in force
            // only from the first moment something asks the harness for a
            // directory; a bare `harness_tempdir()` running before that is the
            // process's first allocation and goes to the OS temp dir. Containment
            // is the job of `common::harness_tempdir()`, which initialises the
            // root before it allocates and is therefore ordering-independent.
            //
            // It is tempfile's own process-global override, NOT `TMPDIR`: no
            // `set_var`, so nothing here is racy against other threads, and
            // spawned agent subprocesses keep resolving temp the way the OS tells
            // them to.
            //
            // `Err` means someone else already set the override, which no code in
            // this repo does — so the root this initialiser just created and
            // registered for cleanup is NOT where stray allocations will go, and
            // the invariant this whole block exists to establish is broken.
            // Discarding that (`let _ =`) hid exactly the kind of ordering bug
            // above, so it fails loudly instead.
            tempfile::env::override_temp_dir(&root).unwrap_or_else(|e| {
                panic!(
                    "tempfile's process-global temp-dir override was already set \
                     when the harness tried to point it at {}: {e:?}. Nothing in \
                     this repo sets it, so stray allocations are landing \
                     somewhere this harness does not own and will not clean up.",
                    root.display(),
                )
            });
            root
        })
        .as_path()
}

/// Register the process-exit hook that removes [`harness_temp_root`].
#[cfg(unix)]
fn register_temp_root_cleanup() {
    extern "C" fn cleanup() {
        let Some(root) = HARNESS_TEMP_ROOT.get() else {
            return;
        };
        // Retried: a daemon or agent this test spawned can outlive the test
        // body by a moment and keep writing into the tree, so the first sweep
        // can lose a race and fail with ENOTEMPTY. Retrying costs nothing on
        // the overwhelmingly common first-try success.
        let mut last_err = None;
        for _ in 0..3 {
            match std::fs::remove_dir_all(root) {
                Ok(()) => return,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                Err(e) => last_err = Some(e),
            }
        }
        // Deliberately loud. Swallowing this is what let the original leak run
        // for eight days unnoticed; a warning here names the directory that is
        // about to be left behind and how to reclaim it.
        if let Some(e) = last_err {
            eprintln!(
                "[harness] WARNING: could not remove temp root {} ({e}). \
                 Reclaim with `cargo xtask clean-e2e-tmp --apply`.",
                root.display(),
            );
        }
    }
    // SAFETY: `atexit` takes an `extern "C" fn()`. `cleanup` only reads an
    // already-initialised `OnceLock` and calls `remove_dir_all`, discarding the
    // result — neither unwinds, so no panic can cross the FFI boundary.
    unsafe {
        libc::atexit(cleanup);
    }
}

/// No-op on Windows: there is no `atexit` binding in scope there, and the L2
/// suite that produces these leftovers is Unix-gated. A Windows run leaks its
/// root until the reaper is invoked.
#[cfg(not(unix))]
fn register_temp_root_cleanup() {}

// ---------------------------------------------------------------------------
// PRD #127 Phase 1 — headless `daemon serve` harness
// ---------------------------------------------------------------------------
//
// The scheduler lives in the daemon, not the TUI, so its L2 tests drive the
// real `dot-agent-deck daemon serve` process directly (no PTY / vt100 grid —
// there is no TUI surface to render) and observe it through three channels:
//   - OS process liveness (`try_wait`) for the idle-shutdown carve-out;
//   - the attach socket's `AttachRequest`/`AttachResponse` control protocol
//     for `ReloadSchedules`;
//   - the `dot-agent-deck schedule …` CLI subprocess for the writer + reload
//     trigger.
//
// All sleeping / polling lives in these helpers (in `common`, NOT in an
// `e2e_*.rs` body) so linkage-check Decision 21 (no raw sleeps / fixed-count
// polling in e2e test bodies) is satisfied by construction.

/// A spawned headless `dot-agent-deck daemon serve` process plus the per-test
/// tempdir paths it was pointed at. Drop kills the child so a hung daemon
/// never leaks past the test.
#[cfg(unix)]
#[allow(dead_code)]
pub struct DaemonProc {
    child: std::process::Child,
    /// Hook-ingestion socket (`DOT_AGENT_DECK_SOCKET`).
    pub hook_socket: PathBuf,
    /// Streaming attach / control socket (`DOT_AGENT_DECK_ATTACH_SOCKET`).
    pub attach_socket: PathBuf,
    /// Global schedules config (`DOT_AGENT_DECK_SCHEDULES`); the writer's
    /// fixed target regardless of cwd.
    pub schedules_path: PathBuf,
    /// Per-test HOME.
    pub home: PathBuf,
    /// Env the daemon was launched with, replayed onto every `schedule` CLI
    /// subprocess so the CLI and daemon share sockets + the schedules path.
    env: Vec<(String, String)>,
    /// Captured daemon stderr (the `StderrNotifier` failure-surfacing seam
    /// writes here via `eprintln!`).
    stderr_path: PathBuf,
    _tempdir: tempfile::TempDir,
}

#[cfg(unix)]
#[allow(dead_code)]
impl Drop for DaemonProc {
    fn drop(&mut self) {
        // The daemon was spawned in its own process group (pgid == its pid),
        // so a negative-pid SIGKILL reaps the whole tree — the daemon and any
        // agents it spawned — in one shot. Best-effort; ignore ESRCH/EPERM.
        let pid = self.child.id();
        // SAFETY: kill(2) with a negative pid signals the process group;
        // SIGKILL has no failure mode beyond ESRCH/EPERM, which we ignore.
        unsafe {
            libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Issue #692: the captured stderr is where the scheduler reports WHY a
        // dispatch failed, and it lives in `_tempdir`, which is removed right
        // after this. On a failing test, echo its tail so the reason survives
        // into nextest's output (and CI's JUnit report) instead of going with
        // the tempdir.
        if std::thread::panicking()
            && let Ok(bytes) = std::fs::read(&self.stderr_path)
        {
            let redacted = redact_credentials_for_output(&String::from_utf8_lossy(&bytes));
            eprint_daemon_log_tail(
                redacted.as_bytes(),
                "the file itself is removed with the test's tempdir",
            );
        }
    }
}

/// Spawn `dot-agent-deck daemon serve` headlessly against an isolated tempdir.
///
/// `initial_schedules_toml` seeds the global `schedules.toml` (None = no file,
/// i.e. an empty schedule set). `idle_shutdown_secs` is passed verbatim as
/// `DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS` ("0" disables idle shutdown; a small
/// number arms a fast idle window for the carve-out test). Blocks until the
/// attach socket appears so callers can immediately drive the control protocol.
#[cfg(unix)]
#[allow(dead_code)]
pub fn spawn_daemon_serve(
    initial_schedules_toml: Option<&str>,
    idle_shutdown_secs: &str,
) -> DaemonProc {
    spawn_daemon_serve_with_env(initial_schedules_toml, idle_shutdown_secs, &[])
}

/// Like [`spawn_daemon_serve`] but layers `extra_env` onto the daemon's
/// environment (and onto every `schedule` CLI subprocess). Used by the spawn
/// tests to pin `SHELL` for the `$SHELL`-fallback case.
#[cfg(unix)]
#[allow(dead_code)]
pub fn spawn_daemon_serve_with_env(
    initial_schedules_toml: Option<&str>,
    idle_shutdown_secs: &str,
    extra_env: &[(&str, &str)],
) -> DaemonProc {
    spawn_daemon_serve_inner(
        initial_schedules_toml,
        idle_shutdown_secs,
        extra_env,
        &[],
        true,
    )
}

/// PRD #2662: [`spawn_daemon_serve_with_env`] for a deck installed in a
/// cluster, `daemon serve --cluster`. `extra_env` names the directory that
/// stands in for its pod's mounts.
#[cfg(unix)]
#[allow(dead_code)]
pub fn spawn_cluster_daemon_serve(extra_env: &[(&str, &str)]) -> DaemonProc {
    spawn_daemon_serve_inner(None, "0", extra_env, &["--cluster"], true)
}

/// PRD #1885: [`spawn_daemon_serve_with_env`] WITHOUT its default
/// pre-approval of each schedule's `working_dir`, so the projects start
/// unapproved — for the `config-trust/*` tests, whose subject is the gate.
#[cfg(unix)]
#[allow(dead_code)]
pub fn spawn_daemon_serve_untrusted(
    initial_schedules_toml: Option<&str>,
    idle_shutdown_secs: &str,
    extra_env: &[(&str, &str)],
) -> DaemonProc {
    spawn_daemon_serve_inner(
        initial_schedules_toml,
        idle_shutdown_secs,
        extra_env,
        &[],
        false,
    )
}

/// The `working_dir` of every `[[scheduled_tasks]]` in `toml` that holds a
/// project config: what [`spawn_daemon_serve_with_env`] pre-approves.
#[cfg(unix)]
fn schedule_project_dirs(toml: &str) -> Vec<PathBuf> {
    let Ok(parsed) = toml::from_str::<toml::Value>(toml) else {
        return Vec::new();
    };
    parsed
        .get("scheduled_tasks")
        .and_then(|tasks| tasks.as_array())
        .into_iter()
        .flatten()
        .filter_map(|task| task.get("working_dir")?.as_str().map(PathBuf::from))
        .filter(|dir| dir.join(".dot-agent-deck.toml").is_file())
        .collect()
}

#[cfg(unix)]
fn spawn_daemon_serve_inner(
    initial_schedules_toml: Option<&str>,
    idle_shutdown_secs: &str,
    extra_env: &[(&str, &str)],
    serve_args: &[&str],
    preapprove: bool,
) -> DaemonProc {
    let tempdir = race_safe_tempdir();
    let work = tempdir.path().to_path_buf();
    let home = work.join("home");
    std::fs::create_dir_all(&home).expect("create per-test HOME");
    // PRD #1666: the daemon runs as the contained link, like `TuiDeck`'s deck,
    // because it is the process that spells its own path into agent text.
    let bin = contained_deck_binary();
    // PRD #381: same durable-path seeding as `TuiDeck` — a `daemon serve` spawns
    // wrapped agents, and `wrap` runs the Codex hook installer.
    seed_durable_binary(&home, bin);
    let state_dir = work.join("state");
    let mut hook_socket = work.join("hook.sock");
    let mut attach_socket = work.join("attach.sock");
    let schedules_path = work.join("schedules.toml");
    // Create the doorbell seam before socket binding can temporarily mask
    // the owner's directory search bit with the daemon's process-wide umask.
    if let Some((_, name)) = extra_env
        .iter()
        .rev()
        .find(|(key, _)| *key == "DOT_AGENT_DECK_TEST_DOORBELL_PAUSE_DIR")
    {
        use std::os::unix::fs::PermissionsExt;
        let name = Path::new(name);
        assert!(
            name.components().count() == 1
                && matches!(
                    name.components().next(),
                    Some(std::path::Component::Normal(_))
                ),
            "doorbell seam must be a directory directly under fixture HOME"
        );
        let controls = home.join(name);
        std::fs::create_dir(&controls).expect("create doorbell controls before daemon startup");
        std::fs::set_permissions(&controls, std::fs::Permissions::from_mode(0o700))
            .expect("make doorbell controls searchable by fixture owner");
    }
    if let Some(toml) = initial_schedules_toml {
        std::fs::write(&schedules_path, toml).expect("seed schedules.toml");
    }

    let mut env: Vec<(String, String)> = Vec::new();
    if let Ok(p) = std::env::var("PATH") {
        env.push(("PATH".into(), p));
    }
    env.push(("HOME".into(), home.to_string_lossy().into_owned()));
    env.push(("TERM".into(), "xterm-256color".into()));
    env.push((
        "DOT_AGENT_DECK_SOCKET".into(),
        hook_socket.to_string_lossy().into_owned(),
    ));
    env.push((
        "DOT_AGENT_DECK_ATTACH_SOCKET".into(),
        attach_socket.to_string_lossy().into_owned(),
    ));
    env.push((
        "DOT_AGENT_DECK_STATE_DIR".into(),
        state_dir.to_string_lossy().into_owned(),
    ));
    env.push((
        "DOT_AGENT_DECK_SCHEDULES".into(),
        schedules_path.to_string_lossy().into_owned(),
    ));
    env.push((
        "DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS".into(),
        idle_shutdown_secs.to_string(),
    ));
    // Leaked-daemon safety net. DaemonProc spawns `daemon serve` as a
    // NON-detached child (its parent is this test process), so the orphan
    // watchdog fires correctly when the test dies without running `Drop`
    // (SIGKILL / panic-abort / nextest timeout / Ctrl-C) — the daemon
    // gracefully self-exits instead of leaking to PID 1. The max-lifetime cap
    // is a belt-and-suspenders backstop for anything the watchdog misses.
    // `IDLE_SHUTDOWN_SECS` is left as the caller passed it (tests rely on `0`
    // for determinism). These vars are inert for the short-lived `schedule`
    // CLI subprocesses that also replay this env — only `daemon serve` reads
    // them.
    env.push(("DOT_AGENT_DECK_EXIT_WHEN_ORPHANED".into(), "1".into()));
    env.push(("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS".into(), "300".into()));
    // PRD #1487: the agent-config containment contract, as `TuiDeck` pins it.
    for (k, v) in config_containment_env() {
        env.push((k.into(), v));
    }
    for (k, v) in extra_env {
        match *k {
            "DOT_AGENT_DECK_SOCKET" => hook_socket = PathBuf::from(v),
            "DOT_AGENT_DECK_ATTACH_SOCKET" => attach_socket = PathBuf::from(v),
            _ => {}
        }
        env.push(((*k).to_string(), (*v).to_string()));
    }
    // After `extra_env`, which may name cargo's build directory itself: the
    // last `PATH` wins, as it would on the command, and goes in contained.
    if let Some(path) = env
        .iter()
        .rev()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| contain_path(v))
    {
        env.retain(|(k, _)| k != "PATH");
        env.push(("PATH".into(), path));
    }

    // PRD #1885: each scheduled project starts approved, as `TuiDeck`'s
    // fixture does, through the real CLI and into this daemon's store. A
    // project that does not exist yet is approved later through
    // `DaemonProc::approve_project_trust`.
    if preapprove {
        let approve_env: HashMap<String, String> = env.iter().cloned().collect();
        for dir in initial_schedules_toml
            .map(schedule_project_dirs)
            .unwrap_or_default()
        {
            preapprove_project_trust(bin, &dir, &approve_env);
        }
    }

    let mut cmd = std::process::Command::new(bin);
    cmd.arg("daemon").arg("serve").args(serve_args);
    cmd.env_clear();
    for (k, v) in &env {
        cmd.env(k, v);
    }
    // Capture stderr to a file so tests can observe the scheduler's
    // failure-surfacing notifications (`StderrNotifier` → `eprintln!`).
    let stderr_path = work.join("daemon-stderr.log");
    let stderr_file = std::fs::File::create(&stderr_path).expect("create daemon stderr log");
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::null());
    cmd.stderr(std::process::Stdio::from(stderr_file));
    // Put the daemon in its own process group (pgid == its pid) so `Drop` can
    // reap the WHOLE tree — the daemon plus any agents it spawned — with one
    // `kill(-pgid)`, not just the daemon itself.
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let child = cmd.spawn().expect("spawn `dot-agent-deck daemon serve`");

    let mut proc = DaemonProc {
        child,
        hook_socket,
        attach_socket,
        schedules_path,
        home,
        env,
        stderr_path,
        _tempdir: tempdir,
    };
    proc.wait_for_attach_socket();
    proc
}

#[cfg(unix)]
#[allow(dead_code)]
impl DaemonProc {
    /// Block until the attach socket file exists (the daemon finished
    /// binding) and takes connections, failing at once if the daemon exits
    /// first and otherwise after `load_scaled(DAEMON_START_POLL_TIMEOUT)`.
    ///
    /// PRD #1258: the bound is the binary's own lazy-spawn bound
    /// ([`DAEMON_START_POLL_TIMEOUT`], which covers the daemon's pre-bind work)
    /// widened by [`load_scaled`]. It was a fixed 10 s, shorter than the time
    /// the deck itself gives a daemon to bind, and a STARVED lane-1 run lost
    /// seven tests to it — `deck.log` from the same run showed one daemon's
    /// pre-bind work alone taking 5.7 s. PRD #1631 met the same flat 10 s
    /// failing six tests at `io full` 52-72%, which `load_scaled`'s stall
    /// share now widens for.
    ///
    /// PR #1735 third review: and until a connection to it is not refused.
    /// The file appears at `bind(2)`, and the daemon's `listen(2)` follows it,
    /// so a connect in between is refused (`ECONNREFUSED`); a starved run
    /// landed a test's first request in that gap (`inbox/protocol/010`). The
    /// probe connection is closed at once, which the daemon reads as a clean
    /// end of a connection that sent nothing.
    fn wait_for_attach_socket(&mut self) {
        let budget = load_scaled(DAEMON_START_POLL_TIMEOUT);
        let deadline = Instant::now() + budget;
        while Instant::now() < deadline {
            if self.attach_socket.exists()
                && !matches!(
                    std::os::unix::net::UnixStream::connect(&self.attach_socket),
                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused
                )
            {
                return;
            }
            if let Ok(Some(status)) = self.child.try_wait() {
                panic!(
                    "daemon exited ({status}) before binding its attach socket at {}; stderr:\n{}",
                    self.attach_socket.display(),
                    std::fs::read_to_string(&self.stderr_path).unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!(
            "daemon never bound its attach socket at {} within {budget:?}",
            self.attach_socket.display()
        );
    }

    /// Whether the daemon process is still running.
    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Public point-in-time liveness check (the daemon process has not exited).
    pub fn is_alive_public(&mut self) -> bool {
        self.is_alive()
    }

    /// The daemon's pid.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Assert the daemon stays alive for the whole `window` — polls
    /// throughout so an early exit fails fast with a clear message rather
    /// than passing on a lucky end-of-window sample.
    pub fn assert_alive_for(&mut self, window: Duration) {
        let deadline = Instant::now() + window;
        while Instant::now() < deadline {
            if !self.is_alive() {
                panic!(
                    "daemon exited within {window:?} but was expected to stay alive \
                     (idle-shutdown carve-out for a registered enabled schedule)"
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Poll until the daemon process exits, returning `true` if it exited
    /// within `timeout` and `false` otherwise.
    pub fn wait_for_exit(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if !self.is_alive() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        !self.is_alive()
    }

    /// Send one `AttachRequest` over the control socket and read back the
    /// single `AttachResponse`. Blocking; used to drive `ReloadSchedules`.
    pub fn send_attach_request(
        &self,
        req: &dot_agent_deck::daemon_protocol::AttachRequest,
    ) -> std::io::Result<dot_agent_deck::daemon_protocol::AttachResponse> {
        attach_request_on(&self.attach_socket, req)
    }

    /// PRD #1885: approve every orchestration of the project at `dir` through
    /// the real `trust approve <dir> --yes`, into this daemon's store. Panics
    /// when the approval fails.
    pub fn approve_project_trust(&self, dir: &Path) {
        approve_project_trust_with(contained_deck_binary(), dir, self.env.iter().cloned());
    }

    /// PRD #1885: run `dot-agent-deck <args…>` with this daemon's env from
    /// `cwd`, without a terminal.
    pub fn run_deck_cli(&self, cwd: &Path, args: &[&str]) -> std::process::Output {
        deck_cli_output(contained_deck_binary(), cwd, self.env.iter().cloned(), args)
    }

    /// Run `dot-agent-deck schedule <args…>` with the daemon's env, from the
    /// tempdir's HOME as cwd. Returns the captured process output.
    pub fn run_schedule_cli(&self, args: &[&str]) -> std::process::Output {
        self.run_schedule_cli_from(&self.home.clone(), args)
    }

    /// Run `dot-agent-deck schedule <args…>` from an explicit `cwd` (used to
    /// prove the writer targets the global path regardless of cwd).
    pub fn run_schedule_cli_from(&self, cwd: &Path, args: &[&str]) -> std::process::Output {
        let mut cmd = std::process::Command::new(contained_deck_binary());
        cmd.arg("schedule");
        cmd.args(args);
        cmd.current_dir(cwd);
        cmd.env_clear();
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        cmd.output()
            .expect("run `dot-agent-deck schedule` subprocess")
    }

    /// Probe the daemon's in-memory registry by issuing `schedule run-now
    /// --name <name>` until it exits 0 (task registered) or a bounded timeout
    /// elapses. `run-now` hits the daemon over the socket and errors on an
    /// unknown task, so a clean exit proves the task is live in the registry.
    pub fn wait_for_schedule_registered(&self, name: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let out = self.run_schedule_cli(&["run-now", "--name", name]);
            // A run that starts nothing fails too, and says so: its schedule is
            // registered all the same.
            if out.status.success()
                || String::from_utf8_lossy(&out.stderr).starts_with("not started ")
            {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    /// Fire a registered task immediately via the `RunNow` control message
    /// (no file write). Returns the daemon's response.
    pub fn run_now(
        &self,
        name: &str,
    ) -> std::io::Result<dot_agent_deck::daemon_protocol::AttachResponse> {
        self.send_attach_request(&dot_agent_deck::daemon_protocol::AttachRequest::RunNow {
            name: name.to_string(),
        })
    }

    /// Snapshot the daemon's live agent registry via `ListAgents`.
    pub fn agent_records(&self) -> Vec<dot_agent_deck::agent_pty::AgentRecord> {
        let resp = self
            .send_attach_request(&dot_agent_deck::daemon_protocol::AttachRequest::ListAgents)
            .expect("ListAgents over the attach socket");
        resp.agent_records.unwrap_or_default()
    }

    /// Poll `ListAgents` until at least `n` agents are registered (or a bounded
    /// timeout elapses), then return the current snapshot. The returned vec may
    /// be shorter than `n` if the timeout fired — callers assert on `.len()`.
    pub fn wait_for_agent_count(
        &self,
        n: usize,
        timeout: Duration,
    ) -> Vec<dot_agent_deck::agent_pty::AgentRecord> {
        let deadline = Instant::now() + timeout;
        loop {
            let records = self.agent_records();
            if records.len() >= n || Instant::now() >= deadline {
                return records;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Poll `ListAgents` until a registered agent matches `pred` (or a bounded
    /// timeout elapses); returns the first match. Lets a test wait for a
    /// specific KIND of agent (e.g. a non-orchestration single-agent card)
    /// without an inline poll loop in the e2e body (Decision 21).
    pub fn wait_for_agent_where(
        &self,
        pred: impl Fn(&dot_agent_deck::agent_pty::AgentRecord) -> bool,
        timeout: Duration,
    ) -> Option<dot_agent_deck::agent_pty::AgentRecord> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(r) = self.agent_records().into_iter().find(&pred) {
                return Some(r);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Assert the registered agent count does NOT exceed `max` for the whole
    /// `window` — used to catch a double-spawn (a fire that opens two tabs).
    pub fn assert_agent_count_stays_at_most(&self, max: usize, window: Duration) {
        let deadline = Instant::now() + window;
        while Instant::now() < deadline {
            let n = self.agent_records().len();
            assert!(
                n <= max,
                "agent count grew to {n}, expected at most {max} (double-spawn?)"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Attach to an agent's PTY stream and read STREAM_OUT bytes until `needle`
    /// appears in the cumulative output (proving the daemon delivered/echoed
    /// the prompt) or a bounded timeout elapses. Returns whether it was seen.
    pub fn attach_and_wait_for_output(
        &self,
        agent_id: &str,
        needle: &str,
        timeout: Duration,
    ) -> bool {
        self.attach_and_wait_for_occurrences(agent_id, needle, 1, timeout)
    }

    /// Like [`attach_and_wait_for_output`] but waits until `needle` has appeared
    /// at least `want` (non-overlapping) times in the cumulative STREAM_OUT —
    /// used to prove a SECOND delivery landed in a REUSED pane (the prompt text
    /// is fixed per task, so a reuse fire shows the same marker twice).
    ///
    /// A fresh attach replays the daemon's scrollback first, so the count
    /// reflects every delivery the pane has seen, not just live bytes.
    pub fn attach_and_wait_for_occurrences(
        &self,
        agent_id: &str,
        needle: &str,
        want: usize,
        timeout: Duration,
    ) -> bool {
        use dot_agent_deck::daemon_protocol::KIND_REQ;
        use std::io::Write;

        let Ok(mut stream) = std::os::unix::net::UnixStream::connect(&self.attach_socket) else {
            return false;
        };
        stream
            .set_read_timeout(Some(Duration::from_millis(500)))
            .ok();
        stream.set_write_timeout(Some(Duration::from_secs(5))).ok();

        let req = dot_agent_deck::daemon_protocol::AttachRequest::AttachStream {
            id: agent_id.to_string(),
            rows: None,
            cols: None,
            geometry_updates: false,
            client_id: None,
            shown: None,
        };
        let payload = serde_json::to_vec(&req).expect("serialize AttachStream");
        let mut header = [0u8; 5];
        header[0] = KIND_REQ;
        header[1..5].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        if stream.write_all(&header).is_err() || stream.write_all(&payload).is_err() {
            return false;
        }
        let _ = stream.flush();

        read_attach_stream_until(&mut stream, needle, want, Instant::now() + timeout)
    }

    /// Simulate a user keystroke into a pane: attach to `agent_id` and send one
    /// STREAM_IN frame carrying `input`. The daemon forwards it to the PTY
    /// stdin; for the deliver-on-idle contract the daemon also records this as
    /// the pane's most-recent USER input (the debounce clock). Confirms the
    /// input reached the PTY by waiting for its echo before returning, which
    /// also guarantees the daemon has processed (and timestamped) it.
    pub fn send_pane_input(&self, agent_id: &str, input: &str) -> bool {
        use dot_agent_deck::daemon_protocol::{KIND_REQ, KIND_STREAM_IN};
        use std::io::Write;

        let Ok(mut stream) = std::os::unix::net::UnixStream::connect(&self.attach_socket) else {
            return false;
        };
        stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
        stream
            .set_read_timeout(Some(Duration::from_millis(200)))
            .ok();

        let req = dot_agent_deck::daemon_protocol::AttachRequest::AttachStream {
            id: agent_id.to_string(),
            rows: None,
            cols: None,
            geometry_updates: false,
            client_id: None,
            shown: None,
        };
        let payload = serde_json::to_vec(&req).expect("serialize AttachStream");
        let mut header = [0u8; 5];
        header[0] = KIND_REQ;
        header[1..5].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        if stream.write_all(&header).is_err() || stream.write_all(&payload).is_err() {
            return false;
        }
        // STREAM_IN frame with the keystroke bytes.
        let inb = input.as_bytes();
        let mut ih = [0u8; 5];
        ih[0] = KIND_STREAM_IN;
        ih[1..5].copy_from_slice(&(inb.len() as u32).to_be_bytes());
        if stream.write_all(&ih).is_err() || stream.write_all(inb).is_err() {
            return false;
        }
        let _ = stream.flush();
        // Hold the connection until the daemon has provably reached its input
        // loop, rather than for a fixed 50 ms (issue #1137). The kernel buffers
        // the inbound STREAM_IN either way, but the daemon writes the
        // `AttachStream` OK and the scrollback snapshot BEFORE it starts reading
        // input, and a write to a socket we have already closed fails with
        // `EPIPE` — which ends the handler with the keystroke still unread. Any
        // STREAM_OUT carrying the echo proves both writes landed: the snapshot
        // is written before live output starts, and an echo already in the
        // replayed scrollback is equally past that point. From there the input
        // loop reads the buffered frame before it can observe our EOF.
        if !read_attach_stream_until(
            &mut stream,
            input,
            1,
            Instant::now() + Duration::from_secs(5),
        ) {
            return false;
        }
        drop(stream);
        // Confirm the keystroke reached the PTY (and was timestamped) by
        // observing its echo on a fresh attach.
        self.attach_and_wait_for_output(agent_id, input, Duration::from_secs(5))
    }

    /// Whether the captured daemon stderr currently contains `needle`.
    pub fn stderr_contains(&self, needle: &str) -> bool {
        std::fs::read_to_string(&self.stderr_path)
            .map(|s| s.contains(needle))
            .unwrap_or(false)
    }

    /// Poll the captured daemon stderr until it contains `needle` or a bounded
    /// timeout elapses.
    pub fn wait_for_stderr_contains(&self, needle: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.stderr_contains(needle) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    /// Run the real `dot-agent-deck agent-event --type <state>` CLI against this
    /// daemon, standing in for a Pi extension's status report (PRD #201 M2.2).
    /// Replays the daemon's env (so `HOME` + `DOT_AGENT_DECK_SOCKET` match) and
    /// layers the pane-injected `DOT_AGENT_DECK_PANE_ID` / (optional)
    /// `DOT_AGENT_DECK_AGENT_ID`. Returns the captured process output.
    pub fn run_agent_event(
        &self,
        pane_id: &str,
        agent_id: Option<&str>,
        state: &str,
    ) -> std::process::Output {
        // The daemon's own binary, so the line's sender stamp names the file
        // the daemon runs as, as it did when both were cargo's build artifact.
        let mut cmd = std::process::Command::new(contained_deck_binary());
        cmd.arg("agent-event").arg("--type").arg(state);
        cmd.current_dir(&self.home);
        cmd.env_clear();
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        cmd.env("DOT_AGENT_DECK_PANE_ID", pane_id);
        // This helper sends from outside the pane. Never replay an ambient
        // capability belonging to the pane running the test suite.
        cmd.env_remove("DOT_AGENT_DECK_PANE_CAPABILITY");
        if let Some(id) = agent_id {
            cmd.env("DOT_AGENT_DECK_AGENT_ID", id);
        }
        cmd.output()
            .expect("run `dot-agent-deck agent-event` subprocess")
    }

    /// Open a live `SubscribeEvents` stream against this daemon's attach socket,
    /// draining the broadcast into a background buffer so a test can wait for a
    /// specific `AgentEvent` UNATTENDED — the no-TUI equivalent of the
    /// production event subscriber. Returns once the subscription is provably
    /// live (the initial `KIND_RESP` was read), so no subsequent broadcast is
    /// missed. All polling lives here in the harness (Decision 21).
    pub fn subscribe_events(&self) -> EventSub {
        EventSub::open(&self.attach_socket, false).expect("open SubscribeEvents stream")
    }
}

/// A live `SubscribeEvents` subscription against a headless daemon: a background
/// reader thread drains `KIND_EVENT` frames into a shared buffer so a test can
/// wait for a specific broadcast `AgentEvent`. All sleeping/polling is contained
/// here in `common` (Decision 21), not in the e2e test body.
#[cfg(unix)]
#[allow(dead_code)]
pub struct EventSub {
    events: Arc<Mutex<Vec<dot_agent_deck::event::AgentEvent>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

#[cfg(unix)]
#[allow(dead_code)]
impl EventSub {
    /// Open a `SubscribeEvents` stream against any daemon's attach socket — an
    /// in-process one ([`InProcDaemon::attach_path`]) as well as a
    /// `daemon serve`, whose [`DaemonProc::subscribe_events`] is this. Returns
    /// once the subscription is provably live, like that one.
    pub fn subscribe(attach_socket: &Path) -> Self {
        Self::open(attach_socket, false).expect("open SubscribeEvents stream")
    }

    /// Send a `SubscribeEvents` request, read the `KIND_RESP` ack synchronously
    /// (so the daemon's per-connection broadcast receiver exists before we
    /// return — nothing broadcast afterward can be missed), then spawn a reader
    /// thread collecting `BroadcastMsg::Event` frames.
    fn open(attach_socket: &Path, agent_cards: bool) -> std::io::Result<Self> {
        use dot_agent_deck::daemon_protocol::{KIND_EVENT, KIND_REQ, KIND_RESP};
        use dot_agent_deck::event::BroadcastMsg;

        let mut stream = std::os::unix::net::UnixStream::connect(attach_socket)?;
        stream.set_read_timeout(Some(Duration::from_millis(200)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;

        let payload = serde_json::to_vec(
            &dot_agent_deck::daemon_protocol::AttachRequest::SubscribeEvents { agent_cards },
        )
        .expect("serialize SubscribeEvents");
        let mut header = [0u8; 5];
        header[0] = KIND_REQ;
        header[1..5].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        stream.write_all(&header)?;
        stream.write_all(&payload)?;
        stream.flush()?;

        // Block until the RESP ack arrives (retry past the read timeout).
        read_framed(&mut stream, Some(KIND_RESP), Duration::from_secs(10))?;

        let events = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let events_for_reader = Arc::clone(&events);
        let stop_for_reader = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !stop_for_reader.load(Ordering::Relaxed) {
                match read_framed(&mut stream, None, Duration::from_millis(200)) {
                    Ok(Some((KIND_EVENT, body))) => {
                        if let Ok(BroadcastMsg::Event(ev)) =
                            serde_json::from_slice::<BroadcastMsg>(&body)
                        {
                            events_for_reader.lock().unwrap().push(ev);
                        }
                    }
                    // Other frame kinds (e.g. KIND_STREAM_END) — keep reading
                    // until stopped or the socket closes.
                    Ok(Some(_)) => {}
                    // Timed out with no full frame this window — poll `stop`.
                    Ok(None) => {}
                    Err(_) => break,
                }
            }
        });

        Ok(EventSub {
            events,
            stop,
            handle: Some(handle),
        })
    }

    /// Block until a collected broadcast `AgentEvent` satisfies `pred`,
    /// returning a clone of it, or panic after `timeout`.
    pub fn wait_for(
        &self,
        pred: impl Fn(&dot_agent_deck::event::AgentEvent) -> bool,
        timeout: Duration,
    ) -> dot_agent_deck::event::AgentEvent {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(ev) = self.events.lock().unwrap().iter().find(|e| pred(e)) {
                return ev.clone();
            }
            if Instant::now() >= deadline {
                let seen = self.events.lock().unwrap().clone();
                panic!(
                    "no broadcast AgentEvent matched the predicate within {timeout:?}; \
                     observed events: {seen:#?}"
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait for the latest still-live genuine `SessionStart` that names one
    /// daemon-managed pane and agent, then return its conversation generation.
    /// Matching `SessionEnd`s clear a generation; launcher/wrapper-fork starts
    /// are boot evidence rather than a conversation and therefore cannot
    /// authorize a guarded prompt delivery.
    pub fn wait_for_session_start_on_pane(
        &self,
        pane_id: &str,
        agent_id: &str,
        timeout: Duration,
    ) -> String {
        use dot_agent_deck::event::EventType;

        let deadline = Instant::now() + timeout;
        loop {
            let events = self.events.lock().unwrap();
            let mut current_session_id: Option<String> = None;
            for event in events.iter().filter(|event| {
                event.pane_id.as_deref() == Some(pane_id)
                    && event.agent_id.as_deref() == Some(agent_id)
            }) {
                match event.event_type {
                    // Issue #243: EITHER wrapper origin is excluded. The wrapper's
                    // interface-ready start is readiness, but it carries the
                    // WRAPPER's session id — so accepting it here would hand back
                    // `wrap-codex-1234` as the pane's live agent session.
                    EventType::SessionStart if !event.is_wrapper_session_start() => {
                        current_session_id = Some(event.session_id.clone());
                    }
                    EventType::SessionEnd
                        if current_session_id.as_deref() == Some(event.session_id.as_str()) =>
                    {
                        current_session_id = None;
                    }
                    _ => {}
                }
            }
            if let Some(session_id) = current_session_id {
                return session_id;
            }
            if Instant::now() >= deadline {
                let seen = events.clone();
                panic!(
                    "no still-live genuine SessionStart for pane {pane_id:?} and agent \
                     {agent_id:?} appeared within {timeout:?}; observed events: {seen:#?}"
                );
            }
            drop(events);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Like [`Self::wait_for`], but returns `None` instead of panicking when
    /// `timeout` elapses with no match. For a caller that must distinguish
    /// "the precondition this run needed was never met" (inconclusive) from
    /// "the precondition landed and the assertion under it failed" (a real
    /// regression) — a bare `wait_for` collapses both into the same panic.
    pub fn try_wait_for(
        &self,
        pred: impl Fn(&dot_agent_deck::event::AgentEvent) -> bool,
        timeout: Duration,
    ) -> Option<dot_agent_deck::event::AgentEvent> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(ev) = self.events.lock().unwrap().iter().find(|e| pred(e)) {
                return Some(ev.clone());
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Every broadcast `AgentEvent` collected so far, for building a
    /// diagnostic message when [`Self::try_wait_for`] times out.
    pub fn snapshot(&self) -> Vec<dot_agent_deck::event::AgentEvent> {
        self.events.lock().unwrap().clone()
    }
}

#[cfg(unix)]
#[allow(dead_code)]
impl Drop for EventSub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Read one framed message (`[kind:u8][len:u32 BE][body]`) from `stream`,
/// tolerating the socket read timeout by retrying until `timeout`. Returns
/// `Ok(None)` if `timeout` elapses before a full frame arrives. When
/// `want_kind` is `Some`, a mismatching kind is an error; when `None`, any kind
/// is returned. Shared by [`EventSub`]'s handshake and reader loop.
#[cfg(unix)]
#[allow(dead_code)]
fn read_framed(
    stream: &mut std::os::unix::net::UnixStream,
    want_kind: Option<u8>,
    timeout: Duration,
) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    let deadline = Instant::now() + timeout;
    let mut header = [0u8; 5];
    // Read the 5-byte header, retrying past WouldBlock/TimedOut until deadline.
    let mut got = 0usize;
    while got < header.len() {
        match stream.read(&mut header[got..]) {
            Ok(0) => return Err(std::io::Error::other("unexpected EOF reading frame header")),
            Ok(n) => got += n,
            Err(ref e)
                if (e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut) =>
            {
                if got == 0 && Instant::now() >= deadline {
                    return Ok(None);
                }
                if Instant::now() >= deadline {
                    return Err(std::io::Error::other("timed out mid-frame-header"));
                }
            }
            Err(e) => return Err(e),
        }
    }
    let kind = header[0];
    if let Some(want) = want_kind
        && kind != want
    {
        return Err(std::io::Error::other(format!(
            "expected frame kind 0x{want:02x}, got 0x{kind:02x}"
        )));
    }
    let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
    let mut body = vec![0u8; len];
    let mut filled = 0usize;
    while filled < len {
        match stream.read(&mut body[filled..]) {
            Ok(0) => return Err(std::io::Error::other("unexpected EOF reading frame body")),
            Ok(n) => filled += n,
            Err(ref e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => return Err(e),
        }
    }
    Ok(Some((kind, body)))
}

/// Read an attach stream's frames until `needle` has appeared at least `want`
/// (non-overlapping) times in its cumulative STREAM_OUT, or `deadline` passes.
///
/// The frame loop [`DaemonProc::attach_and_wait_for_occurrences`] and
/// [`DaemonProc::send_pane_input`] share, the second so that it can hold its
/// own connection open until the daemon has provably reached the input loop
/// (issue #1137). A `KIND_RESP` answered `ok: false` returns `false` at once:
/// the daemon sends no stream after refusing an attach, so waiting out the
/// deadline could not change the answer.
#[cfg(unix)]
#[allow(dead_code)]
fn read_attach_stream_until(
    stream: &mut std::os::unix::net::UnixStream,
    needle: &str,
    want: usize,
    deadline: Instant,
) -> bool {
    use dot_agent_deck::daemon_protocol::{KIND_RESP, KIND_STREAM_OUT};

    let mut acc: Vec<u8> = Vec::new();
    let needle_bytes = needle.as_bytes();
    while Instant::now() < deadline {
        // Through `read_exact_with_deadline`, which keeps what it has already
        // read across a socket read timeout. A bare `read_exact` retried after
        // `WouldBlock` discards a partially filled header, and the next read
        // then takes the header's tail for a new one (raised by Qodo on PR
        // #1304). Its `TimedOut` at the deadline ends the wait like any other
        // error: the deadline is this loop's own.
        let mut fh = [0u8; 5];
        if read_exact_with_deadline(stream, &mut fh, deadline).is_err() {
            return false;
        }
        let kind = fh[0];
        let len = u32::from_be_bytes([fh[1], fh[2], fh[3], fh[4]]) as usize;
        let mut body = vec![0u8; len];
        if len > 0 && read_exact_with_deadline(stream, &mut body, deadline).is_err() {
            return false;
        }
        if kind == KIND_STREAM_OUT {
            acc.extend_from_slice(&body);
            if count_occurrences(&acc, needle_bytes) >= want {
                return true;
            }
        } else if kind == KIND_RESP {
            let refused =
                serde_json::from_slice::<dot_agent_deck::daemon_protocol::AttachResponse>(&body)
                    .is_ok_and(|resp| !resp.ok);
            if refused {
                return false;
            }
        }
    }
    false
}

/// Count non-overlapping occurrences of `needle` in `hay`.
#[allow(dead_code)]
fn count_occurrences(hay: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() || hay.len() < needle.len() {
        return 0;
    }
    let mut count = 0;
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if &hay[i..i + needle.len()] == needle {
            count += 1;
            i += needle.len();
        } else {
            i += 1;
        }
    }
    count
}

/// Open a `SubscribeEvents` stream on an arbitrary daemon attach socket, for a
/// test whose daemon is neither a `DaemonProc` nor the one its `TuiDeck`
/// spawned. Open it before the event you wait for: nothing is replayed.
#[cfg(unix)]
#[allow(dead_code)]
pub fn subscribe_events_on(socket: &Path) -> EventSub {
    EventSub::open(socket, false).expect("open SubscribeEvents stream")
}

/// Send one `AttachRequest` over a daemon attach socket and read back the
/// single `AttachResponse`. Blocking; shared by `DaemonProc` and the
/// `TuiDeck`-driven tests (which pass `deck.attach_socket_path()`).
#[cfg(unix)]
#[allow(dead_code)]
pub fn attach_request_on(
    socket: &Path,
    req: &dot_agent_deck::daemon_protocol::AttachRequest,
) -> std::io::Result<dot_agent_deck::daemon_protocol::AttachResponse> {
    let payload = serde_json::to_value(req).expect("serialize AttachRequest");
    attach_json_request_on(socket, &payload)
}

/// Post `body` to the inbox of the agent `expected_agent_id` in `pane_id`, the
/// way the deck hands an agent a task (PRD #1666): the agent's inbox component
/// takes it, or the doorbell rings for it. Answers the message id, or the
/// daemon's refusal as an error.
#[cfg(unix)]
#[allow(dead_code)]
pub fn post_message_on(
    socket: &Path,
    pane_id: &str,
    expected_agent_id: &str,
    body: &str,
) -> std::io::Result<String> {
    let resp = attach_request_on(
        socket,
        &dot_agent_deck::daemon_protocol::AttachRequest::PostMessage {
            pane_id: pane_id.to_string(),
            expected_agent_id: Some(expected_agent_id.to_string()),
            subject: "task".to_string(),
            body: body.to_string(),
            spill_path: None,
            origin: dot_agent_deck::inbox_hub::PostOrigin::Seed,
        },
    )?;
    match (resp.ok, resp.id) {
        (true, Some(id)) => Ok(id),
        _ => Err(std::io::Error::other(format!(
            "the daemon refused the post: {:?}",
            resp.error
        ))),
    }
}

/// Send one JSON request over a daemon attach socket and read its response.
#[cfg(unix)]
fn attach_json_request_on(
    socket: &Path,
    req: &serde_json::Value,
) -> std::io::Result<dot_agent_deck::daemon_protocol::AttachResponse> {
    use dot_agent_deck::daemon_protocol::{KIND_REQ, KIND_RESP};
    use std::io::{Read, Write};

    let mut stream = std::os::unix::net::UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;

    let payload = serde_json::to_vec(req).expect("serialize attach request JSON");
    let mut header = [0u8; 5];
    header[0] = KIND_REQ;
    header[1..5].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    stream.write_all(&header)?;
    stream.write_all(&payload)?;
    stream.flush()?;

    let mut resp_header = [0u8; 5];
    stream.read_exact(&mut resp_header)?;
    if resp_header[0] != KIND_RESP {
        return Err(std::io::Error::other(format!(
            "expected RESP frame, got kind 0x{:02x}",
            resp_header[0]
        )));
    }
    let len = u32::from_be_bytes([
        resp_header[1],
        resp_header[2],
        resp_header[3],
        resp_header[4],
    ]) as usize;
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body)?;
    serde_json::from_slice(&body).map_err(std::io::Error::other)
}

/// Snapshot a daemon's live agent registry via `ListAgents` over `socket`.
#[cfg(unix)]
#[allow(dead_code)]
pub fn agent_records_on(socket: &Path) -> Vec<dot_agent_deck::agent_pty::AgentRecord> {
    match attach_request_on(
        socket,
        &dot_agent_deck::daemon_protocol::AttachRequest::ListAgents,
    ) {
        Ok(resp) => resp.agent_records.unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// Retry the REAL `dot-agent-deck pane restart <role>` CLI as a subprocess
/// against `socket`, from `caller_pane`'s identity, until it succeeds or
/// `timeout` elapses (upstream PR #918 review, `tests/e2e_pane_restart_live.rs`,
/// `pane/restart/009`). A refusal whose stderr contains "has not crashed" —
/// `handle_restart_role_with_state`'s (`src/state.rs`) exact wording when the
/// daemon does not yet consider the pane crashed — means keep waiting, since
/// the polled precondition genuinely cannot be observed any other way:
/// `ListAgents`/`agent_records()` deliberately filters out exited-but-not-
/// reaped entries, so polling it for the role's `crashed == Some(true)`
/// marker can never see that marker fire. Any OTHER failure is a genuine
/// test failure and panics immediately. A successful restart IS the proof
/// the precondition held. Lives here rather than in that e2e file's own body
/// because `cargo xtask linkage-check`'s Decision 21 rule forbids a bare
/// `std::thread::sleep` inside an `e2e_*.rs` test body —
/// `wait_for_file_substr_count` just below takes the same escape hatch.
#[cfg(unix)]
#[allow(dead_code)]
pub fn retry_pane_restart_until_success(
    socket: &Path,
    caller_pane: &str,
    role: &str,
    timeout: Duration,
) -> std::process::Output {
    let bin = deck_binary_path();
    let deadline = Instant::now() + timeout;
    loop {
        let output = std::process::Command::new(bin)
            .args(["pane", "restart", role])
            .env("DOT_AGENT_DECK_PANE_ID", caller_pane)
            .env("DOT_AGENT_DECK_SOCKET", socket)
            .output()
            .expect("run the real `dot-agent-deck pane restart <role>` CLI");
        if output.status.success() {
            return output;
        }
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        assert!(
            stderr.contains("has not crashed"),
            "`pane restart {role}` failed for a reason other than the pane not \
             having crashed yet -- stdout={}, stderr={stderr}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(
            Instant::now() < deadline,
            "`pane restart {role}` kept refusing with \"has not crashed\" for over \
             {timeout:?} -- the pane never became eligible for restart"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// One-shot read of a daemon-side pane's PTY scrollback via
/// `AttachRequest::Snapshot`, over `socket`. The daemon replies `RESP ok`, then
/// (when the ring is non-empty) a single `STREAM_OUT` frame carrying the whole
/// snapshot, then `STREAM_END` — so unlike `AttachStream` this never subscribes
/// to live bytes and returns as soon as the ring has been drained.
///
/// Returns the raw bytes exactly as the agent wrote them (escape sequences
/// included); pair with [`terminal_search_key`] to search them wrap-insensitively.
#[cfg(unix)]
#[allow(dead_code)]
pub fn pane_snapshot_on(socket: &Path, agent_id: &str) -> Vec<u8> {
    use dot_agent_deck::daemon_protocol::{KIND_REQ, KIND_STREAM_END, KIND_STREAM_OUT};
    use std::io::{Read, Write};

    let Ok(mut stream) = std::os::unix::net::UnixStream::connect(socket) else {
        return Vec::new();
    };
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(5))).ok();

    let req = dot_agent_deck::daemon_protocol::AttachRequest::Snapshot {
        id: agent_id.to_string(),
    };
    let payload = serde_json::to_vec(&req).expect("serialize Snapshot");
    let mut header = [0u8; 5];
    header[0] = KIND_REQ;
    header[1..5].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    if stream.write_all(&header).is_err() || stream.write_all(&payload).is_err() {
        return Vec::new();
    }
    let _ = stream.flush();

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut out: Vec<u8> = Vec::new();
    while Instant::now() < deadline {
        let mut fh = [0u8; 5];
        match stream.read_exact(&mut fh) {
            Ok(()) => {}
            Err(_) => break,
        }
        let kind = fh[0];
        let len = u32::from_be_bytes([fh[1], fh[2], fh[3], fh[4]]) as usize;
        let mut body = vec![0u8; len];
        if len > 0 && read_exact_with_deadline(&mut stream, &mut body, deadline).is_err() {
            break;
        }
        match kind {
            KIND_STREAM_OUT => out.extend_from_slice(&body),
            KIND_STREAM_END => break,
            _ => continue,
        }
    }
    out
}

/// Remove ANSI/VT control sequences from a raw PTY byte stream, leaving the
/// printable text (and its line breaks) behind.
///
/// Handles the four families a full-screen agent TUI emits: CSI (`ESC [ … final`),
/// OSC (`ESC ] … BEL | ST`), the string families DCS/SOS/PM/APC (`ESC P|X|^|_ … ST`),
/// and plain two-byte escapes (charset selection, `ESC =`, …). Without this a
/// naive substring search over the raw bytes can miss text that a redraw split
/// with a colour reset, and a naive "drop the punctuation" pass would splice the
/// escape's own digits INTO the word.
#[allow(dead_code)]
pub fn strip_ansi(bytes: &[u8]) -> String {
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != 0x1b {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        i += 1;
        let Some(&kind) = bytes.get(i) else { break };
        match kind {
            b'[' => {
                i += 1;
                while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                    i += 1;
                }
                i += 1;
            }
            b']' | b'P' | b'X' | b'^' | b'_' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == 0x07 {
                        i += 1;
                        break;
                    }
                    if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Collapse terminal text to a WRAP-INSENSITIVE search key: strip the escape
/// sequences, then keep only `[A-Za-z0-9._/-]`.
///
/// An agent TUI renders inside a bordered box and hard-wraps long lines, so a
/// pointer like `.dot-agent-deck/worker-task-coder.md` can reach the scrollback
/// as `…worker-task-cod` / newline / `│ er.md`. Dropping every space, newline
/// and box-drawing glyph rejoins it, while the kept set is narrow enough that a
/// path- or sentence-shaped needle stays distinctive. Apply to BOTH the haystack
/// and the needle (see [`search_key`]).
#[allow(dead_code)]
pub fn terminal_search_key(bytes: &[u8]) -> String {
    search_key(&strip_ansi(bytes))
}

/// The [`terminal_search_key`] normalization for an already-decoded string —
/// used on the needle side so both sides of the comparison agree.
#[allow(dead_code)]
pub fn search_key(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'))
        .collect()
}

/// A daemon-side pane's scrollback, collapsed to a [`terminal_search_key`].
#[cfg(unix)]
#[allow(dead_code)]
pub fn pane_search_key_on(socket: &Path, agent_id: &str) -> String {
    terminal_search_key(&pane_snapshot_on(socket, agent_id))
}

/// Poll a daemon-side pane's scrollback until `needle` appears in it
/// (wrap-insensitively), or `timeout` elapses. Decision 21: the polling lives
/// here, never in an `e2e_*.rs` body. The interval is deliberately coarse — each
/// round pulls the pane's whole scrollback ring across the attach socket.
#[cfg(unix)]
#[allow(dead_code)]
pub fn wait_for_pane_text_on(
    socket: &Path,
    agent_id: &str,
    needle: &str,
    timeout: Duration,
) -> bool {
    let key = search_key(needle);
    let deadline = Instant::now() + timeout;
    loop {
        if pane_search_key_on(socket, agent_id).contains(&key) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(750));
    }
}

/// Block until every listed agent's scrollback has stopped growing for `quiet`
/// AND has been producing output for at least `min_alive` — i.e. each
/// interactive agent has finished painting its UI and is waiting for input.
/// Returns whether every pane settled before `timeout` (a `false` is worth
/// logging, not necessarily fataling: a still-busy agent may still accept
/// injected input).
///
/// Mirrors `e2e_delegate_work_done_chain::wait_until_worker_ready`, but reads
/// the panes through the daemon's attach socket so it works for agents the test
/// did not spawn itself. The `min_alive` floor matters: a TUI agent can pause
/// briefly mid-init before its input is interactive, and bytes injected during
/// that lull are dropped.
#[cfg(unix)]
#[allow(dead_code)]
pub fn wait_until_panes_settled(
    socket: &Path,
    agent_ids: &[String],
    quiet: Duration,
    min_alive: Duration,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    let mut last_len: HashMap<&str, usize> = HashMap::new();
    let mut stable_since: HashMap<&str, Instant> = HashMap::new();
    let mut first_output: HashMap<&str, Instant> = HashMap::new();
    loop {
        let mut all_ready = true;
        for id in agent_ids {
            let id = id.as_str();
            let len = pane_snapshot_on(socket, id).len();
            if len > 0 {
                first_output.entry(id).or_insert_with(Instant::now);
            }
            if last_len.get(id).copied() != Some(len) {
                last_len.insert(id, len);
                stable_since.insert(id, Instant::now());
            }
            all_ready &= first_output
                .get(id)
                .is_some_and(|f| f.elapsed() >= min_alive)
                && stable_since.get(id).is_some_and(|s| s.elapsed() >= quiet);
        }
        if all_ready {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Poll `ListAgents` until an agent whose `display_name` equals `name` is
/// present (`want_present = true`) or absent (`want_present = false`), or the
/// timeout elapses. Returns whether the desired condition held.
#[cfg(unix)]
#[allow(dead_code)]
pub fn wait_for_agent_display_name(
    socket: &Path,
    name: &str,
    want_present: bool,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let present = agent_records_on(socket)
            .iter()
            .any(|r| r.display_name.as_deref() == Some(name));
        if present == want_present {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Count occurrences of `needle` in a file's contents (lossy UTF-8). Returns 0
/// if the file is missing/unreadable. Used to count prompt deliveries recorded
/// by a per-pane "recorder" command (one appended line per delivered prompt),
/// which is immune to PTY echo doubling.
#[allow(dead_code)]
pub fn count_file_substr(path: &Path, needle: &str) -> usize {
    match std::fs::read(path) {
        Ok(bytes) => count_occurrences(&bytes, needle.as_bytes()),
        Err(_) => 0,
    }
}

/// Poll until `needle` appears at least `want` times in `path` (or a bounded
/// timeout elapses). Returns whether the count was reached.
#[allow(dead_code)]
pub fn wait_for_file_substr_count(
    path: &Path,
    needle: &str,
    want: usize,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if count_file_substr(path, needle) >= want {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A `/bin/sh` line that posts one synthetic Claude-Code hook event from inside
/// a fixture agent script, through the REAL `dot-agent-deck hook` CLI.
///
/// Centralised because six fixture shims across five e2e files hand-rolled this
/// line, and when the CLI moved the agent from a positional argument to
/// `--agent` (PRD #30), five of them kept emitting the stale `hook claude-code`
/// form. `clap` rejected it (exit 2), the `>/dev/null 2>&1` swallowed the error,
/// and no readiness signal was ever emitted — so the agent-ready gate those
/// tests exist to exercise silently fell through to the 10-second
/// `process_pending_seed_prompts` timeout fallback instead (issue #343). They
/// still passed, just ~10s slower and proving nothing about readiness.
///
/// The `|| exit` is what stops that recurring: `handle_hook` returns
/// `ExitCode::SUCCESS` on EVERY path it reaches — bad JSON, unmapped event, even
/// a failed socket send — so a nonzero exit can only mean `clap` refused the
/// argument shape. That makes failing hard here deterministic rather than
/// load-sensitive: a future CLI change kills the fixture agent loudly instead of
/// quietly degrading its test into a passing-but-vacuous one.
///
/// `bin` is the ABSOLUTE path of the binary under test (`CARGO_BIN_EXE_…`),
/// single-quoted here so a checkout under a path containing spaces — or a quote
/// — still resolves the build under test rather than whatever `dot-agent-deck`
/// a dev machine happens to have on `$PATH`.
#[allow(dead_code)]
pub fn claude_hook_line(bin: &str, payload_json: &str) -> String {
    let quoted_bin = format!("'{}'", bin.replace('\'', r"'\''"));
    format!(
        "printf '%s' '{payload_json}' | {quoted_bin} hook --agent claude-code >/dev/null 2>&1 \
         || {{ echo 'dot-agent-deck hook rejected the fixture payload' >&2; exit 97; }}\n"
    )
}

/// [`claude_hook_line`] for the common case: the `SessionStart` event that acts
/// as the agent-ready signal the spawn-time prompt gate waits on, followed by
/// [`CLAUDE_PROMPT_FRAME`], since Claude Code draws its prompt after it.
#[allow(dead_code)]
pub fn claude_session_start_line(bin: &str, session_id: &str) -> String {
    format!(
        "{}{CLAUDE_PROMPT_FRAME}",
        claude_hook_line(
            bin,
            &format!(r#"{{"hook_event_name":"SessionStart","session_id":"{session_id}"}}"#),
        )
    )
}

/// The command that draws [`CLAUDE_PROMPT_FRAME`]'s box, once.
macro_rules! claude_prompt_draw {
    () => {
        "printf '%s\\n❯\\n%s\\n' '────────────────────' '────────────────────'"
    };
}

/// PRD #1666 part 2: a shell line that draws Claude Code's empty prompt box
/// the way 2.1.300 does (a rule, the `❯` marker, a rule), for a stand-in that
/// plays Claude Code. Claude Code posts its `SessionStart` before that box is
/// up, so the doorbell rings a generation that has only started once
/// `dot_agent_deck::agent_registry::claude_prompt_on_screen` finds it; a
/// stand-in that reports only `SessionStart` draws it after, as the agent does.
///
/// It also repaints the box in place on `SIGWINCH`, as Claude Code does: a
/// resize clears the daemon's copy of the pane's output (the attach that sizes
/// a new pane is one), so a box drawn before it is no longer there for the
/// doorbell to find. Drawn once only, the box was lost whenever the attach's
/// resize landed after it, and the first prompt was never rung
/// (a since-removed schedule-authoring test, red on PR #1817).
///
/// The repaint runs in a background subshell parked in `wait`, because `sh`
/// runs a trap only once its current command returns, and the stand-ins spend
/// their life blocked in `read`; `wait` is interrupted by a trapped signal. As
/// an asynchronous list of a shell without job control, the subshell shares the
/// terminal's foreground process group, so it is sent both the `SIGWINCH` and
/// the hangup that ends it when the pane closes.
///
/// The subshell draws the first box too, after installing its trap, so no
/// resize falls between a box and the trap that would repaint it: one before
/// the trap is cleared before the box is drawn. The stand-in still waits for
/// that box before its next line: the subshell holds the pipe to `cat` until
/// the box is out, and then writes to the terminal through fd 9.
///
/// Its loop checks once a second whether the stand-in's shell (`$$`) is still
/// there, and ends after it is gone. A stand-in shell that has exited but is
/// not yet reaped, or whose PID is reused, keeps it running until the pane's
/// hangup, and each resize can leave one `sleep 1` running out its second.
#[allow(dead_code)]
pub const CLAUDE_PROMPT_FRAME: &str = concat!(
    "exec 9>&1\n{ ( trap \"printf '\\033[H\\033[2J' >&9; ",
    claude_prompt_draw!(),
    " >&9\" WINCH; ",
    claude_prompt_draw!(),
    " >&9; exec >&9; while kill -0 $$ 2>/dev/null; do sleep 1 & wait $!; done ) & } \
     | cat >/dev/null\n"
);

/// The [`write_late_announcing_agent`] log line meaning "my PTY input queue was
/// EMPTY at the instant I announced myself" — i.e. nothing was written before an
/// agent existed to read it. Its ABSENCE is deliberately not the assertion: the
/// probe reports `probe-failed|…` rather than degrading to silence, so a test
/// asserts this line is PRESENT.
#[allow(dead_code)]
pub const LATE_ANNOUNCE_CLEAN: &str = "clean";

/// The [`write_late_announcing_agent`] log prefix for bytes that were ALREADY
/// sitting in the PTY input queue when the agent announced itself — the
/// user-invisible half of issue #1005, and the thing no existing harness could
/// observe.
#[allow(dead_code)]
pub const LATE_ANNOUNCE_PREMATURE: &str = "premature|";

/// The [`write_late_announcing_agent`] log prefix for a line the agent read
/// AFTER announcing itself — a payload that reached a running reader.
#[allow(dead_code)]
pub const LATE_ANNOUNCE_RECEIVED: &str = "received|";

/// Issue #1006: a stand-in agent whose genuine `SessionStart` lands a
/// CONTROLLABLE number of seconds after the pane starts, and which REPORTS
/// whether anything was already in its PTY input queue when it announced.
///
/// ## Why this exists
///
/// Every spawn-time delivery defect in this area is an ORDERING defect: the deck
/// writes a payload, and the agent's genuine `SessionStart` arrives after it. No
/// test here could reach that ordering on purpose — `prompt/new-pane/016` passes
/// with the seed-delivery bug present because its `claude` boots fast enough to
/// win the race the test exists to exercise (issue #1006). Both halves of the
/// ordering are parameters here instead of accidents:
///
/// * **when the agent announces** — `announce_after_secs`, so the deck's write
///   window is unambiguously before it. Keep it under 10 s, or `crate::ui`'s
///   `timeout_ready` slow path delivers on the timeout instead and the test
///   proves nothing about the readiness gate.
/// * **whether anything arrived early** — the script NON-BLOCKINGLY drains its
///   own tty immediately before announcing (`stty -icanon min 0 time 0`, then a
///   bounded `dd` loop — see [`late_announce_prologue`]), so bytes queued before
///   the announcement are labelled
///   [`LATE_ANNOUNCE_PREMATURE`] and everything after it
///   [`LATE_ANNOUNCE_RECEIVED`]. A blocking read cannot tell those apart: a PTY
///   BUFFERS a premature write and hands it over the moment the agent starts
///   reading, so the payload's text survives the failure and "it arrived" is true
///   either way. That is exactly why #1006 asks for the acted-upon fact rather
///   than the on-screen one.
///
/// ## Shape
///
/// Named `claude` on purpose, as `scheduler/dispatch/014`'s stand-in is: the deck
/// resolves `AgentType::from_command` over the command it was given, so this is
/// the ordinary production shape rather than an anonymous script the deck can
/// vouch for nothing about.
///
/// It emits TWO `SessionStart`s, which is the whole point:
///
/// 1. a `wrapper_fork`-origin one at exec, which RESOLVES AN AGENT TYPE for the
///    pane without announcing a conversation — the same standing the daemon's own
///    card-surfacing start confers (`CARD_SURFACE_SESSION_START_ORIGIN`), and all
///    that today's `agent_type != AgentType::None` readiness gates ask for;
/// 2. the genuine one after the delay — the first event that actually establishes
///    `AppState::pane_hook_session_id` for the pane.
///
/// After announcing it draws Claude Code's prompt box ([`CLAUDE_PROMPT_FRAME`]),
/// which the doorbell waits for in a Claude Code generation that has only
/// started (PRD #1666 part 2). Then it reads stdin forever, logging each line and reporting it
/// back as a `UserPromptSubmit`, so a delivery can genuinely CONFIRM and the
/// card's prompt history becomes the user-altitude evidence.
///
/// `log_name` is written relative to the agent's CWD — pass a bare filename and
/// read it back under the deck's workdir. Returns the executable's path.
///
/// [`write_late_announcing_real_agent`] is the same fixture with a REAL agent as
/// its tail; everything up to the handover is [`late_announce_prologue`], shared
/// between them.
#[cfg(unix)]
#[allow(dead_code)]
pub fn write_late_announcing_agent(
    dir: &Path,
    log_name: &str,
    announce_after_secs: u64,
) -> PathBuf {
    let genuine_start = late_announce_hook(
        r#"{"hook_event_name":"SessionStart","session_id":"genuine-%s"}"#,
        "\"$DOT_AGENT_DECK_PANE_ID\"",
        98,
    );
    let submitted = late_announce_hook(
        r#"{"hook_event_name":"UserPromptSubmit","session_id":"genuine-%s","prompt":"%s"}"#,
        "\"$DOT_AGENT_DECK_PANE_ID\" \"$json_line\"",
        99,
    );
    write_late_announcing_script(
        dir,
        &format!(
            "{prologue}\
             {genuine_start}\
             {CLAUDE_PROMPT_FRAME}\
             while IFS= read -r line; do\n\
             \x20 printf 'received|%s\\n' \"$line\" >> \"$log\"\n\
             \x20 {json_escape}\n\
             \x20 {submitted}\
             done\n",
            prologue = late_announce_prologue(log_name, announce_after_secs),
            json_escape = LATE_ANNOUNCE_JSON_ESCAPE,
        ),
    )
}

/// [`write_late_announcing_agent`] with Claude Code's bracketed-paste submit
/// shape: all lines between `ESC[200~` and `ESC[201~` become one
/// `UserPromptSubmit` event instead of one event per line.
///
/// This is opt-in because existing callers deliberately exercise the older
/// line-at-a-time stand-in. The authoring seeds use it because the deck writes
/// each multi-line seed as one bracketed paste and real Claude Code reports
/// that paste as one turn. The fixture accepts the marker both with its leading
/// ESC byte and in the `[200~` / `[201~` form observed after the fixture PTY's
/// input processing. It logs each marker-free line as `received|…`, then logs
/// `submitted|paste` after the single hook invocation so callers can reconstruct
/// the exact submitted text without weakening duplicate-delivery assertions.
///
/// The paste is JSON-escaped ONCE, when it closes ([`LATE_ANNOUNCE_PASTE_JSON`]),
/// not line by line. Its submit report has to land inside the deck's
/// confirmation floor for Claude Code (`FAST_CONFIRMATION_LATENCY`, 2 s), past
/// which the deck correctly spends its one replacement payload and a caller
/// counting copies sees two. A subshell plus `sed` per line was ~90 fork/execs
/// for a dispatcher seed before the hook could even run, and under a starved
/// runner that alone outran the floor (`prompt/new-pane/017`, measured at 81 of
/// 128 runs red with the CPU oversubscribed). Real Claude Code reports a paste
/// with one hook exec, so the stand-in now costs what the agent it stands in
/// for costs, and no more.
#[cfg(unix)]
#[allow(dead_code)]
pub fn write_late_announcing_paste_agent(
    dir: &Path,
    log_name: &str,
    announce_after_secs: u64,
) -> PathBuf {
    let genuine_start = late_announce_hook(
        r#"{"hook_event_name":"SessionStart","session_id":"genuine-%s"}"#,
        "\"$DOT_AGENT_DECK_PANE_ID\"",
        98,
    );
    let submitted = late_announce_hook(
        r#"{"hook_event_name":"UserPromptSubmit","session_id":"genuine-%s","prompt":"%s"}"#,
        "\"$DOT_AGENT_DECK_PANE_ID\" \"$json_prompt\"",
        99,
    );
    write_late_announcing_script(
        dir,
        &format!(
            "{prologue}\
             {genuine_start}\
             {CLAUDE_PROMPT_FRAME}\
             paste_open=$(printf '\\033[200~')\n\
             paste_close=$(printf '\\033[201~')\n\
             in_paste=0\n\
             json_prompt=''\n\
             raw_prompt=''\n\
             separator=''\n\
             newline='\n'\n\
             while IFS= read -r line; do\n\
             \x20 if [ \"$in_paste\" -eq 0 ]; then\n\
             \x20\x20 case \"$line\" in\n\
             \x20\x20\x20 \"$paste_open\"*) line=${{line#\"$paste_open\"}}; in_paste=1 ;;\n\
             \x20\x20\x20 \"[200~\"*) line=${{line#\"[200~\"}}; in_paste=1 ;;\n\
             \x20\x20 esac\n\
             \x20 fi\n\
             \x20 paste_done=0\n\
             \x20 if [ \"$in_paste\" -eq 1 ]; then\n\
             \x20\x20 case \"$line\" in\n\
             \x20\x20\x20 *\"$paste_close\") line=${{line%\"$paste_close\"}}; paste_done=1 ;;\n\
             \x20\x20\x20 *\"[201~\") line=${{line%\"[201~\"}}; paste_done=1 ;;\n\
             \x20\x20 esac\n\
             \x20 fi\n\
             \x20 printf 'received|%s\\n' \"$line\" >> \"$log\"\n\
             \x20 if [ \"$in_paste\" -eq 1 ]; then\n\
             \x20\x20 raw_prompt=\"${{raw_prompt}}${{separator}}${{line}}\"\n\
             \x20\x20 separator=$newline\n\
             \x20\x20 if [ \"$paste_done\" -eq 1 ]; then\n\
             \x20\x20\x20 {paste_json}\n\
             \x20\x20\x20 {submitted}\
             \x20\x20\x20 printf 'submitted|paste\\n' >> \"$log\"\n\
             \x20\x20\x20 in_paste=0\n\
             \x20\x20\x20 raw_prompt=''\n\
             \x20\x20\x20 json_prompt=''\n\
             \x20\x20\x20 separator=''\n\
             \x20\x20 fi\n\
             \x20 else\n\
             \x20\x20 {json_escape}\n\
             \x20\x20 json_prompt=$json_line\n\
             \x20\x20 {submitted}\
             \x20\x20 printf 'submitted|line\\n' >> \"$log\"\n\
             \x20\x20 json_prompt=''\n\
             \x20 fi\n\
             done\n",
            prologue = late_announce_prologue(log_name, announce_after_secs),
            json_escape = LATE_ANNOUNCE_JSON_ESCAPE,
            paste_json = LATE_ANNOUNCE_PASTE_JSON,
        ),
    )
}

/// PRD #1666 part 3, round 5-wake: an agent stand-in the doorbell can type
/// into. In an e2e build the deck types only into an editor whose screen it has
/// measured, and for tests that is the stand-in profile
/// (`DOT_AGENT_DECK_TEST_COMPOSER_PROFILE=standin`, its contract in
/// `tests/support/inbox_doorbell.rs`). This one puts its terminal in raw mode,
/// draws that profile's rows and logs each line submitted to it to `argv[2]`:
/// with `argv[3]` set to `late`, as [`LATE_ANNOUNCE_RECEIVED`] then
/// `submitted|line`, each submit also reported with a `UserPromptSubmit` hook
/// as Claude Code reports it; with `record`, as the line itself, and a
/// doorbell line also runs `argv[1] inbox fetch` in the pane and appends what
/// it printed.
#[cfg(unix)]
#[allow(dead_code)]
pub const PROFILED_AGENT: &str = r#"import os, sys, tty, termios, json, subprocess, re, select
tty.setraw(0, termios.TCSANOW)
deck, log, style = sys.argv[1], sys.argv[2], sys.argv[3]
ring = re.compile(r'^\([a-z]{6}\) dot-agent-deck: message ')
line = bytearray()
escape = bytearray()
taken = []
def note(text):
    with open(log, 'ab') as f:
        f.write(text + b'\n')
def redraw():
    cols = os.get_terminal_size(0).columns
    content = bytes(line) if line else b'\x1b[2m<empty>\x1b[22m'
    os.write(1, b'\x1b[2J\x1b[HDOORBELL-STANDIN-READY\r\n' + b'W' * cols + b'\r\n\r\n'
             + b''.join(b'SUBMITTED:' + t + b'\r\n' for t in taken[-5:])
             + b'COMPOSER: ' + content)
redraw()
geometry = os.get_terminal_size(0)
while True:
    if os.get_terminal_size(0) != geometry:
        geometry = os.get_terminal_size(0)
        redraw()
    if not select.select([0], [], [], 0.025)[0]:
        continue
    chunk = os.read(0, 4096)
    if not chunk: break
    for c in chunk:
        if escape:
            escape.append(c)
            if len(escape) == 2 and c != 0x5b and c != 0x4f:
                escape.clear()
            elif len(escape) >= 3 and 0x40 <= c <= 0x7e:
                escape.clear()
        elif c == 27:
            escape.append(c)
        elif c == 13:
            value = bytes(line)
            taken.append(value)
            line.clear()
            redraw()
            if style == 'late':
                note(b'received|' + value)
                prompt = {'hook_event_name': 'UserPromptSubmit',
                          'session_id': 'genuine-' + os.environ.get('DOT_AGENT_DECK_PANE_ID', ''),
                          'prompt': value.decode('utf-8', 'replace')}
                subprocess.run([deck, 'hook', '--agent', 'claude-code'], input=json.dumps(prompt).encode(),
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=8)
                note(b'submitted|line')
            else:
                note(value)
                if ring.match(value.decode('utf-8', 'replace')):
                    result = subprocess.run([deck, 'inbox', 'fetch'], capture_output=True, timeout=8)
                    note(result.stdout + result.stderr)
        elif c == 21:
            line.clear()
        elif c in (8, 127):
            if line: line.pop()
        else:
            line.append(c)
    redraw()
"#;

/// Write [`PROFILED_AGENT`] into `dir` and answer its path, which the
/// stand-in profile's binary variable names.
#[cfg(unix)]
#[allow(dead_code)]
pub fn write_profiled_agent(dir: &Path) -> PathBuf {
    let path = dir.join("profiled-agent.py");
    std::fs::write(&path, PROFILED_AGENT).expect("write profiled agent");
    path
}

/// The shell line that hands a recorder shim's pane to [`PROFILED_AGENT`]
/// (`script`), recording to `record` in its `record` style.
#[cfg(unix)]
#[allow(dead_code)]
pub fn exec_profiled_recorder(script: &Path, bin: &str, record: &Path) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    format!(
        "exec python3 {} {} {} record\n",
        quote(&script.to_string_lossy()),
        quote(bin),
        quote(&record.to_string_lossy())
    )
}

/// [`write_late_announcing_paste_agent`]'s prologue and genuine
/// `SessionStart`, then [`PROFILED_AGENT`] in its `late` style as the
/// reader. Answers the command to start, which names the profiled agent's
/// path, and that path. The wrapper it starts is a file named `claude`, since
/// the agent that sets up a deck in a cluster starts only as an agent the
/// deck knows.
#[cfg(unix)]
#[allow(dead_code)]
pub fn write_late_announcing_profiled_agent(
    dir: &Path,
    log_name: &str,
    announce_after_secs: u64,
) -> (String, PathBuf) {
    let genuine_start = late_announce_hook(
        r#"{"hook_event_name":"SessionStart","session_id":"genuine-%s"}"#,
        "\"$DOT_AGENT_DECK_PANE_ID\"",
        98,
    );
    let bin = deck_binary_path();
    let script = write_profiled_agent(dir);
    let quote = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    let shell = write_late_announcing_script(
        dir,
        &format!(
            "{prologue}\
             {genuine_start}\
             exec python3 \"$1\" {bin} \"$log\" late\n",
            prologue = late_announce_prologue(log_name, announce_after_secs),
            bin = quote(bin),
        ),
    );
    let agent = dir.join("claude");
    std::fs::rename(&shell, &agent).expect("name the stand-in after an agent");
    // `exec` all the way down, so the pane's own process is the one that runs
    // the profiled agent's path.
    let command = format!(
        "exec {} {}",
        quote(&agent.to_string_lossy()),
        quote(&script.to_string_lossy())
    );
    (command, script)
}

/// Issue #1006: the same fixture with a REAL agent as its tail — the shape the
/// field environment has (`devbox run agent` → init hooks → `claude`), and the
/// one `prompt/new-pane/016` needs in order to be able to fail at all.
///
/// Identical to [`write_late_announcing_agent`] up to the handover: it declares
/// its agent type at exec, waits `announce_after_secs`, drains and records
/// whatever the deck had already typed, and only THEN `exec`s `command`. It
/// emits no genuine `SessionStart` of its own — the real agent's own hook does
/// that, which is what makes the announcement genuinely late rather than
/// simulated.
///
/// The drain is what gives the test teeth. Without it a premature payload simply
/// sits in the PTY buffer until the real agent starts reading, so the agent acts
/// on it and every user-visible fact looks correct; consuming it is
/// `scheduler/dispatch/015`'s discipline (`write_bootstrap_swallowing_real_claude`),
/// here made non-blocking so the fixture does not hang when — as after issue
/// #1005's fix — there is nothing early to consume.
///
/// **`command` is interpolated RAW into the `exec` line, so the caller owns its
/// quoting.** Raw is deliberate: this is a command LINE, not a filename, and it
/// has to be able to carry arguments — quoting it here would make that
/// impossible. The cost is that a path interpolated into it needs the POSIX
/// single-quote escape (`format!("'{}'", s.replace('\'', r"'\''"))`, the same
/// one [`late_announce_hook`] applies to the binary path): an unescaped `'`, a
/// backtick or a `$` in a resolved path — `/home/o'brien/…`, a vendor dir, an
/// `asdf`/`mise` shim under a branch-named directory — turns this line into
/// arbitrary shell running as the test user in the pane.
#[cfg(unix)]
#[allow(dead_code)]
pub fn write_late_announcing_real_agent(
    dir: &Path,
    log_name: &str,
    announce_after_secs: u64,
    command: &str,
) -> PathBuf {
    write_late_announcing_script(
        dir,
        &format!(
            "{prologue}exec {command}\n",
            prologue = late_announce_prologue(log_name, announce_after_secs),
        ),
    )
}

/// Shell that rewrites `$line` into `$json_line`, safe to interpolate into a
/// JSON **string value**.
///
/// `$line` is agent-visible input, and [`late_announce_hook`] spends it as a
/// `printf` ARGUMENT — which makes it safe as shell (no format interpretation,
/// no word splitting) and says nothing about JSON. A `"`, a `\` or a control
/// character produces a malformed document, and `dot-agent-deck hook` answers a
/// malformed payload by exiting **0** and dropping it silently — so the `|| exit
/// 99` guard cannot see it and the delivery vanishes without a trace. The
/// failure then surfaces one assertion later as "the agent never reported
/// SUBMITTING the seed", pointing at the delivery gate rather than at the
/// fixture that ate the confirmation.
///
/// Escapes `\` then `"` (that order, or the inserted backslashes are escaped
/// twice) and strips control characters, which JSON would require as `\u00XX`
/// and no caller needs. `read -r` already rules out a newline. Structure, not
/// just content: without it a crafted prompt reaches the JSON `session_id` as
/// well as the `prompt` value. Same escape shape as
/// `e2e_dispatcher_mode::write_default_command_config`'s for TOML.
#[cfg(unix)]
const LATE_ANNOUNCE_JSON_ESCAPE: &str = r#"json_line=$(printf '%s' "$line" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e 's/[[:cntrl:]]//g')"#;

/// [`LATE_ANNOUNCE_JSON_ESCAPE`] applied to a whole paste in one pass: the same
/// three per-line edits on `$raw_prompt` (its lines joined by real newlines),
/// then the lines joined with a JSON `\n` escape — the text the line-by-line
/// version built, for two forks instead of two per line. `printf '%s\n'` gives
/// `sed` a terminated last line, so a paste ending in an empty line keeps its
/// trailing `\n`, and `$!N` rather than a bare `N` keeps a one-line paste on BSD
/// `sed`, which drops the pattern space when `N` runs out of input.
#[cfg(unix)]
const LATE_ANNOUNCE_PASTE_JSON: &str = r#"json_prompt=$(printf '%s\n' "$raw_prompt" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e 's/[[:cntrl:]]//g' | sed -e ':a' -e '$!N' -e '$!ba' -e 's/\n/\\n/g')"#;

/// One `dot-agent-deck hook` invocation for the late-announcing fixtures.
///
/// The JSON is printf's FORMAT string here (not its argument, as in
/// [`claude_hook_line`]) so each payload can carry the pane id the daemon
/// injected. The `|| exit` is [`claude_hook_line`]'s discipline and matters for
/// the same reason: `handle_hook` exits 0 on every path it reaches, so a nonzero
/// exit can only be `clap` refusing the argument shape — the fixture then dies
/// loudly instead of quietly becoming a test that proves nothing.
///
/// **The caller owns the JSON safety of every `%s` argument.** `printf`
/// substitutes them verbatim, so a `"` or a `\` in one yields a malformed
/// document — which `dot-agent-deck hook` answers by exiting 0 and dropping it,
/// so the `|| exit` above cannot see it either. Runtime values go through
/// [`LATE_ANNOUNCE_JSON_ESCAPE`] first; `$DOT_AGENT_DECK_PANE_ID` is the deck's
/// own identifier and needs nothing.
#[cfg(unix)]
fn late_announce_hook(json: &str, args: &str, code: u16) -> String {
    let bin = deck_binary_path();
    let quoted_bin = format!("'{}'", bin.replace('\'', r"'\''"));
    format!(
        "printf '{json}' {args} | {quoted_bin} hook --agent claude-code >/dev/null 2>&1 \
         || {{ echo 'dot-agent-deck hook rejected the fixture payload' >&2; exit {code}; }}\n"
    )
}

/// The shared body of both late-announcing fixtures, up to (but not including)
/// the handover to a reader.
///
/// Three steps, in order: declare the agent type with a `wrapper_fork`-origin
/// `SessionStart` (which resolves `AgentType` for the pane while announcing NO
/// conversation — the same standing the daemon's card-surfacing start confers),
/// wait `announce_after_secs`, then NON-BLOCKINGLY drain the pane's own input
/// queue and record the verdict: [`LATE_ANNOUNCE_PREMATURE`] with the bytes, or
/// [`LATE_ANNOUNCE_CLEAN`].
///
/// The drain is bounded and best-effort: a tty holds ~4 KiB, so a payload larger
/// than that leaves the writer blocked and the loop re-reads until it comes up
/// empty or hits its cap. It never needs to be exhaustive — one non-empty chunk
/// already proves the ordering was wrong, which is the only thing a caller
/// asserts on.
///
/// What it detects is early **non-newline** bytes, which is narrower than "any
/// early byte": command substitution strips all trailing newlines and POSIX
/// shells drop NULs, so a premature write made up entirely of line terminators —
/// a bare submit `\r` with no payload behind it — is reported as
/// [`LATE_ANNOUNCE_CLEAN`]. Measured, not inferred: queueing `\r\n\r\n` reports
/// `clean`. Every caller today queues kilobytes of prompt text, so the blind
/// spot is out of reach from here; a future caller pinning the ordering of the
/// submit keystroke ALONE would need a different probe.
///
/// The tty mode is restored on every exit path, not only the reported one: the
/// `trap … EXIT INT TERM` is armed the moment `$saved` exists, so a probe
/// failure (`exit 9x`) or a signal — the harness reaper's `killpg`, a pane
/// close, the lifetime backstop — still leaves the pane's tty canonical. Without
/// it a reader inheriting `-icanon min 0 time 0` gets an immediate-and-forever
/// return on an empty tty and spins.
#[cfg(unix)]
fn late_announce_prologue(log_name: &str, announce_after_secs: u64) -> String {
    let fork_start = late_announce_hook(
        &format!(
            r#"{{"hook_event_name":"SessionStart","session_id":"boot-%s","metadata":{{"{key}":"{origin}"}}}}"#,
            key = dot_agent_deck::event::SESSION_START_ORIGIN_METADATA_KEY,
            origin = dot_agent_deck::event::WRAPPER_FORK_SESSION_START_ORIGIN,
        ),
        "\"$DOT_AGENT_DECK_PANE_ID\"",
        97,
    );
    // The caller's `log_name` reaches a shell, so it is single-quoted with the
    // POSIX escape rather than interpolated raw — the same treatment
    // `late_announce_hook` gives the binary path. Both callers pass a literal
    // today, but the natural next one is a `format!("late-{…}.log")` over a
    // path component, and a `'` in one would end the string and run the rest as
    // shell in the pane. Every later use of `$log` is already quoted.
    let quoted_log = format!("'{}'", log_name.replace('\'', r"'\''"));
    format!(
        "#!/bin/sh\n\
         log={quoted_log}\n\
         {fork_start}\
         sleep {announce_after_secs}\n\
         saved=$(stty -g) || {{ printf 'probe-failed|stty -g\\n' >> \"$log\"; exit 90; }}\n\
         trap 'stty \"$saved\" 2>/dev/null' EXIT INT TERM\n\
         stty -icanon min 0 time 0 || {{ printf 'probe-failed|stty raw\\n' >> \"$log\"; exit 91; }}\n\
         early=''\n\
         chunks=0\n\
         while [ \"$chunks\" -lt 16 ]; do\n\
         \x20 chunk=$(dd bs=4096 count=1 2>/dev/null) \
         || {{ printf 'probe-failed|dd\\n' >> \"$log\"; exit 92; }}\n\
         \x20 [ -n \"$chunk\" ] || break\n\
         \x20 early=\"$early$chunk\"\n\
         \x20 chunks=$((chunks + 1))\n\
         done\n\
         stty \"$saved\" || {{ printf 'probe-failed|stty restore\\n' >> \"$log\"; exit 93; }}\n\
         if [ -n \"$early\" ]; then\n\
         \x20 printf 'premature|%s\\n' \"$early\" >> \"$log\"\n\
         else\n\
         \x20 printf 'clean\\n' >> \"$log\"\n\
         fi\n"
    )
}

/// Write `body` as an executable named `claude`, so `AgentType::from_command`
/// resolves it exactly as it resolves a production `default_command`.
///
/// `0o700`, not `0o755`: only the owner ever execs it, and the harness hardened
/// its temp tree to owner-only for issue #358's reason (474 of 521 leftovers
/// were world-traversable). The `0o700` parent already makes the file
/// unreachable by anyone else, so this costs nothing and keeps one rule.
#[cfg(unix)]
fn write_late_announcing_script(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("claude");
    std::fs::write(&path, body).expect("write late-announcing fixture");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
        .expect("chmod late-announcing fixture");
    path
}

/// The recorder line the deck's own Codex metadata probe produces.
///
/// PRD #20 §4.2.1: the deck records SCOPED, hash-pinned trust for its own Codex
/// hooks, and the hashes come from Codex itself — `codex app-server` answering a
/// `hooks/list` JSON-RPC request at startup. So a PATH `codex` recorder shim logs
/// this line whenever a deck/daemon starts on a machine where `codex` resolves.
/// It is a metadata probe, NOT an agent launch.
#[allow(dead_code)]
pub const CODEX_TRUST_PROBE_LAUNCH: &str = "BARE codex app-server";

/// The lines a `codex`/`dot-agent-deck` PATH recorder logged, with the deck's own
/// [`CODEX_TRUST_PROBE_LAUNCH`] metadata probe filtered out — i.e. only the lines
/// that represent an actual AGENT launch.
///
/// Launch-path assertions ("a Codex pane always launches through the wrapper, never
/// bare") are about how the agent was launched, so they must not trip over the
/// deck's startup `codex app-server` probe. A genuine bare-Codex *agent* launch has
/// the pane's own argv (or none at all) and is still reported here.
#[allow(dead_code)]
pub fn recorded_agent_launches(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && *line != CODEX_TRUST_PROBE_LAUNCH)
        .map(str::to_string)
        .collect()
}

/// Poll until `name` no longer appears in the file at `path` (e.g. a schedule
/// definition removed from `schedules.toml`), or the timeout elapses.
#[allow(dead_code)]
pub fn wait_for_schedule_absent_from_file(path: &Path, name: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let absent = match std::fs::read_to_string(path) {
            Ok(s) => !s.contains(name),
            Err(_) => true, // file gone entirely → definitely absent
        };
        if absent {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Bounded poll for a filesystem path to appear. Kept in `common` so e2e test
/// bodies don't carry a raw sleep loop (linkage-check Decision 21).
#[allow(dead_code)]
pub fn wait_for_path(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    path.exists()
}

/// Human description of what `path` holds *right now* — missing, unreadable,
/// or its exact contents. Used by the content-polling waiters below so a
/// timeout says whether the file never appeared, appeared empty, or simply
/// carried the wrong text.
#[allow(dead_code)]
fn describe_file(path: &Path) -> String {
    describe_read(path, std::fs::read_to_string(path))
}

/// Async sibling of [`describe_file`], so an async waiter's timeout path does
/// not do a blocking read on a runtime worker.
#[allow(dead_code)]
async fn describe_file_async(path: &Path) -> String {
    describe_read(path, tokio::fs::read_to_string(path).await)
}

#[allow(dead_code)]
fn describe_read(path: &Path, read: std::io::Result<String>) -> String {
    match read {
        Ok(contents) => format!("{} contains {contents:?}", path.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            format!("{} does not exist{}", path.display(), misplaced_note(path))
        }
        Err(e) => format!("{} is unreadable: {e}", path.display()),
    }
}

/// PRD #1666: where a file named like the missing `expected` turned up instead,
/// so a real agent that wrote its sentinel in the wrong directory reads as
/// MISPLACED work rather than missing work. Empty when none is found.
///
/// The candidates are the places an agent was measured or can be expected to
/// mistake for its working directory: each ancestor of `expected`'s directory
/// (one level up was the measured case: a model inferred its directory from
/// the deck binary's path), the directory two levels above the contained deck
/// binary, and the checkout (`CARGO_MANIFEST_DIR`). A file found there may be
/// an earlier run's leftover, which the note's "may" leaves open; it is a
/// diagnostic, never an assertion.
#[allow(dead_code)]
pub fn misplaced_note(expected: &Path) -> String {
    let mut extra: Vec<PathBuf> = Vec::new();
    if let Some(dir) = contained_deck_binary().parent().and_then(Path::parent) {
        extra.push(dir.to_path_buf());
    }
    extra.push(checkout_root().to_path_buf());
    misplaced_note_among(expected, &extra)
}

/// [`misplaced_note`] with the non-ancestor candidates passed in — the seam its
/// fast-tier unit test drives, with no deck binary to resolve.
pub(crate) fn misplaced_note_among(expected: &Path, extra: &[PathBuf]) -> String {
    let Some(name) = expected.file_name() else {
        return String::new();
    };
    let mut dirs: Vec<PathBuf> = expected
        .parent()
        .into_iter()
        .flat_map(Path::ancestors)
        .skip(1)
        .take(4)
        .map(Path::to_path_buf)
        .collect();
    dirs.extend(extra.iter().cloned());
    let mut found: Vec<String> = Vec::new();
    for dir in dirs {
        let candidate = dir.join(name);
        if candidate != expected && candidate.is_file() {
            let shown = candidate.display().to_string();
            if !found.contains(&shown) {
                found.push(shown);
            }
        }
    }
    if found.is_empty() {
        String::new()
    } else {
        format!(
            "; MISPLACED: a file of that name is at {} — the agent may have written it \
             outside its working directory",
            found.join(", ")
        )
    }
}

/// Bounded poll until `path` is readable AND `matches` accepts its contents.
/// `Ok(())` on match; on timeout, `Err(`[`describe_file`]`)`.
///
/// Prefer this over [`wait_for_path`] + an immediate `read_to_string` whenever
/// the assertion is about the file's CONTENTS. An agent that writes a sentinel
/// with a shell redirect — `printf 'X' > sentinel.txt` — has the shell CREATE
/// the file before `printf` writes into it, so a reader that waits only for
/// EXISTENCE can win the race and observe an empty string (PRD #225; this is
/// exactly how `orchestration/delegate/009` failed in-suite while passing in
/// isolation). Polling the content closes that window.
#[allow(dead_code)]
fn wait_for_file_matching(
    path: &Path,
    timeout: Duration,
    matches: impl Fn(&str) -> bool,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(contents) = std::fs::read_to_string(path)
            && matches(&contents)
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(describe_file(path));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Bounded poll until `path`'s TRIMMED contents equal `expected` exactly.
/// See [`wait_for_file_matching`] for why content — not existence — is polled.
#[allow(dead_code)]
pub fn wait_for_file_trimmed_eq(
    path: &Path,
    expected: &str,
    timeout: Duration,
) -> Result<(), String> {
    wait_for_file_matching(path, timeout, |contents| contents.trim() == expected)
}

/// Bounded poll until `path`'s contents contain `needle`. The bounded,
/// non-panicking sibling of [`wait_for_file_contains`] (which is pinned to the
/// harness-wide [`WAIT_TIMEOUT`]); see [`wait_for_file_matching`] for why
/// content — not existence — is polled.
#[allow(dead_code)]
pub fn wait_for_file_containing(
    path: &Path,
    needle: &str,
    timeout: Duration,
) -> Result<(), String> {
    wait_for_file_matching(path, timeout, |contents| contents.contains(needle))
}

/// Bounded poll until `path` holds at least `want` COMPLETE — i.e.
/// newline-terminated — lines. For PATH recorder shims that append one line per
/// exec (`printf '…\n' >> "$RECORD"`), which is how the launch-shape tests
/// observe what was actually launched.
///
/// Counts newline terminators rather than [`str::lines`] deliberately:
/// `lines()` also counts a half-written trailing line, so a reader using it can
/// return the instant the shell has created the file and still read an
/// incomplete record. That is the same race [`wait_for_file_matching`]
/// documents, one level up.
#[allow(dead_code)]
pub fn wait_for_file_lines(path: &Path, want: usize, timeout: Duration) -> Result<(), String> {
    wait_for_file_matching(path, timeout, |contents| {
        contents.matches('\n').count() >= want
    })
}

/// Async sibling of [`wait_for_file_matching`], for an async e2e `_inner`
/// body: the sync poll sleeps on the calling thread, which inside a tokio
/// test parks a runtime worker for the whole wait (up to minutes for a
/// real-agent sentinel), starving the daemon tasks the test is waiting on.
/// Same contract — `Ok(())` once `path` is readable AND `matches` accepts its
/// contents, `Err(`[`describe_file_async`]`)` on timeout — and the same reason to
/// prefer it over [`wait_for_path_async`] + an immediate read: a shell
/// redirect creates the file before the write lands (issue #244).
#[allow(dead_code)]
pub async fn wait_for_file_matching_async(
    path: &Path,
    timeout: Duration,
    matches: impl Fn(&str) -> bool,
) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Ok(contents) = tokio::fs::read_to_string(path).await
            && matches(&contents)
        {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(describe_file_async(path).await);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Async sibling of [`wait_for_file_trimmed_eq`]: bounded poll until `path`'s
/// TRIMMED contents equal `expected` exactly.
#[allow(dead_code)]
pub async fn wait_for_file_trimmed_eq_async(
    path: &Path,
    expected: &str,
    timeout: Duration,
) -> Result<(), String> {
    wait_for_file_matching_async(path, timeout, |contents| contents.trim() == expected).await
}

/// Async sibling of [`wait_for_file_containing`]: bounded poll until `path`'s
/// contents contain `needle`.
#[allow(dead_code)]
pub async fn wait_for_file_containing_async(
    path: &Path,
    needle: &str,
    timeout: Duration,
) -> Result<(), String> {
    wait_for_file_matching_async(path, timeout, |contents| contents.contains(needle)).await
}

/// Blocking `read_exact` bounded by a wall-clock `deadline`, tolerating the
/// per-read timeout set on the stream. Returns `Err` on EOF / hard error / the
/// deadline passing before the buffer fills.
#[cfg(unix)]
#[allow(dead_code)]
fn read_exact_with_deadline(
    stream: &mut std::os::unix::net::UnixStream,
    buf: &mut [u8],
    deadline: Instant,
) -> std::io::Result<()> {
    use std::io::Read;
    let mut filled = 0;
    while filled < buf.len() {
        if Instant::now() >= deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "deadline elapsed mid-frame",
            ));
        }
        match stream.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "eof",
                ));
            }
            Ok(n) => filled += n,
            Err(ref e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Poll `cond` until it returns `true` or `timeout` elapses; returns the final
/// value. Decision 21: bounded polling lives in `common`, never in an
/// `e2e_*.rs` body (which forbids raw `sleep`).
#[allow(dead_code)]
pub fn wait_until<F: Fn() -> bool>(timeout: Duration, cond: F) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    cond()
}

/// Whether `pid` is still a live (non-exited) process. A reaped pid is gone,
/// and so is a zombie: an exited pid nobody has reaped yet — under a
/// sub-reaper, or the caller's own child before it calls `Child::wait` — reads
/// as exited, so a test may poll its own child with this. Linux reads the
/// state from `/proc`, macOS from `proc_pidinfo` (issue #1565: a bare
/// `kill(pid, 0)` succeeds on a zombie, which is how #397's wrapper read as
/// alive 15 s after it exited). Other Unixes still fall back to that
/// zombie-blind `kill(pid, 0)` probe; the test suite runs on neither.
#[cfg(unix)]
#[allow(dead_code)]
pub fn process_running(pid: i32) -> bool {
    let stat_path = format!("/proc/{pid}/stat");
    match std::fs::read_to_string(&stat_path) {
        Ok(stat) => match stat.rfind(')') {
            // `/proc/<pid>/stat` is `pid (comm) STATE ...`; comm may contain
            // spaces/parens, so the state char follows the last ')'.
            Some(idx) => !stat[idx + 1..].trim_start().starts_with('Z'),
            None => true,
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if Path::new("/proc").is_dir() {
                false // Linux: no /proc entry → the pid is gone.
            } else {
                process_running_without_proc(pid)
            }
        }
        Err(_) => true,
    }
}

/// [`process_running`] where there is no `/proc`. On macOS `proc_pidinfo`
/// reports the BSD process status, so a zombie (`SZOMB`) reads as exited.
/// Passing `1` as its `arg` asks xnu to look zombies up as well; if it does
/// not find one, `ESRCH` is the answer for a zombie and a reaped pid alike.
#[cfg(target_os = "macos")]
fn process_running_without_proc(pid: i32) -> bool {
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: a zeroed `proc_bsdinfo` is a valid out-buffer of `size` bytes.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let filled = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            1,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    if filled == size {
        return info.pbi_status != libc::SZOMB;
    }
    if std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
        return false;
    }
    // Any other refusal says nothing about the pid's state; keep the old probe.
    // SAFETY: kill(pid, 0) only probes existence/permission.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn process_running_without_proc(pid: i32) -> bool {
    // SAFETY: kill(pid, 0) only probes existence/permission.
    unsafe { libc::kill(pid, 0) == 0 }
}

// ---------------------------------------------------------------------------
// PRD #201 M4 — in-process daemon + real-agent polling helpers
// ---------------------------------------------------------------------------
//
// The real-`pi` orchestrator e2e (`e2e_pi_orchestrator.rs`) needs the SAME
// in-process daemon setup `e2e_delegate_work_done_chain.rs` uses (its hook loop
// routes the extension's `delegate` / `work-done` / `agent-event` frames and
// re-broadcasts `AgentEvent`s), plus a few `sleep`-based polls. Those polls live
// HERE in `common` — not in an `e2e_*.rs` body — so linkage-check Decision 21
// (no raw sleeps in e2e test bodies) is satisfied by construction, exactly as
// the `DaemonProc` harness above does for the headless daemon-serve tests.

/// Serializes the socket-bind window for [`spawn_inprocess_daemon`] (mirrors the
/// bind lock in the daemon-spawning e2e tests).
static INPROC_BIND_LOCK: Mutex<()> = Mutex::new(());

/// An in-process `dot-agent-deck` daemon: its hook loop ingests `delegate` /
/// `work-done` / `agent-event` frames over the hook socket and re-broadcasts
/// `AgentEvent`s on [`event_tx`](Self::event_tx). Drop aborts the loop and shuts
/// down every spawned PTY.
#[allow(dead_code)]
pub struct InProcDaemon {
    _dir: tempfile::TempDir,
    /// Shared app state — populate the orchestration maps the delegate /
    /// work-done handlers read.
    pub state: dot_agent_deck::state::SharedState,
    /// The PTY registry — spawn real agent panes into it.
    pub registry: std::sync::Arc<dot_agent_deck::agent_pty::AgentPtyRegistry>,
    /// The daemon-wide broadcast — subscribe to observe re-broadcast events.
    pub event_tx: tokio::sync::broadcast::Sender<dot_agent_deck::event::BroadcastMsg>,
    /// Hand this to spawned agents as `DOT_AGENT_DECK_SOCKET`.
    pub hook_path: PathBuf,
    /// The streaming-attach socket (`AttachRequest`/`AttachResponse`, e.g.
    /// `ListAgents`). Hand this to a CLI subprocess as
    /// `DOT_AGENT_DECK_ATTACH_SOCKET` for a real-binary integration test
    /// against this in-process daemon (this feature's `daemon status`).
    pub attach_path: PathBuf,
    /// Issue #2531: the state directory this daemon keeps its work journal,
    /// launch records, inbox spool and retained reports under — inside this
    /// daemon's own tempdir, never the developer's.
    pub state_dir: PathBuf,
    handle: tokio::task::JoinHandle<()>,
}

/// PRD #1885: the state dir every in-process daemon of this test process keeps
/// its approval store under (one per process, as the store's location is).
#[cfg(unix)]
fn inproc_trust_state_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = harness_temp_root().join("inproc-trust-state");
        std::fs::create_dir_all(&dir).expect("create the in-process trust state dir");
        dir
    })
}

#[cfg(unix)]
#[allow(dead_code)]
impl InProcDaemon {
    /// PRD #1885: approve every orchestration of the project at `dir` through
    /// the real `trust approve <dir> --yes`, into the store this process's
    /// in-process daemons read. Panics when the approval fails.
    pub fn approve_project_trust(&self, dir: &Path) {
        let state = inproc_trust_state_dir().to_string_lossy().into_owned();
        let home = self._dir.path().to_string_lossy().into_owned();
        let mut env = vec![
            ("DOT_AGENT_DECK_STATE_DIR".to_string(), state),
            ("HOME".to_string(), home),
        ];
        if let Ok(path) = std::env::var("PATH") {
            env.push(("PATH".to_string(), path));
        }
        approve_project_trust_with(contained_deck_binary(), dir, env);
    }
}

#[allow(dead_code)]
impl Drop for InProcDaemon {
    fn drop(&mut self) {
        self.handle.abort();
        self.registry.shutdown_all();
    }
}

/// How long [`spawn_inprocess_daemon`] waits for each of its daemon's sockets
/// to accept a connection. Each wait returns at the first successful connect,
/// so this bounds only a run in which the socket is late. It was 5 s, which an
/// IO-starved box overran: during PR #1684's `cargo test-fast` four
/// `daemon_status` tests panicked on the attach socket at `io full` 54.8% of
/// the window and a 1-minute load of 41 on 16 CPUs, and all four passed when
/// rerun alone. Between the hook bind and the attach bind the daemon writes
/// its state and loads schedules synchronously, which is disk work that
/// starvation stretches. PRD #1258 met the same overrun on the hook wait:
/// `agent_event_007`/`008` went red at a 1-minute load of 143 on 16 CPUs (cpu
/// PSI 98%) and passed once the box recovered. It is a flat ceiling rather than
/// a `load_scaled(5 s)` one because 30 s is already the largest value that
/// scaling could reach (`MAX_LOAD_FACTOR` is 6).
#[cfg(unix)]
#[allow(dead_code)]
pub const INPROC_DAEMON_READY_TIMEOUT: Duration = Duration::from_secs(30);

/// Bring up an in-process daemon and block until its hook and attach sockets accept
/// connections (so an agent's first CLI call can't race startup). Mirrors
/// `e2e_delegate_work_done_chain.rs::spawn_daemon`, centralized so the readiness
/// poll lives in `common`.
#[cfg(unix)]
#[allow(dead_code)]
pub async fn spawn_inprocess_daemon() -> InProcDaemon {
    use dot_agent_deck::daemon::{Daemon, run_daemon_with};

    init_test_env();
    // PRD #1885: this daemon runs in the test process, whose own state dir is
    // the developer's. Point its approval store at a per-process harness dir,
    // so no test reads or writes the developer's approvals; a test approves a
    // project into it with `InProcDaemon::approve_project_trust`.
    let _ = dot_agent_deck::project_trust::TrustStore::use_state_dir_for_this_process(
        inproc_trust_state_dir().to_path_buf(),
    );

    // Issue prageethw/dot-agent-deck#253 round-4 verification, finding 1: `handle_delegate` run
    // through this in-process daemon executes in THIS test process, not the
    // deck's — so `binary_name()` would (correctly, for that process) name
    // this libtest binary, and a generated `work-done` command would hand a
    // real worker `<libtest binary> work-done …`, which libtest reads as a
    // test-name filter rather than the deck's CLI. Inject the real built
    // deck binary's path so `binary_name()` names it instead — through the
    // contained link (PRD #1666), so that path is not the checkout's either. `#[cfg]`'d
    // rather than unconditional: this file is also compiled into fast-tier
    // (non-`e2e`) test binaries such as `daemon_status.rs` and
    // `delegate_prompt_injection.rs`, where `set_test_current_exe_override`
    // does not exist in the linked library at all (CLAUDE.md rule 5 — see
    // that function's doc for why it's `e2e`-gated in the first place).
    #[cfg(feature = "e2e")]
    dot_agent_deck::platform::paths::set_test_current_exe_override(
        contained_deck_binary().to_path_buf(),
    );

    let (dir, hook_path, attach_path) = {
        let _g = INPROC_BIND_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = race_safe_tempdir();
        let hook = dir.path().join("hook.sock");
        let attach = dir.path().join("attach.sock");
        (dir, hook, attach)
    };
    // Issue #2531: this daemon runs in the test process, whose own state
    // directory resolves beneath `/dev/null` (`child_lifetime_bound`'s
    // constructor) — and resolved to the developer's real one before that,
    // which is how fixture orchestrations reached their Interrupted work list.
    // Give it one of its own, beside its sockets.
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).expect("create the in-process daemon's state dir");
    harden_dir_0700(&state_dir);

    let state: dot_agent_deck::state::SharedState = std::sync::Arc::new(tokio::sync::RwLock::new(
        dot_agent_deck::state::AppState::default(),
    ));
    let daemon = Daemon::with_attach(state.clone(), attach_path.clone())
        .with_idle_shutdown(None)
        .with_lock_dir_override(lock_dir_path())
        .with_state_dir_override(Some(state_dir.clone()));
    let registry = daemon.pty_registry.clone();
    let event_tx = daemon.event_tx.clone();

    let hook_for_daemon = hook_path.clone();
    let handle = tokio::spawn(async move {
        let _ = run_daemon_with(&hook_for_daemon, daemon).await;
    });

    // A daemon task getting going, not a behaviour: both readiness waits below
    // take the larger of `daemon_task_start_budget` (load-scaled) and
    // `INPROC_DAEMON_READY_TIMEOUT` (a flat floor). They were flat 5 s
    // ceilings, and all nine `pane_restart` tests failed together at the attach
    // one in a `test-fast` run under `/proc/pressure/io full` 89% — the attach
    // listener binds behind a synchronous `LoadedSchedules::load()`, so an I/O
    // stall lands squarely in the gap between the two sockets. Each wait
    // returns the instant its socket accepts, so an idle box pays nothing for
    // the headroom.
    let budget = daemon_task_start_budget().max(INPROC_DAEMON_READY_TIMEOUT);
    let deadline = tokio::time::Instant::now() + budget;
    let mut ready = false;
    while tokio::time::Instant::now() < deadline {
        if hook_path.exists() && tokio::net::UnixStream::connect(&hook_path).await.is_ok() {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        ready,
        "in-process daemon hook socket {} was not accepting connections within {budget:?}",
        hook_path.display()
    );

    // Issue #954: and the ATTACH socket too, because this function hands one
    // out. `run_daemon_with` binds the hook endpoint near its top and the attach
    // listener some way further down — after a `state` write, a synchronous
    // `LoadedSchedules::load()` and three `tokio::spawn`s — so the hook
    // handshake above says nothing about whether `attach_path` is connectable
    // yet. Returning while it is not hands the caller an address whose failure
    // mode is an instant `ENOENT` from `DaemonClient::connect`, which surfaces
    // wherever that client's error happens to be read rather than here.
    //
    // Measured on a 16-core box at `/proc/pressure/io full avg60 = 51`, over 12
    // cold processes: the attach socket was already accepting every time, within
    // 60-175 us of this readiness loop's first successful hook connect — so this
    // is not the cause of #954's reported failures and is not offered as one.
    // It is the same *shape* as the cause, and closing it is what stops a
    // harness-sized version of that bug being written next. `daemon_status.rs`
    // had already hand-rolled this wait for its own calls; the other consumer,
    // `delegate_respawn_recovery.rs`, had not, and nothing said it had to.
    let attach_deadline = tokio::time::Instant::now() + budget;
    let mut attach_ready = false;
    while tokio::time::Instant::now() < attach_deadline {
        if tokio::net::UnixStream::connect(&attach_path).await.is_ok() {
            attach_ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        attach_ready,
        "in-process daemon attach socket {} was not accepting connections within {budget:?}",
        attach_path.display()
    );

    InProcDaemon {
        _dir: dir,
        state,
        registry,
        event_tx,
        hook_path,
        attach_path,
        state_dir,
        handle,
    }
}

/// Poll a spawned agent's PTY snapshot until its byte length stops growing for
/// `quiet` (with a minimum settle since first output), i.e. an interactive agent
/// has finished rendering its boot UI and is input-ready. Delegating only after
/// readiness keeps a daemon-injected prompt from being dropped mid-boot. Ported
/// from `e2e_delegate_work_done_chain.rs::wait_until_worker_ready`.
#[allow(dead_code)]
pub async fn wait_until_agent_output_settled(
    registry: &dot_agent_deck::agent_pty::AgentPtyRegistry,
    agent_id: &str,
    quiet: Duration,
    timeout: Duration,
) {
    let start = tokio::time::Instant::now();
    let deadline = start + timeout;
    let min_since_first_output = Duration::from_secs(6);
    let mut last_len = 0usize;
    let mut first_output_at: Option<tokio::time::Instant> = None;
    let mut stable_since = start;
    loop {
        let len = registry.snapshot(agent_id).map(|s| s.len()).unwrap_or(0);
        if len > 0 && first_output_at.is_none() {
            first_output_at = Some(tokio::time::Instant::now());
        }
        if len != last_len {
            last_len = len;
            stable_since = tokio::time::Instant::now();
        } else if let Some(first) = first_output_at
            && stable_since.elapsed() >= quiet
            && first.elapsed() >= min_since_first_output
        {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Async poll for `path` to exist, up to `timeout` (the async sibling of the
/// sync [`wait_for_path`], for use inside an async e2e `_inner` body without
/// blocking a runtime worker thread on a long wait).
#[allow(dead_code)]
pub async fn wait_for_path_async(path: &Path, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if path.exists() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Poll a spawned agent's PTY snapshot until the *rendered* screen contains
/// `needle`, returning `(found, rendered_screen)`. The raw PTY byte stream is
/// replayed through a `vt100` grid first, so a streamed/redrawn reply (an agent
/// prints token-by-token with cursor moves) is matched on its final rendered
/// state rather than on raw, escape-interleaved bytes. Ported from
/// `e2e_delegate_work_done_chain.rs::wait_for_rendered_text` so the poll lives
/// in `common` (Decision 21).
#[allow(dead_code)]
pub async fn wait_for_rendered_agent_text(
    registry: &dot_agent_deck::agent_pty::AgentPtyRegistry,
    agent_id: &str,
    needle: &str,
    timeout: Duration,
) -> (bool, String) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let snap = registry.snapshot(agent_id).unwrap_or_default();
        let mut parser = dot_agent_deck::vt_grid::parser(40, 120, 0);
        parser.process(&snap);
        let screen = parser.screen().contents();
        if screen.contains(needle) {
            return (true, screen);
        }
        if tokio::time::Instant::now() >= deadline {
            return (false, screen);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// A background collector of an in-process daemon's re-broadcast `AgentEvent`s.
/// Subscribe (via [`start`](Self::start)) BEFORE spawning the agent whose events
/// you want, so its first status report can't be missed. Drop aborts the reader.
/// The async [`wait_for`](Self::wait_for) poll lives here (Decision 21).
#[allow(dead_code)]
pub struct BroadcastEventLog {
    events: std::sync::Arc<Mutex<Vec<dot_agent_deck::event::AgentEvent>>>,
    handle: tokio::task::JoinHandle<()>,
}

#[allow(dead_code)]
impl Drop for BroadcastEventLog {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[allow(dead_code)]
impl BroadcastEventLog {
    /// Subscribe to `event_tx` and drain `AgentEvent`s into a shared buffer.
    pub fn start(
        event_tx: &tokio::sync::broadcast::Sender<dot_agent_deck::event::BroadcastMsg>,
    ) -> Self {
        use dot_agent_deck::event::BroadcastMsg;
        use tokio::sync::broadcast::error::RecvError;

        let mut rx = event_tx.subscribe();
        let events =
            std::sync::Arc::new(Mutex::new(Vec::<dot_agent_deck::event::AgentEvent>::new()));
        let sink = std::sync::Arc::clone(&events);
        let handle = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(BroadcastMsg::Event(ev)) => sink.lock().unwrap().push(ev),
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                }
            }
        });
        Self { events, handle }
    }

    /// Block until a collected `AgentEvent` satisfies `pred`, returning a clone,
    /// or `None` on timeout.
    pub async fn wait_for(
        &self,
        pred: impl Fn(&dot_agent_deck::event::AgentEvent) -> bool,
        timeout: Duration,
    ) -> Option<dot_agent_deck::event::AgentEvent> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Some(ev) = self
                .events
                .lock()
                .unwrap()
                .iter()
                .find(|e| pred(e))
                .cloned()
            {
                return Some(ev);
            }
            if tokio::time::Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

// The harness's own unit tests (issues #806, #2083). Since the harness became
// its own crate, `cfg(test)` here is true only in this crate's unit-test
// binary, so they compile and run once per tier — `cargo test-fast` runs them
// through `--workspace`. The note at the head of the file has the rule for
// what belongs there.
#[cfg(test)]
mod harness_unit_tests;

/// Raw input to one agent the way a client that is NOT the TUI writes it — the
/// desktop's terminal bridge (`desktop/src-tauri/src/terminal.rs` `write`):
/// one long-lived attach stream, one `KIND_STREAM_IN` frame per write, bytes
/// untranslated (PRD #1541). Output is drained on a thread so the daemon
/// never stalls on this client. Unlike [`TuiDeck::send_keys`] nothing passes
/// through the TUI's own key handling.
///
/// The timed writes live here rather than in an `e2e_*.rs` body because a
/// pause between two writes is part of what is being written — an agent's
/// served interrupt carries one between its steps — and Decision 21 keeps
/// every sleep in `common`.
///
/// Dropping it closes the connection and joins the drain thread, so a test
/// that attaches leaves neither a thread nor a daemon-side connection behind.
#[cfg(unix)]
pub struct AttachInput {
    stream: std::os::unix::net::UnixStream,
    stop: Arc<AtomicBool>,
    drain: Option<JoinHandle<()>>,
}

#[cfg(unix)]
impl AttachInput {
    pub fn attach(socket: &Path, agent_id: &str) -> Self {
        use dot_agent_deck::daemon_protocol::{AttachRequest, KIND_REQ};
        let mut stream =
            std::os::unix::net::UnixStream::connect(socket).expect("connect to the attach socket");
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .expect("set write timeout");
        let request = AttachRequest::AttachStream {
            id: agent_id.to_string(),
            rows: None,
            cols: None,
            geometry_updates: false,
            client_id: None,
            shown: None,
        };
        let payload = serde_json::to_vec(&request).expect("serialize AttachStream");
        let mut header = [0u8; 5];
        header[0] = KIND_REQ;
        header[1..].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        stream
            .write_all(&header)
            .expect("write AttachStream header");
        stream
            .write_all(&payload)
            .expect("write AttachStream payload");
        stream.flush().expect("flush AttachStream");
        let mut reader = stream.try_clone().expect("clone the attach stream");
        // `shutdown` in `Drop` is what ends this read; the timeout only bounds
        // the join should a platform not wake a blocked read on shutdown.
        reader
            .set_read_timeout(Some(Duration::from_millis(200)))
            .expect("set read timeout");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_reader = Arc::clone(&stop);
        let drain = std::thread::spawn(move || {
            let mut sink = [0u8; 8192];
            while !stop_reader.load(Ordering::Relaxed) {
                match reader.read(&mut sink) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock
                                | std::io::ErrorKind::TimedOut
                                | std::io::ErrorKind::Interrupted
                        ) => {}
                    Err(_) => break,
                }
            }
        });
        Self {
            stream,
            stop,
            drain: Some(drain),
        }
    }

    /// One `KIND_STREAM_IN` frame carrying `bytes`.
    pub fn write(&mut self, bytes: &str) {
        use dot_agent_deck::daemon_protocol::KIND_STREAM_IN;
        let mut header = [0u8; 5];
        header[0] = KIND_STREAM_IN;
        header[1..].copy_from_slice(&(bytes.len() as u32).to_be_bytes());
        self.stream
            .write_all(&header)
            .expect("write STREAM_IN header");
        self.stream
            .write_all(bytes.as_bytes())
            .expect("write STREAM_IN payload");
        self.stream.flush().expect("flush STREAM_IN");
    }

    /// Each `(bytes, pause)` as its own write, in order, waiting `pause` after
    /// it before the next.
    pub fn write_steps<'a>(&mut self, steps: impl IntoIterator<Item = (&'a str, Duration)>) {
        for (bytes, pause) in steps {
            self.write(bytes);
            std::thread::sleep(pause);
        }
    }
}

/// How long dropping an [`AttachInput`] waits for the daemon to end the
/// connection after this client ended its writes, before closing it outright.
#[cfg(unix)]
const ATTACH_CLOSE_GRACE: Duration = Duration::from_secs(2);

#[cfg(unix)]
impl Drop for AttachInput {
    fn drop(&mut self) {
        // The write half first: the daemon reads every frame this client
        // sent, then the end of the stream, and ends the connection itself.
        // Shutting both halves at once failed the daemon's own writes with
        // `EPIPE` (its attach reply comes before it reads any input), and it
        // then dropped the connection unread: a drop right after a `write`
        // lost that write (PRD #1666 part 3, Q35-22: S-22's refusal checks
        // type into the pane and drop the attach before asserting the echo).
        // The drain thread reads until the daemon closes, within the grace.
        let _ = self.stream.shutdown(std::net::Shutdown::Write);
        let deadline = std::time::Instant::now() + ATTACH_CLOSE_GRACE;
        while self.drain.as_ref().is_some_and(|d| !d.is_finished())
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.stop.store(true, Ordering::Relaxed);
        // Shutting the socket down, not just dropping this half, is what
        // closes it: the drain thread holds a clone of the same socket.
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
        if let Some(drain) = self.drain.take() {
            let _ = drain.join();
        }
    }
}

/// PRD #1885: approve every orchestration of the config in `dir`, through the
/// real store API, for an IN-PROCESS test whose subject is not the approval —
/// the daemon's unattended paths (delegate to a `clear = true` role, `pane
/// restart`, `pane spawn`, a dispatch, a prepared start) refuse an unapproved
/// one. The store is pointed at a per-process directory under the harness root
/// first, so a test never reads or writes the developer's own approvals. A
/// subprocess deck has its own `DOT_AGENT_DECK_STATE_DIR`, and is approved
/// through the CLI instead.
#[allow(dead_code)]
pub fn approve_project_fixture(dir: &Path) {
    use dot_agent_deck::project_trust::{TrustStore, approve_all};
    let state = harness_temp_root().join("trust-state");
    std::fs::create_dir_all(&state).expect("create the per-process trust store dir");
    harden_dir_0700(&state);
    // The first call in this process wins; a later one keeps that directory.
    let _ = TrustStore::use_state_dir_for_this_process(state);
    approve_all(&TrustStore::default_location(), dir)
        .unwrap_or_else(|e| panic!("fixture precondition: approve {}: {e}", dir.display()));
}
