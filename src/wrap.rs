//! PRD #20 M6 — the generic stdout-wrapper integration strategy
//! (`dot-agent-deck wrap -- <agent-command> <args...>`).
//!
//! Some agents don't emit events natively — no hook, no plugin, no bundled
//! extension. For those, the deck wraps the agent's process: it spawns the
//! command, passes stdio through **transparently** so the agent stays fully
//! interactive for the user, and simultaneously **tees** the child's
//! stdout/stderr through a pattern-detection layer that maps recognised output
//! to [`AgentEvent`]s. Those events ride the **existing** raw-`AgentEvent` hook
//! socket ([`crate::hook::send_to_socket`]) — the same path the `agent-event`
//! CLI verb and native hooks use — so there is **no new wire** and no protocol
//! change (rule 12): the wrapper is just another `AgentEvent` producer.
//!
//! The pattern-detection seam is a small, data-driven [`RuleSet`] consulted by
//! the pure [`classify_line`] function, and a [`Detector`] state machine that
//! debounces repeated classifications into one event per state change. PRD #20
//! M7 proves the seam: Codex plugs in purely as **data** — the [`CODEX`]
//! [`RuleSet`], selected by [`ruleset_for`] off the resolved agent type —
//! without rewriting the wrapper runtime. This is the PRD's "open design dial":
//! how far pattern data lives in config vs. code is decided incrementally, and
//! the seam is deliberately just enough to make the generic case work and the
//! Codex case a data add.
//!
//! The [`IntegrationStrategy::Wrapper`](crate::agent_registry::IntegrationStrategy::Wrapper)
//! registry variant names this mechanism; Codex is its first consumer (M7).
//!
//! PRD #42 M8 (merge with #20): the wrapper RUNTIME (inner PTY via `openpty`,
//! raw-mode termios, POSIX signal forwarding, `killpg`, `setsid`/`TIOCSCTTY`
//! pre-exec) is Unix-only and carries a per-item `#[cfg(unix)]` gate; Windows has
//! a runtime of its own over ConPTY ([`windows`], PRD #164). The PURE detection layer ([`classify_line`],
//! [`Detector`], [`RuleSet`], [`CODEX`]) and the pure command rewrite
//! ([`wrap_launch_command`], called by the cross-platform `agent_pty` spawn
//! seam) stay cross-platform. On non-Unix the Unix-only helpers compile out, so
//! the pure helpers they alone consume are dead there — hence the conditional
//! `allow` below (Unix keeps full linting).
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::process::{Command as StdCommand, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;

/// PRD #2829: what the wrapper answers a program that asks about pastes.
#[cfg(any(windows, test))]
mod paste_questions;
/// PRD #164 item 6: the wrapper's runtime on Windows.
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::is_cmd_exe;

/// How `cmd.exe` is started so that the batch file `program` hands the agent
/// `args` as they are, or why it cannot be, in words for the pane (PRD #2828):
/// an argument [`crate::platform::shell::batch_arg_risk`] finds, one
/// [`crate::platform::shell::cmd_exe_batch_arg`] refuses, or more than
/// [`crate::platform::shell::batch_line_too_long`] allows. On Windows the
/// wrapper starts every batch file but npm's own launcher this way (npm's is
/// started through its target, as the launch shim does). Plain text, so it is
/// tested on every host.
pub fn cmd_exe_batch_file_line(
    program: &str,
    args: &[String],
) -> Result<crate::platform::shell::CmdExeLine, String> {
    use crate::platform::shell::{
        BatchArgRisk, batch_arg_risk, batch_line_too_long, cmd_exe_batch_arg, cmd_exe_line,
        cmd_exe_path,
    };
    let mut line = cmd_exe_path(program);
    for arg in args {
        match batch_arg_risk(arg) {
            Some(BatchArgRisk::LineBreak) => {
                return Err(format!(
                    "an argument holds a line break, which the batch file {program} cannot be \
                     given. Pass the text without a line break, or start the agent's own \
                     program rather than a batch file"
                ));
            }
            Some(BatchArgRisk::QuoteThenBlank) => {
                return Err(format!(
                    "an argument has a quote with a blank after it, which the batch file \
                     {program} can hand on as more than one argument. Pass the text without \
                     quotes, or start the agent's own program rather than a batch file"
                ));
            }
            None => {}
        }
        line.push(' ');
        line.push_str(&cmd_exe_batch_arg(arg)?);
    }
    let line = cmd_exe_line(&line);
    if batch_line_too_long(&line) {
        return Err(format!(
            "the arguments are longer than the batch file {program} can be given. Put the text \
             in a file and have the agent read that, or start the agent's own program rather \
             than a batch file"
        ));
    }
    Ok(line)
}

use crate::agent_pty::{DOT_AGENT_DECK_AGENT_ID, DOT_AGENT_DECK_PANE_ID};
use crate::event::{
    AGENT_EVENT_SCHEMA_VERSION, AgentEvent, AgentType, EventType, LiveTarget,
    SESSION_START_ORIGIN_METADATA_KEY, TargetKind, WRAPPER_FORK_SESSION_START_ORIGIN, Writable,
};
// Issue #243: the interface-origin values are named only by `InterfaceFact`.
use crate::event::{
    WRAPPER_INTERFACE_READY_SESSION_START_ORIGIN, WRAPPER_INTERFACE_SETTLED_SESSION_START_ORIGIN,
};

/// A coarse activity state detected from a single line of wrapped output.
///
/// Deliberately minimal for the generic wrapper: the card only needs to know
/// whether the agent is working, has hit an error, or has gone quiet. Each
/// value maps to the [`EventType`] that drives the corresponding card status
/// (see [`DetectedEvent::event_type`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedEvent {
    /// The agent produced substantive output — it is actively working.
    Working,
    /// The line looks like an error / failure report.
    Error,
    /// The line signals the agent went quiet / finished a turn.
    Idle,
}

impl DetectedEvent {
    /// Map a detected activity state to the wire [`EventType`] that drives the
    /// dashboard card status.
    pub fn event_type(self) -> EventType {
        match self {
            DetectedEvent::Working => EventType::Thinking,
            DetectedEvent::Error => EventType::Error,
            DetectedEvent::Idle => EventType::Idle,
        }
    }
}

/// A data-driven set of line-classification rules — the pattern-detection seam.
///
/// The rules are plain data (case-insensitive substrings) so a new agent's
/// patterns are added as a new `RuleSet` value, not new control flow. The
/// generic wrapper ships [`GENERIC`]; the [`CODEX`] set lives alongside it and
/// [`ruleset_for`] selects between them by agent type, without touching
/// [`classify_line_with`] or the wrapper runtime.
pub struct RuleSet {
    /// Case-insensitive substrings that mark a line as an error/failure.
    /// Checked first, so an error line is never misread as generic activity.
    pub error_markers: &'static [&'static str],
    /// Case-insensitive substrings that mark a line as an explicit
    /// idle/completion signal. Empty for the generic set (which relies on
    /// process-exit quiescence instead); a per-agent set may populate it.
    pub idle_markers: &'static [&'static str],
}

/// The GENERIC, agent-agnostic rule set used when no agent-specific rules
/// apply. Basic on purpose (PRD "Risks": keep wrapper patterns simple with a
/// generic fallback): any non-blank line is activity, a few common failure
/// markers flip to error, and mid-session idleness is left to process-exit
/// quiescence rather than guessed from a single line.
pub static GENERIC: RuleSet = RuleSet {
    error_markers: &["error", "panic", "traceback", "exception", "fatal"],
    idle_markers: &[],
};

/// The Codex rule set: every non-blank line is activity, and nothing else.
///
/// **Since issue #1493 that activity is not a Codex card's status.** While the
/// deck's Codex hooks are trusted, the card follows those hooks and treats these
/// events as liveness only (`crate::state::AppState::apply_event`); when the
/// prompt hook is not running, the wrapper also reports the output going quiet
/// as Idle ([`QuietOutputIdle`]), so the card reads Thinking only while Codex is
/// drawing.
///
/// **It deliberately recognises no error and no idle line, and that is the
/// whole of its content** (issue #540). What the wrapper spawns for Codex is
/// the interactive `codex` TUI ([`wrap_launch_command`]), and that process
/// paints ANSI redraws: issue #540's direct PTY captures of a 12 s idle boot and
/// of a full submit-and-respond turn contained no `"type":…` JSON record at all. This set
/// used to match the `"type":"error"` / `"type":"turn.completed"` markers of
/// `codex exec --json` — a mode the deck never selects itself — so it read as a
/// working classification path while matching nothing the pane's process ever
/// printed, and every line fell through to `Working` exactly as it does now.
///
/// It is still its own set rather than [`GENERIC`], because [`GENERIC`]'s word
/// markers would be WRONG here: the TUI redraws the conversation, so a reply or
/// a command that merely mentions "error" would flip a working Codex card to
/// `Error`. What a wrapped Codex card shows beyond "printed something" comes
/// from elsewhere — tool, prompt, turn-end and error detail from Codex's native
/// hooks (`crate::codex_hooks_manage`), a quota block from its rollout log
/// (`crate::codex_rollout_tail`), and `Idle`/`Error` at process exit from this
/// wrapper's reap loop. Matching the TUI's rendered text instead was rejected:
/// it is fragile against reflow and redraw, and every such line would still
/// only ever prove output, which is why the events it produces are marked
/// (`crate::event::WRAPPER_OUTPUT_CLASSIFIED_METADATA_KEY`) and prove nothing
/// about a submitted prompt (issue #559).
///
/// A user who configures `codex exec --json` as a pane command gets the same
/// rules: its `turn.completed` / `error` records read as activity, and the card
/// settles when the process exits, which for `exec` follows its final record.
pub static CODEX: RuleSet = RuleSet {
    error_markers: &[],
    idle_markers: &[],
};

/// Select the line-classification [`RuleSet`] for a resolved agent type. Codex
/// gets its activity-only [`CODEX`] rules; every other (or unknown) agent falls
/// back to the agent-agnostic [`GENERIC`] rules. This is the M7 seam that keeps
/// per-agent patterns as data — a new agent adds a `RuleSet` and an arm here,
/// not new runtime control flow.
fn ruleset_for(agent_type: &AgentType) -> &'static RuleSet {
    match agent_type {
        AgentType::Codex => &CODEX,
        _ => &GENERIC,
    }
}

/// Classify a single line of wrapped agent output using the [`GENERIC`] rules.
///
/// This is the pure, testable pattern-detection seam. `None` means "no state
/// change signalled by this line" (a blank/whitespace-only line) — the wrapper
/// still passes such lines through verbatim, it just emits no event for them.
pub fn classify_line(line: &str) -> Option<DetectedEvent> {
    classify_line_with(line, &GENERIC)
}

/// Classify a single line against an explicit [`RuleSet`]. [`classify_line`]
/// is the generic-ruleset shorthand; M7's Codex path calls this directly with
/// its own rules. Matching is case-insensitive substring containment.
pub fn classify_line_with(line: &str, rules: &RuleSet) -> Option<DetectedEvent> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        // Blank line: pure whitespace / spacing. No state change.
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if rules.error_markers.iter().any(|m| lower.contains(m)) {
        return Some(DetectedEvent::Error);
    }
    if rules.idle_markers.iter().any(|m| lower.contains(m)) {
        return Some(DetectedEvent::Idle);
    }
    // Any other non-blank output is substantive activity.
    Some(DetectedEvent::Working)
}

/// Line-classification state machine that debounces a stream of classifications
/// into one event per *state change*.
///
/// A working agent emits many output lines; without debouncing the wrapper
/// would flood the daemon with identical `Working` events. `Detector` remembers
/// the last emitted state and yields `Some` only when the classification
/// changes, so a burst of activity lines produces exactly one `Working`
/// transition. A single `Detector` is shared across the stdout and stderr tees
/// so the card reflects one coherent session state.
pub struct Detector {
    rules: &'static RuleSet,
    last: Option<DetectedEvent>,
}

impl Detector {
    /// A detector using the [`GENERIC`] rules.
    pub fn new() -> Self {
        Self::with_rules(&GENERIC)
    }

    /// A detector using an explicit rule set (the M7 Codex seam).
    pub fn with_rules(rules: &'static RuleSet) -> Self {
        Self { rules, last: None }
    }

    /// Feed one line; return the event to emit, or `None` when the line is
    /// blank (no classification) or does not change the detected state.
    pub fn observe(&mut self, line: &str) -> Option<DetectedEvent> {
        self.observe_detected(classify_line_with(line, self.rules))
    }

    /// Debounce an already-classified event, so a caller that classifies a line
    /// itself shares the same one-event-per-state-change debouncing as
    /// [`Self::observe`]. `None` (blank / unclassifiable line) never changes
    /// state.
    pub fn observe_detected(&mut self, detected: Option<DetectedEvent>) -> Option<DetectedEvent> {
        let detected = detected?;
        if self.last == Some(detected) {
            None
        } else {
            self.last = Some(detected);
            Some(detected)
        }
    }
}

impl Default for Detector {
    fn default() -> Self {
        Self::new()
    }
}

/// Carries the fixed identity of a wrapped session and emits [`AgentEvent`]s for
/// it over the existing hook socket. Cheap to `clone` the `Arc` into each tee
/// thread.
struct Emitter {
    agent_type: AgentType,
    session_id: String,
    pane_id: Option<String>,
    agent_id: Option<String>,
    /// Issue #318: the hook capability token this wrapper inherited from its
    /// pane, presented on every event it sends. `None` for a standalone wrap.
    token: Option<String>,
    cwd: Option<String>,
    /// PRD #20 M3: the live-target descriptor every event this wrapper emits
    /// carries. A wrapped session is the first place the live/history-only
    /// distinction bites: the child's stdin is the user's inherited terminal,
    /// not a daemon-controlled PTY, so the *dashboard* has no live write target
    /// — the session is `history-only`. Stamped on the card so a wrapped Codex
    /// pane renders view-only and refuses live input (M4).
    live_target: LiveTarget,
    /// Issue #559: stamp
    /// [`crate::event::WRAPPER_PROMPT_REPORTS_UNAVAILABLE_METADATA_KEY`] on every
    /// event, because this wrapper could not get the hooks that would report a
    /// submitted prompt trusted for the agent it hosts. Decided once, before the first emit, by
    /// [`codex_spawn_prep`]; see [`CodexSpawnPrep::prompt_reports_unavailable`].
    prompt_reports_unavailable: bool,
    /// Issue #1493: where this wrapper's output-classified frames go when it
    /// hosts a Codex whose prompt hook is not running — the one mode in which
    /// they move the card. `None` everywhere else, where they are sent inline as
    /// before. See [`LatestSend`].
    classified_sender: Option<Arc<LatestSend>>,
}

impl Emitter {
    /// Discard any output-derived frame still waiting and send no more.
    fn close_classified(&self) {
        if let Some(sender) = &self.classified_sender {
            sender.close();
        }
    }

    /// Send one frame derived from the child's output, decided while `det` was
    /// held. Through [`Self::classified_sender`] when there is one, POSTED BEFORE
    /// `det` is released (Qodo on PR #1523): the sender keeps only the newest
    /// frame, so posting after the release would let an older decision replace
    /// a newer one that slipped in between. Posting is a slot write, so holding
    /// the detector for it costs nothing. Inline otherwise — a socket write,
    /// which must not happen under the detector lock.
    fn send_classified(&self, event: &AgentEvent, det: std::sync::MutexGuard<'_, Detector>) {
        // With the pane's capability token, as every other frame this wrapper
        // sends (issue #318): without it the daemon reads the frame as
        // unproven and it moves no card.
        let json = crate::event::agent_event_line(event, self.token.as_deref()).ok();
        match (&self.classified_sender, json) {
            (Some(sender), Some(json)) => {
                sender.post(json);
                drop(det);
            }
            (None, Some(json)) => {
                drop(det);
                let _ = crate::hook::send_to_socket(&json);
            }
            (_, None) => drop(det),
        }
    }

    /// PRD #225 M3: the fork-time `SessionStart` this wrapper emits the moment
    /// `cmd.spawn()` returns. Its ONLY job is to surface the dashboard card so a
    /// slow-booting agent isn't invisible — the child is typically just the
    /// launcher (`devbox`, a shell) at this point, seconds away from the real
    /// agent TUI. Stamping [`SESSION_START_ORIGIN_METADATA_KEY`] lets a reader
    /// tell this apart from a genuine "the session is up and accepting input"
    /// signal.
    fn emit_fork_session_start(&self) {
        let mut metadata = HashMap::new();
        metadata.insert(
            SESSION_START_ORIGIN_METADATA_KEY.to_string(),
            WRAPPER_FORK_SESSION_START_ORIGIN.to_string(),
        );
        self.emit_with_metadata(EventType::SessionStart, metadata);
    }

    /// Issue #243: the INTERFACE-READY `SessionStart` this wrapper emits once it
    /// has observed the wrapped child's interface come up — the deck's only
    /// sign that a wrapped agent is up before its first prompt. Its `Idle` is
    /// what the card and the doorbell go by until the agent's own hooks report
    /// (see [`crate::event::WRAPPER_INTERFACE_READY_SESSION_START_ORIGIN`]).
    ///
    /// Distinct from BOTH the events that existed before it. It is not
    /// [`Self::emit_fork_session_start`], which fires at `cmd.spawn()` when the
    /// child is typically still a launcher; and it is not the agent's own native
    /// `SessionStart`, which for codex-cli fires when the first TURN starts — a
    /// consequence of the first prompt, so it cannot announce the agent before
    /// one.
    ///
    /// It carries the origin value of the FACT that fired
    /// ([`InterfaceFact::origin`]) rather than arriving unmarked, so a consumer
    /// can tell "the deck WATCHED this interface come up" from "an agent session
    /// announced itself" — and, since issue #243's review, can also tell the
    /// strong observation (raw input mode) from the weak guess (output settled).
    /// This event carries the WRAPPER's session id,
    /// not the agent's, so it must never bind a conversation. See
    /// [`crate::event::AgentEvent::is_wrapper_session_start`].
    ///
    /// **Sent off the supervisory loop** (issue #243 audit F3). Every other
    /// `Emitter` call site is a tee thread; this one is the wrapper's 50 ms main
    /// loop, the loop that forwards the user's `Ctrl+C`/SIGTERM to the child
    /// group, and [`crate::hook::send_to_socket`] is a blocking connect + write
    /// with no timeout. A wedged, SIGSTOPped or backlogged daemon would stall
    /// signal forwarding. The per-fact latches bound this to at most TWO threads
    /// per wrapped session — one for the settle guess, one for the raw-mode
    /// observation that may upgrade it — and the send is bounded so neither can
    /// linger either.
    ///
    /// The Windows runtime announces [`InterfaceFact::OutputSettled`] only.
    fn emit_interface_ready(&self, fact: InterfaceFact) {
        let mut metadata = HashMap::new();
        metadata.insert(
            SESSION_START_ORIGIN_METADATA_KEY.to_string(),
            fact.origin().to_string(),
        );
        let Ok(json) = crate::event::agent_event_line(
            &self.build_event(EventType::SessionStart, metadata),
            self.token.as_deref(),
        ) else {
            return;
        };
        std::thread::spawn(move || {
            crate::hook::send_to_socket_bounded(&json, INTERFACE_READY_SEND_TIMEOUT);
        });
    }

    /// Build an [`AgentEvent`] for `event_type` and send it to the daemon over
    /// the existing raw-`AgentEvent` hook socket. Send failures are ignored so
    /// the wrapper stays a transparent passthrough even with no daemon (the
    /// "arbitrary commands as a basic fallback" success criterion).
    fn emit_with_metadata(&self, event_type: EventType, metadata: HashMap<String, String>) {
        let event = self.build_event(event_type, metadata);
        if let Ok(json) = crate::event::agent_event_line(&event, self.token.as_deref()) {
            let _ = crate::hook::send_to_socket(&json);
        }
    }

    /// Issue #243 audit F3: build the [`AgentEvent`] without sending it, so a
    /// caller that must not block on the daemon can do the (cheap, pure) build on
    /// its own thread and hand only the serialized line to a sender.
    fn build_event(
        &self,
        event_type: EventType,
        mut metadata: HashMap<String, String>,
    ) -> AgentEvent {
        // Issue #559: here, the one funnel every emit shares, so no event this
        // wrapper sends — the fork-time start included, which is what surfaces
        // the card before anything else — can reach the deck without it.
        if self.prompt_reports_unavailable {
            metadata.insert(
                crate::event::WRAPPER_PROMPT_REPORTS_UNAVAILABLE_METADATA_KEY.to_string(),
                crate::event::WRAPPER_PROMPT_REPORTS_UNAVAILABLE_METADATA_VALUE.to_string(),
            );
        }
        AgentEvent {
            session_id: self.session_id.clone(),
            agent_type: self.agent_type.clone(),
            event_type,
            tool_name: None,
            tool_detail: None,
            cwd: self.cwd.clone(),
            timestamp: Utc::now(),
            user_prompt: None,
            metadata,
            pane_id: self.pane_id.clone(),
            agent_id: self.agent_id.clone(),
            agent_version: None,
            // PRD #20 M6: stamp the schema version the wrapper writes.
            schema_version: Some(AGENT_EVENT_SCHEMA_VERSION),
            // PRD #20 M3: a wrapped session is history-only from the dashboard's
            // perspective (see `Emitter::live_target`).
            live_target: Some(self.live_target),
            background: None,
            background_revision: None,
        }
    }
}

/// PRD #20 finding #13: cap the retained classification buffer. A newline-free
/// stream (or a CR-only progress redraw an arbitrary producer emits) must not
/// grow memory without bound — beyond this the accumulated bytes are classified
/// and flushed as one line. 64 KiB is far above any real single output line.
const MAX_CLASSIFY_LINE: usize = 64 * 1024;

/// Pump bytes from `reader` to `writer` **verbatim** (transparent passthrough),
/// while feeding each completed line to `on_line` for classification.
///
/// Reads in chunks and writes+flushes immediately, so a prompt printed without
/// a trailing newline (e.g. `Enter your name: `) still reaches the user at once
/// — line-oriented buffering would stall interactivity. Line accumulation for
/// classification happens on `\n` OR `\r` (a PTY child's cooked output arrives
/// as `\r\n`, and TUIs redraw with a bare `\r`; empty segments between the two
/// are skipped so `\r\n` yields one clean line). A trailing partial line is
/// classified when the stream ends. Bytes that don't form valid UTF-8 are
/// passed through but skipped for classification.
///
/// PRD #20 finding #13: the retained line buffer is BOUNDED
/// ([`MAX_CLASSIFY_LINE`]), and a parent-output write/flush error (e.g. `EPIPE`
/// from an early-closing consumer) STOPS the tee so the caller can terminate
/// the child side rather than draining forever.
fn tee<R: Read, W: Write>(mut reader: R, mut writer: W, mut on_line: impl FnMut(&str)) {
    let mut buf = [0u8; 8192];
    let mut line: Vec<u8> = Vec::new();
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            // R20-002: with catchable-signal handlers installed (no SA_RESTART),
            // a blocked read can return `Interrupted`; retry rather than treat it
            // as end-of-stream.
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Ok(n) => {
                let chunk = &buf[..n];
                // Transparent passthrough first — the user must see output with
                // minimal latency regardless of classification. On a write/flush
                // failure (broken pipe), stop: the downstream is gone.
                if writer.write_all(chunk).is_err() || writer.flush().is_err() {
                    break;
                }
                for &b in chunk {
                    if b == b'\n' || b == b'\r' {
                        if !line.is_empty() {
                            if let Ok(s) = std::str::from_utf8(&line) {
                                on_line(s);
                            }
                            line.clear();
                        }
                    } else {
                        line.push(b);
                        if line.len() >= MAX_CLASSIFY_LINE {
                            if let Ok(s) = std::str::from_utf8(&line) {
                                on_line(s);
                            }
                            line.clear();
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }
    if !line.is_empty()
        && let Ok(s) = std::str::from_utf8(&line)
    {
        on_line(s);
    }
}

/// PRD #20 M8 — rewrite a bare launch command into its `dot-agent-deck wrap`
/// invocation when the resolved agent uses the
/// [`IntegrationStrategy::Wrapper`](crate::agent_registry::IntegrationStrategy::Wrapper)
/// mechanism, so the agent's stdout is monitored transparently.
///
/// Called at the TUI new-agent spawn site: a Wrapper-strategy agent (Codex is
/// the only one) launches as
/// `dot-agent-deck wrap --agent <registry-basename> -- <command>` while its
/// Command field, `last_command`, and persisted metadata keep the bare base
/// command. `--agent <basename>` pins the identity through the registry
/// ([`resolve_agent_type`]) so events attribute to the right agent even when the
/// wrapped binary is a path or alias.
///
/// Idempotent: a command that is already a `dot-agent-deck wrap` invocation is
/// returned unchanged (never double-wrapped), so restoring an already-bare saved
/// command re-wraps exactly once. Non-Wrapper agents (and the neutral unknown
/// type) are returned unchanged.
///
/// Issue #1685: the `<command>` after `--` is split into the wrapper's argv by
/// the shell that runs the rewritten line, and the wrapper execs the first word.
/// That is right for a plain program invocation and wrong for anything the
/// shell has to run itself: a leading `FOO=1` became the program the wrapper
/// tried to spawn, and a leading `( … )` was a syntax error before the wrapper
/// ran at all. Such a command ([`runs_as_plain_argv`] is false) comes back as
/// [`LaunchCommand::Argv`] instead — the wrapper with `shell`, the shell the
/// seam would run any agent's command line under, running the command
/// verbatim. An argv rather than a line, so the command is never quoted for
/// an outer shell, whose dialect (fish) need not match POSIX quoting.
///
/// Such a command can also move Codex away from what `codex_spawn_prep`
/// prepared: `CODEX_HOME=… codex` and `cd … && codex` start, but in a home or
/// directory the wrapper did not install and trust its hooks for, as
/// `env CODEX_HOME=… codex` and launcher scripts already did. The wrapper reads
/// the `-c` script it is handed for that ([`command_may_move_codex`]) and then
/// claims no prompt reports for the pane (#1703); a launcher script stays
/// opaque to it.
pub fn wrap_launch_command(command: &str, agent_type: &AgentType, shell: &str) -> LaunchCommand {
    wrap_launch_command_for_host(command, agent_type, shell, cfg!(windows))
}

/// [`wrap_launch_command`] for a pane whose shell runs on a Windows host when
/// `windows_host`, so both dialects can be checked from any host. The host
/// decides which [`runs_as_plain_argv`] rules apply, the flag that hands
/// `shell` a command (`/C` for `cmd.exe`, `-c` otherwise), and how the deck's
/// own path is written in the one-line form ([`deck_command_word`]).
pub fn wrap_launch_command_for_host(
    command: &str,
    agent_type: &AgentType,
    shell: &str,
    windows_host: bool,
) -> LaunchCommand {
    let spec = crate::agent_registry::spec(agent_type);
    if spec.strategy != Some(crate::agent_registry::IntegrationStrategy::Wrapper) {
        return LaunchCommand::Line(command.to_string());
    }
    let deck = deck_binary_for_wrap(windows_host);
    if is_wrap_invocation(command, &deck) {
        return LaunchCommand::Line(command.to_string());
    }
    // Prefer the registry detection basename (the stable `--agent` alias the
    // wrapper resolves back through `detect_from_basename`); fall back to the
    // label only if an entry somehow ships without one.
    let name = spec.detect_basenames.first().copied().unwrap_or(spec.label);
    if runs_as_plain_argv(command, windows_host) {
        let word = deck_command_word(&deck, windows_host);
        return LaunchCommand::Line(format!("{word} wrap --agent {name} -- {command}"));
    }
    LaunchCommand::Argv(
        [
            deck.as_str(),
            "wrap",
            "--agent",
            name,
            "--",
            shell,
            if windows_host { "/C" } else { "-c" },
            command,
        ]
        .map(str::to_string)
        .to_vec(),
    )
}

/// PRD #1666 part 3, round 5-wake: whether the deck's child for `command` is
/// its own wrapper — the command the deck wraps ([`wrap_launch_command`]), or
/// one that already invokes `wrap`.
pub fn launches_wrapper(command: &str, agent_type: &AgentType) -> bool {
    let spec = crate::agent_registry::spec(agent_type);
    spec.strategy == Some(crate::agent_registry::IntegrationStrategy::Wrapper)
        || is_wrap_invocation(command, &deck_binary_for_wrap(cfg!(windows)))
}

/// What the spawn seam runs for an agent's command, from [`wrap_launch_command`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchCommand {
    /// A command line, run the way the seam runs any command: exec'd directly
    /// when it is one word, otherwise under `<shell> -c`.
    Line(String),
    /// An argv the seam execs as it stands, without a shell in front.
    Argv(Vec<String>),
}

/// Whether the shell that runs `<deck> wrap … -- <command>` hands the wrapper
/// the argv the user meant (issue #1685): no control operator, grouping or
/// newline that would end the wrapper's arguments early, and a first word the
/// wrapper can exec — not a `NAME=value` assignment and not a word only the
/// shell runs ([`shell_only_words`]).
///
/// `windows_host` names the dialect of the shell that runs the line: `cmd.exe`
/// on a Windows host, a POSIX shell otherwise.
///
/// For `cmd.exe` (PRD #164 item 6) any of [`CMD_EXE_SYNTAX`] counts, a
/// redirection included: a pseudoconsole cannot keep one of the wrapper's
/// streams apart the way the Unix wrapper's routing does, so a redirection is
/// left to the `cmd.exe` inside the wrapper, which applies it to the agent. So
/// does a first word `cmd.exe` runs itself ([`shell_only_words`], in any case)
/// or one opening with `@`.
///
/// For a POSIX shell, a redirection (`>log`, `2>&1`, `&>log`) does not count. That shell applies
/// it to the wrapper, whose per-descriptor routing hands it on to the agent
/// while still reading the agent's output (PRD #20 finding #11); inside the
/// wrapper it would send that output past it.
///
/// Errs towards `false`: a command that fails it is run by the user's shell
/// inside the wrapper, which is correct for a plain invocation too, only a
/// different launch shape. A quoted `;` therefore counts, and so does any
/// `$( … )`.
fn runs_as_plain_argv(command: &str, windows_host: bool) -> bool {
    if windows_host {
        return !command.contains(CMD_EXE_SYNTAX)
            && command.split_whitespace().next().is_none_or(|first| {
                !first.starts_with('@')
                    && !crate::event::is_env_assignment(first)
                    && !shell_only_words(true)
                        .iter()
                        .any(|word| word.eq_ignore_ascii_case(first))
            });
    }
    let without_redirections = command
        .replace("&>", ">")
        .replace(">&", ">")
        .replace("<&", "<");
    if without_redirections.contains(['\n', ';', '&', '|', '(', ')']) {
        return false;
    }
    command.split_whitespace().next().is_none_or(|first| {
        !crate::event::is_env_assignment(first) && !shell_only_words(windows_host).contains(&first)
    })
}

/// Reserved words, and builtins with no executable of their own, that can open
/// an agent's launch command — words a wrapper handed them as a program could
/// not exec. Not exhaustive: a word missing here keeps the plain launch, which
/// is what every command had before issue #1685.
///
/// Read through [`shell_only_words`], which picks the list for a host.
const SHELL_ONLY_WORDS: &[&str] = &[
    "!", "{", "[[", "if", "case", "for", "select", "while", "until", "function", "time", "coproc",
    "exec", "cd", ".", "source", "eval", "export", "set", "unset", "umask", "ulimit", "trap",
    "readonly", "local", "declare", "typeset", "alias", "builtin", "command",
];

/// `cmd.exe`'s internal commands, which have no executable of their own (PRD
/// #164 item 6). `cmd.exe` reads them in any case.
const CMD_EXE_ONLY_WORDS: &[&str] = &[
    "assoc", "break", "call", "cd", "chdir", "cls", "color", "copy", "date", "del", "dir", "echo",
    "endlocal", "erase", "exit", "for", "ftype", "goto", "if", "md", "mkdir", "mklink", "move",
    "path", "pause", "popd", "prompt", "pushd", "rd", "rem", "ren", "rename", "rmdir", "set",
    "setlocal", "shift", "start", "time", "title", "type", "ver", "verify", "vol",
];

/// The characters that give a `cmd.exe` line a meaning beyond one program and
/// its arguments: its operators, grouping, escape, variables and redirections,
/// and a line break.
const CMD_EXE_SYNTAX: [char; 11] = ['\r', '\n', '&', '|', '<', '>', '(', ')', '^', '%', '!'];

/// The program and arguments of `command`, when `cmd.exe` would start that one
/// program with them and do nothing else, so that the deck can start it without
/// `cmd.exe` (PRD #2828: `cmd.exe` cannot work in a network folder). `None` for
/// a line only `cmd.exe` can run, and for one whose quotes programs do not all
/// read alike: a backslash or another quote right beside one.
///
/// [`CMD_EXE_SYNTAX`] counts outside quotes, and of it `%` and a line break
/// inside them too. A parenthesis counts only in the first word: `cmd.exe`
/// groups by one where a command begins, and hands on one in an argument, as in
/// `claude --allowedTools Bash(node:*)`.
pub fn words_without_cmd_exe(command: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let word = word.get_or_insert_default();
                if word.ends_with('\\') || (quoted && chars.peek() == Some(&'"')) {
                    return None;
                }
                quoted = !quoted;
            }
            '%' | '\r' | '\n' => return None,
            ' ' | '\t' if !quoted => words.extend(word.take()),
            '(' | ')' if !words.is_empty() => word.get_or_insert_default().push(c),
            c if !quoted && CMD_EXE_SYNTAX.contains(&c) => return None,
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    let first = words.first().filter(|first| !first.is_empty())?;
    let only_cmd_exe = first.starts_with('@')
        || CMD_EXE_ONLY_WORDS
            .iter()
            .any(|word| word.eq_ignore_ascii_case(first));
    (!quoted && !only_cmd_exe).then_some(words)
}

/// The words [`runs_as_plain_argv`] treats as shell-only: `cmd.exe`'s for a
/// shell on a Windows host when `windows_host`, a POSIX shell's otherwise.
fn shell_only_words(windows_host: bool) -> &'static [&'static str] {
    if windows_host {
        CMD_EXE_ONLY_WORDS
    } else {
        SHELL_ONLY_WORDS
    }
}

/// Test-only override for the binary [`wrap_launch_command`] names. Set to an
/// absolute path so a test can point the rewrite at a recorder instead of the
/// co-located build; production never sets it. Read in the *spawning* process, so
/// a test sets it on itself (nextest gives each test its own process).
pub const DOT_AGENT_DECK_WRAP_BIN: &str = "DOT_AGENT_DECK_WRAP_BIN";

/// Which `dot-agent-deck` binary the rewrite should name: THIS process's own
/// executable where it can be identified, otherwise a bare `dot-agent-deck` for
/// `$PATH` to resolve.
///
/// The rewritten command runs through a login shell, which re-reads the user's
/// profile and therefore resolves `$PATH` independently of whatever the spawning
/// process was launched with. A bare name there silently runs a DIFFERENT BUILD
/// than the one doing the spawning — `~/.local/bin/dot-agent-deck` in practice.
/// Two consequences, one of which is a test-integrity hole:
///
/// - the test suite exercised the freshly-built deck as daemon/TUI but the
///   INSTALLED RELEASE as the wrapper, so wrapper behaviour was validated
///   against whatever the developer happened to have installed, and a wrapper
///   fix could not be observed end-to-end by the suite at all;
/// - a running deck could pair its daemon with a wrapper of another version.
///
/// Same rationale (and the same fix) as [`crate::daemon_attach`] locating the
/// daemon via `current_exe` rather than `$PATH`.
///
/// `windows_host` is passed on to [`resolve_deck_binary_for_wrap`]. The
/// override comes back as it was given; [`deck_command_word`] writes either one
/// for the command line.
fn deck_binary_for_wrap(windows_host: bool) -> String {
    // Explicit override, consulted first. Resolving the co-located build is what
    // makes the suite honest, but it also takes away the one seam a test had for
    // observing the rewrite: planting a fake `dot-agent-deck` on `$PATH`. This is
    // that seam back, in the same spirit as
    // `daemon_attach::spawn_daemon_serve_detached_with_exe` — an explicit path so
    // tests can point at a recorder. Production never sets it.
    if let Ok(explicit) = std::env::var(DOT_AGENT_DECK_WRAP_BIN)
        && !explicit.is_empty()
    {
        return explicit;
    }
    resolve_deck_binary_for_wrap(std::env::current_exe(), windows_host)
}

/// `deck`, the path [`deck_binary_for_wrap`] answered, as the first word of
/// the one-line form for a pane whose shell runs on a Windows host when
/// `windows_host`. There it is quoted for `cmd.exe`
/// ([`crate::platform::shell::cmd_exe_path`]) when it holds anything but
/// [`is_shell_inert_path_char`]'s characters, so a deck installed under a
/// folder with a space, `&`, `%` or `(` in its name still starts (PRD #164
/// item 6). A POSIX host gets it as it is: [`resolve_deck_binary_for_wrap`]
/// answers no path there that would need quoting.
fn deck_command_word(deck: &str, windows_host: bool) -> String {
    if windows_host && !deck.chars().all(|c| is_shell_inert_path_char(c, true)) {
        crate::platform::shell::cmd_exe_path(deck)
    } else {
        deck.to_string()
    }
}

/// Pure seam behind [`deck_binary_for_wrap`], with `current_exe()` injected so a
/// build under a non-default file name is testable without renaming the test
/// binary.
///
/// Issue #533: this used to gate the running executable on its file name being
/// the literal `dot-agent-deck`. That rejected a renamed build's OWN executable
/// (a release asset run as downloaded, `dot-agent-deck-linux-amd64`; any
/// `dot-agent-deck.exe` on Windows), which then fell through to a co-located
/// `dot-agent-deck` — a different build — or to a bare name `$PATH` resolves.
/// The executable is now taken by whatever name it has, the way
/// [`crate::platform::paths::binary_name`] takes it.
///
/// The name check was standing in for "is this process the deck binary", and
/// in production it always is: the caller of [`wrap_launch_command`] is the
/// daemon's spawn seam (`agent_pty`), a subcommand of the one `dot-agent-deck`
/// binary. The process that is NOT the deck is a cargo
/// test harness, and that is now recognised by cargo's own signature for one:
/// it lives where cargo puts one
/// ([`crate::platform::paths::cargo_harness_profile_dir`]) AND its file stem
/// ends in cargo's `-<16 hex digits>` metadata hash (`dot_agent_deck-3f…`).
/// Both are required, so a real deck that merely sits in a directory called
/// `deps` still names itself.
///
/// Falls back when the running executable is unusable, so behaviour only ever
/// improves on what `$PATH` would have found:
/// - a test-harness executable — those live below `target/<profile>/`, so the
///   `dot-agent-deck` in that directory is preferred when present, which is
///   what lets in-process tests drive the build they just compiled;
/// - a path that no longer exists: Linux reports a replaced binary as
///   `<path> (deleted)`, routine while rebuilding during development;
/// - a path a POSIX shell would not read back as the same file — nothing quotes
///   this command string there, so it is rejected rather than quoted, the posture
///   [`crate::platform::paths::binary_name`] takes for the same reason. The
///   file name must pass `is_safe_binary_name` (ASCII alphanumerics plus
///   `-_.+`, no leading `-`), and every character of the path must be in
///   [`is_shell_inert_path_char`]'s allowlist, which excludes whitespace,
///   quotes, `$`, backticks, `;`, `&`, `|`, `<`, `>`, `(`, `)`, `*`, `?`,
///   `[`, `#`, `!`, and `~`. Before issue #533 the file name was pinned to
///   `dot-agent-deck` and only whitespace was checked; accepting a renamed
///   build's own file name is what made the allowlist necessary.
///
///   For a pane on a Windows host (`windows_host`, PRD #164 item 6) the path
///   is quoted instead ([`deck_command_word`]), so any character but a control
///   character or `"` (which no Windows path holds) is taken.
///
/// The sibling looked for is the package's own file name
/// ([`crate::platform::paths::durable_binary_file_name`], `.exe` on Windows),
/// because that is what cargo names the bin target it builds next to its tests.
fn resolve_deck_binary_for_wrap(
    current_exe: std::io::Result<std::path::PathBuf>,
    windows_host: bool,
) -> String {
    use crate::platform::paths::{
        DEFAULT_BINARY_NAME, cargo_harness_profile_dir, durable_binary_file_name,
    };
    let usable = |path: &std::path::Path| -> Option<String> {
        let text = path.to_str()?;
        let name = path.file_name()?.to_str()?;
        (crate::platform::paths::is_safe_binary_name(name)
            && text.chars().all(|c| {
                if windows_host {
                    !c.is_control() && c != '"'
                } else {
                    is_shell_inert_path_char(c, false)
                }
            })
            && path.is_file())
        .then(|| text.to_string())
    };

    let Ok(exe) = current_exe else {
        return DEFAULT_BINARY_NAME.to_string();
    };
    let Some(dir) = exe.parent() else {
        return DEFAULT_BINARY_NAME.to_string();
    };
    let is_test_harness = crate::platform::paths::is_cargo_test_harness(&exe);
    if !is_test_harness && let Some(found) = usable(&exe) {
        return found;
    }
    let sibling = durable_binary_file_name();
    usable(&dir.join(&sibling))
        .or_else(|| {
            cargo_harness_profile_dir(dir)
                .map(|profile| profile.join(&sibling))
                .as_deref()
                .and_then(usable)
        })
        .unwrap_or_else(|| DEFAULT_BINARY_NAME.to_string())
}

/// Whether `c` can appear UNQUOTED in the wrapper's command word and still be
/// read back by the spawning shell as itself: ASCII alphanumerics plus
/// `/ . _ - + = : @ % ,` — the set `platform::paths::shell_quote_if_needed`
/// leaves unquoted — and, only when `windows_host`, the `\` separator, which a
/// POSIX shell would instead consume as an escape, and `~`, which every 8.3
/// short name carries (`C:\Users\RUNNER~1\…`, the GitHub runner's own temp
/// directory) and which a POSIX shell could tilde-expand at the start of a
/// relative path. A parameter rather than a `#[cfg]` so both dialects are
/// unit-testable from any host.
fn is_shell_inert_path_char(c: char, windows_host: bool) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(c, '/' | '.' | '_' | '-' | '+' | '=' | ':' | '@' | '%' | ',')
        || (windows_host && matches!(c, '\\' | '~'))
}

/// Whether `command` is already a `wrap` invocation of a deck — the idempotency
/// guard for [`wrap_launch_command`]. `deck` is the program the rewrite would
/// name ([`deck_binary_for_wrap`]'s result). Tolerant of a leading path on the
/// binary (`/usr/local/bin/dot-agent-deck wrap …`).
///
/// Issue #533: the program's file name used to be compared against the literal
/// `dot-agent-deck` only. That held while [`deck_binary_for_wrap`] could name
/// nothing else; now that a renamed build names itself, a literal-only guard
/// would miss the invocation the build had itself produced and wrap it a second
/// time. The file name of `deck` is therefore accepted too, alongside the
/// package name (with and without the platform's executable suffix), which a
/// command from a default-named build carries.
///
/// This guard can only know the names of the build it runs in, which is why
/// the TUI's new-pane path no longer pre-wraps a command it hands to the daemon
/// (`ui.rs`, the `StartAgent` spawn): a renamed TUI's rewrite reaching a daemon
/// of a different build would not be recognised there. The daemon wraps it
/// instead, naming its own binary. What remains is a command that already
/// carries some OTHER renamed build's `wrap` invocation — typed or configured
/// that way by hand — which is not recognised and gets a second wrapper.
///
/// A program in double quotes, the way the one-line form writes a deck path on
/// a Windows host ([`deck_command_word`]), is read as one word.
fn is_wrap_invocation(command: &str, deck: &str) -> bool {
    use crate::platform::paths::{DEFAULT_BINARY_NAME, durable_binary_file_name};
    let file_name = |program: &str| -> Option<String> {
        Some(
            std::path::Path::new(program)
                .file_name()?
                .to_str()?
                .to_string(),
        )
    };
    let command = command.trim_start();
    let (program, rest) = match command.strip_prefix('"') {
        // A quoted program is followed by a space, not glued to the next word.
        Some(quoted) => match quoted.split_once('"') {
            Some((program, rest)) if rest.starts_with(char::is_whitespace) => (Some(program), rest),
            _ => (None, ""),
        },
        None => match command.split_once(char::is_whitespace) {
            Some((program, rest)) => (Some(program), rest),
            None => (Some(command).filter(|c| !c.is_empty()), ""),
        },
    };
    match (program, rest.split_whitespace().next()) {
        (Some(program), Some("wrap")) => file_name(program).is_some_and(|name| {
            name == DEFAULT_BINARY_NAME
                || name == durable_binary_file_name()
                || file_name(deck).as_deref() == Some(name.as_str())
        }),
        _ => false,
    }
}

/// Resolve the agent identity emitted events should carry.
///
/// An explicit `--agent` override wins and is resolved through
/// [`crate::agent_registry::resolve_declared_agent`], so a name the registry
/// doesn't know yet becomes the neutral [`AgentType::None`] rather than a
/// guess. That is the SAME function the `agent = "…"` config key resolves
/// through (issue #308), so the two declaration surfaces cannot drift.
/// Otherwise the type is inferred from the wrapped binary exactly like the TUI
/// spawn sites ([`AgentType::from_command`]).
///
/// Either way, with Codex in the registry (M7),
/// `wrap -- codex` (or `--agent codex`) resolves to it and [`ruleset_for`]
/// selects the [`CODEX`] rules — with no change here.
fn resolve_agent_type(agent_override: Option<&str>, program: &str) -> AgentType {
    if let Some(name) = agent_override {
        return crate::agent_registry::resolve_declared_agent(name);
    }
    AgentType::from_command(Some(program)).unwrap_or(AgentType::None)
}

/// Derive the session id events are grouped under. When run inside a managed
/// pane it mirrors the `agent-event` verb's `{pane_id}-session` convention so
/// events land on the pane's card.
///
/// PRD #20 Greptile finding #4/#5 (standalone uniqueness): a STANDALONE wrap (no
/// `DOT_AGENT_DECK_PANE_ID`) previously derived a FIXED id from the binary's
/// basename (e.g. `wrap-codex`), so two concurrent standalone Codex terminals
/// collided on one session id and their events/card-status overwrote each other.
/// The standalone id now folds in a per-session `nonce` (the wrapper pid) so
/// concurrent standalone sessions stay distinct. The managed-pane id is
/// intentionally left pane-derived (stable across a `/clear` for card continuity).
fn session_id_for(pane_id: Option<&str>, program: &str, standalone_nonce: &str) -> String {
    match pane_id {
        Some(p) => format!("{p}-session"),
        None => {
            let base = std::path::Path::new(program)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(program);
            format!("wrap-{base}-{standalone_nonce}")
        }
    }
}

/// A `Write` that writes UNBUFFERED to a raw fd (the outer stdout), so the
/// child's output passes through with minimal latency and no line buffering.
#[cfg(unix)]
struct FdWriter(RawFd);

#[cfg(unix)]
impl Write for FdWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = unsafe { libc::write(self.0, buf.as_ptr() as *const libc::c_void, buf.len()) };
        if n < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Read the current window size of the terminal on `fd` via `TIOCGWINSZ`.
/// `None` when `fd` isn't a terminal or the ioctl fails / reports a zero size.
#[cfg(unix)]
fn terminal_size(fd: RawFd) -> Option<(u16, u16)> {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) };
    if rc == 0 && ws.ws_row > 0 && ws.ws_col > 0 {
        Some((ws.ws_row, ws.ws_col))
    } else {
        None
    }
}

/// RAII guard that puts the outer terminal (`fd`) into raw mode for the wrap
/// session and restores the original attributes on drop. Raw mode is required
/// so keystrokes — including `Ctrl+C` (INTR) and `\r` — reach the wrapper as
/// bytes and are forwarded to the INNER PTY, whose own line discipline turns
/// `Ctrl+C` into `SIGINT` for the child and maps `\r`→`\n` for canonical reads.
/// A no-op (and harmless) when `fd` is not a terminal (e.g. piped stdin).
#[cfg(unix)]
struct RawModeGuard {
    fd: RawFd,
    original: Option<libc::termios>,
}

#[cfg(unix)]
impl RawModeGuard {
    fn enable(fd: RawFd) -> Self {
        if unsafe { libc::isatty(fd) } != 1 {
            return Self { fd, original: None };
        }
        let mut termios: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut termios) } != 0 {
            return Self { fd, original: None };
        }
        let original = termios;
        unsafe {
            libc::cfmakeraw(&mut termios);
            libc::tcsetattr(fd, libc::TCSANOW, &termios);
        }
        Self {
            fd,
            original: Some(original),
        }
    }
}

#[cfg(unix)]
impl Drop for RawModeGuard {
    fn drop(&mut self) {
        if let Some(orig) = self.original {
            unsafe {
                libc::tcsetattr(self.fd, libc::TCSANOW, &orig);
            }
        }
    }
}

/// Whether the wrapped program's basename is `codex`. PRD #20 W1 keys the hook
/// INSTALL off the ACTUAL program (in addition to the resolved identity), not the
/// identity alone: `wrap --agent codex -- /bin/sh` (the non-interactive I/O test)
/// carries Codex identity but launches a shell outside any pane, and must not
/// write to the user's `~/.codex`.
///
/// On Windows the name is read as Windows does (PRD #164 item 6):
/// [`program_is_codex_for_host`].
fn program_is_codex(program: &str) -> bool {
    program_is_codex_for_host(program, cfg!(windows))
}

/// [`program_is_codex`] for a program on a Windows host when `windows_host`,
/// so both readings can be checked from any host. A POSIX host takes the file
/// name exactly. A Windows host splits the path at `\` as well as `/`, ignores
/// case, and drops one of the extensions Windows starts a program by (`.exe`,
/// `.cmd`, `.bat`, `.com`), so `codex.cmd`, `codex.exe` and `CODEX` are Codex.
fn program_is_codex_for_host(program: &str, windows_host: bool) -> bool {
    if !windows_host {
        return std::path::Path::new(program)
            .file_name()
            .and_then(|s| s.to_str())
            == Some("codex");
    }
    let name = program
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(program)
        .to_ascii_lowercase();
    let stem = [".exe", ".cmd", ".bat", ".com"]
        .iter()
        .find_map(|ext| name.strip_suffix(ext))
        .unwrap_or(&name);
    stem == "codex"
}

/// Issue #2002: the two arguments that start a direct Codex in embedded mode.
///
/// Without them a Codex can attach to a shared background app-server that
/// another pane started, and that server runs the deck's hooks with the
/// starter pane's identity, so two Codex panes report as one. A CLI config
/// override of this key excludes implicit server discovery, reuse and
/// auto-start (checked against Codex 0.156.0, 0.160.0 and 0.164.0 source; the
/// guarantee rests on that exclusion rule of Codex's), and an empty `set`
/// table merges into the user's own `config.toml` policy without removing an
/// entry. 0.155.0, the checked compatibility control, also accepts it, which
/// `--no-daemon` (0.156.0 and later) does not. A server that is already
/// running is left running; a new direct deck session no longer selects it.
///
/// They go FIRST: within Codex's CLI layer a later override at the same path
/// replaces an earlier one, so in front of the user's own `-c` arguments the
/// empty table cannot erase them.
pub(crate) const CODEX_EMBEDDED_ARGS: [&str; 2] = ["-c", "shell_environment_policy.set={}"];

/// Whether `args` already open with [`CODEX_EMBEDDED_ARGS`].
pub(crate) fn opens_with_codex_embedded_args<S: AsRef<std::ffi::OsStr>>(args: &[S]) -> bool {
    args.len() >= CODEX_EMBEDDED_ARGS.len()
        && args
            .iter()
            .zip(CODEX_EMBEDDED_ARGS)
            .all(|(arg, want)| arg.as_ref() == want)
}

/// The arguments the wrapper starts `program` with (issue #2002): a direct
/// Codex (by basename, [`program_is_codex`]) gets [`CODEX_EMBEDDED_ARGS`] in
/// front of `args` unless they already open with them, so a command that
/// carries the pair itself is not given a second one. Every other program —
/// a launcher declared as Codex included, where the pair would reach
/// `devbox` or a shell rather than Codex — gets `args` unchanged.
fn launch_args<'a>(program: &str, args: &'a [String]) -> std::borrow::Cow<'a, [String]> {
    if !program_is_codex(program) || opens_with_codex_embedded_args(args) {
        return std::borrow::Cow::Borrowed(args);
    }
    std::borrow::Cow::Owned(
        CODEX_EMBEDDED_ARGS
            .iter()
            .map(|arg| arg.to_string())
            .chain(args.iter().cloned())
            .collect(),
    )
}

/// The outcome of [`codex_spawn_prep`]: the vetted `CODEX_HOME` (resolved ONCE) to
/// PIN on the spawned child so the home the deck installed into and trusted is
/// exactly the home Codex loads.
struct CodexSpawnPrep {
    /// `CODEX_HOME` to set explicitly on the spawned child's environment (finding
    /// #2). `None` when this invocation installs no Codex hooks / resolves no home.
    pinned_home: Option<std::path::PathBuf>,
    /// Issue #559: this wrapper hosts a Codex whose native hooks it could not get
    /// TRUSTED in this spawn, so no submitted-prompt report can be counted on —
    /// Codex runs none of the deck's hooks until they are trusted, and
    /// `UserPromptSubmit` is one of them. The wrapper's own
    /// events cannot stand in: they never carry a prompt. Every event is then
    /// marked ([`Emitter::prompt_reports_unavailable`]) so the deck stops reading
    /// "this pane is Codex" as "this pane can confirm a delivery".
    ///
    /// `true` for a Codex identity whenever the trust step did not trust the
    /// deck's own `UserPromptSubmit` hook with the user's toggle on
    /// ([`crate::codex_hooks_manage::TrustOutcome::reports_prompts`]): the step
    /// was skipped (no pane and a non-`codex` program), the install produced
    /// nothing to trust, `codex app-server` could not be run — the ordinary
    /// `devbox run codex-big` host, where `codex` exists only inside the
    /// launcher — it recorded nothing, or it recorded only OTHER hooks, or the
    /// user has switched the prompt hook off in Codex's `/hooks` browser.
    ///
    /// **It reports what THIS spawn could establish, and can be wrong in the
    /// safe direction.** A trust record an earlier `hooks install` wrote from a
    /// shell that could reach `codex` still makes Codex run the hooks, and this
    /// spawn cannot see that without the very app-server it failed to reach. The
    /// cost of that case is a delivery that is written once and not retried —
    /// the pre-#548 behaviour — rather than one retyped into a pane that took it. `false` for every
    /// other identity: the wrapper installs nothing for them and so knows
    /// nothing about their channels, and the deck keeps answering those from
    /// the type as it always has.
    ///
    /// Issue #1703: also `true` for a Codex identity whose wrapped command can
    /// start Codex in a home or directory other than the ones this spawn
    /// installed and trusted the hooks for ([`command_may_move_codex`]) — a
    /// `CODEX_HOME` assignment, an `env` that sets, unsets or clears it or
    /// changes directory, a `cd`. Whatever the trust step recorded, it recorded
    /// it for a home and directory Codex may not use.
    prompt_reports_unavailable: bool,
}

/// PRD #20 W1 spawn wiring. Decides, for this wrap invocation, whether to install
/// the deck's native Codex hooks, which `CODEX_HOME` to pin, and — for the hooks
/// it just authored — records SCOPED trust so Codex will actually run them.
///
/// - **Hooks install** fires whenever a Codex-identity agent will actually run
///   under this wrapper: a `codex` program (bare or path), OR a deck-spawned pane
///   (`pane_id` present) whose declared identity is Codex. The latter covers a
///   launcher/wrapper SCRIPT the deck spawned but whose argv we can't reach
///   into — the hooks are `CODEX_HOME`-scoped, so they apply however codex is
///   ultimately launched. It deliberately does NOT fire for a standalone
///   `wrap --agent codex -- /bin/sh` (no pane, non-codex program), so a
///   non-interactive I/O wrap never writes to the user's `~/.codex`.
/// - **`CODEX_HOME` pin** (finding #2): the vetted home is resolved ONCE and
///   returned so the caller can set it EXPLICITLY on the child, keeping install,
///   trust, and launch on the same deck-controlled home instead of a value that
///   could drift.
/// - **Trust** (PRD #20 §4.1, Greptile P1): there is NO invocation-global
///   `--dangerously-bypass-hook-trust` any more — nothing trust-related reaches
///   argv, so no launcher (PATH shim, script, alias) can receive, forward, or
///   re-home it. Instead
///   [`crate::codex_hooks_manage::trust_deck_hooks_in`] records per-hook,
///   hash-pinned trust for EXACTLY the entries the deck authored in the pinned
///   home. That is launch-method agnostic (bare `codex`, `/abs/path/codex`,
///   `./launcher.sh`, `devbox run codex-big` all behave identically) and strictly
///   narrower than the old bypass: a third-party hook in the same `hooks.json`
///   stays untrusted. Any failure is warned and the spawn continues — Codex then
///   won't run the hooks and events degrade to stdout classification (fail-closed).
fn codex_spawn_prep(
    program: &str,
    args: &[String],
    agent_type: &AgentType,
    pane_id: Option<&str>,
) -> CodexSpawnPrep {
    let program_codex = program_is_codex(program);
    let codex_identity = *agent_type == AgentType::Codex;
    let installs_hooks = codex_identity && (program_codex || pane_id.is_some());
    // One vetted home for the install, the trust write and the child's pin
    // (finding #2). `codex_home()` is in fact consulted twice — `auto_install()`
    // calls it, and `active_codex_home()` calls it again — but both reads happen
    // in this process from the same environment, so they agree. The BINARY half
    // is the one that is structurally pinned: `auto_install()` returns the very
    // paths its definitions name, and those values are what reach the trust
    // write below (issue #730).
    let mut installed_binary = None;
    let mut prompt_hook_live = false;
    let pinned_home = if installs_hooks {
        installed_binary = crate::codex_hooks_manage::auto_install();
        crate::codex_hooks_manage::active_codex_home()
    } else {
        None
    };

    // Scoped trust for the hooks just installed, in the SAME pinned home, for
    // the exact command the SAME install wrote (issue #730). No durable path
    // means nothing was installed, so there is nothing of ours to trust — fail
    // closed rather than trusting by signature alone.
    // The child's cwd is the wrapper's cwd, which is what Codex resolves hooks for.
    if let (Some(home), Some(binary_paths)) = (pinned_home.as_deref(), installed_binary.as_deref())
    {
        let cwd = std::env::current_dir().unwrap_or_else(|_| home.to_path_buf());
        // The longer `hooks/list` wait: this launch is the one the trust is for
        // (PRD #1631; see `SPAWN_HOOKS_LIST_TIMEOUT`).
        match crate::codex_hooks_manage::trust_deck_hooks_for_within(
            home,
            &cwd,
            binary_paths,
            crate::codex_hooks_manage::SPAWN_HOOKS_LIST_TIMEOUT,
        ) {
            // A zero that means "our own entry was unrecognisable" has already
            // warned from inside `trust_deck_hooks_in`; nothing here reports to a
            // user, so the count is all this path needs.
            //
            // A NON-zero is `info!` rather than `debug!` because the failure
            // beside it is `warn!`, and an asymmetry there costs a diagnosis:
            // issue #1033 had to say "zero successes cannot be proven from the
            // log alone" about a box carrying thousands of these warnings, since
            // the only thing that would have refuted it was logged below the
            // level anyone runs. One line per Codex spawn, on a path that
            // already writes one when it fails.
            Ok(outcome) if outcome.trusted() > 0 => {
                prompt_hook_live = outcome.reports_prompts();
                tracing::info!(
                    count = outcome.trusted(),
                    prompt_hook_live,
                    "codex: recorded scoped trust for deck hooks"
                )
            }
            Ok(outcome) => tracing::debug!(
                count = outcome.trusted(),
                "codex: recorded scoped trust for deck hooks"
            ),
            Err(e) => tracing::warn!(
                "codex: could not record scoped hook trust ({e}); deck events degrade to stdout \
                 classification, and this pane's automatic prompts are written once and not \
                 retried, since the deck cannot tell whether one arrived"
            ),
        }
    }

    // Issue #1703: the install and the trust above are for the wrapper's own
    // home and directory. A command that can move Codex off either one may
    // start it where none of the deck's hooks will run, so this spawn cannot
    // claim a prompt report will come, whatever the trust step recorded.
    let moves_codex = codex_identity && command_may_move_codex(program, args);
    if moves_codex {
        tracing::info!(
            "codex: the launch command can set its own CODEX_HOME or working directory, where \
             the deck's hooks may not run, so this pane declares that no submitted-prompt \
             report will come and its status is read from Codex's output"
        );
    }

    CodexSpawnPrep {
        pinned_home,
        prompt_reports_unavailable: codex_identity && (!prompt_hook_live || moves_codex),
    }
}

/// Shells whose `-c` script [`command_may_move_codex`] reads. A shell missing
/// here is treated like a launcher script: opaque.
const SCRIPT_SHELLS: &[&str] = &[
    "sh", "bash", "zsh", "dash", "ksh", "mksh", "oksh", "ash", "yash", "posh", "fish", "csh",
    "tcsh", "nu", "elvish", "xonsh",
];

/// Issue #1703: whether the wrapped command can start Codex with a
/// `CODEX_HOME` or a working directory other than the wrapper's, which are
/// what [`codex_spawn_prep`] installs and trusts the deck's hooks for.
///
/// It reads what the wrapper is handed and nothing it would have to run:
///
/// - `env …`: a `CODEX_HOME=` assignment, `-u CODEX_HOME`, a cleared
///   environment (`-i`, `-`), a directory change (`-C`, `--chdir`) or a split
///   string (`-S`), and then the command `env` runs, read the same way;
/// - `codex …`: its own `-C`/`--cd`;
/// - a shell from [`SCRIPT_SHELLS`] that runs a script given on its command
///   line (`-c`, fish's `-C`, `--command` and `--init-command`) — the shape a
///   pane runs a command such as `CODEX_HOME=… codex` or `cd … && codex` in
///   (issue #1685): any word of any argument that names `CODEX_HOME`, a `cd`,
///   `pushd`, `popd` or `chdir`, a `-C`/`--cd`/`--chdir` option, or an `env`
///   that moves Codex as above;
/// - `cmd` with `/C` or `/K` (PRD #164 review R2), the shape a Windows pane
///   runs a compound command in: any word of the command line after the
///   option that names `CODEX_HOME` in any case (`set CODEX_HOME=…`,
///   `set "codex_home=…"`), a `cd`, `chdir`, `pushd` or `popd` (`/d` or not),
///   or a `-C`/`--cd` option.
///
/// The program is named by its last path component, compared without case and
/// without a `.exe`, `.cmd`, `.bat` or `.com` suffix, so Windows' `cmd.exe`,
/// `codex.exe` and npm's `codex.cmd` read as `cmd` and `codex` on every host.
///
/// Errs towards `true`, which only makes the deck read the pane's status from
/// Codex's output as well as from its hooks: arguments are split on whitespace
/// and shell punctuation, not parsed, so a quoted `cd`, a `make -C …` before
/// Codex or a positional argument after the script counts. A launcher script
/// (`./run-codex.sh`, `devbox run codex-big`, a `.cmd` of the user's own) is
/// opaque here and reads `false`; one that sets `CODEX_HOME` or changes
/// directory inside itself is the residual the user docs name.
fn command_may_move_codex(program: &str, args: &[String]) -> bool {
    let name = program_name(program);
    match name.as_str() {
        "env" => env_may_move_codex(args),
        "codex" => args.iter().any(|arg| is_directory_option(arg)),
        "cmd" => cmd_may_move_codex(args),
        shell if SCRIPT_SHELLS.contains(&shell) => shell_may_move_codex(args),
        _ => false,
    }
}

/// [`command_may_move_codex`]'s name for `program`: its last component after a
/// `/` or `\`, lowercased, without a Windows executable suffix.
fn program_name(program: &str) -> String {
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let lower = base.to_ascii_lowercase();
    [".exe", ".cmd", ".bat", ".com"]
        .iter()
        .find_map(|suffix| lower.strip_suffix(suffix))
        .map(str::to_string)
        .unwrap_or(lower)
}

/// [`command_may_move_codex`] for `cmd`'s arguments: everything after the
/// first `/C` or `/K` (any case, its script attached or not) is the command
/// line cmd runs. Without either option cmd runs no command of its own, so it
/// is opaque here.
fn cmd_may_move_codex(args: &[String]) -> bool {
    let Some(at) = args.iter().position(|arg| {
        let lower = arg.to_ascii_lowercase();
        lower.starts_with("/c") || lower.starts_with("/k")
    }) else {
        return false;
    };
    let attached = &args[at][2..];
    let script = std::iter::once(attached)
        .chain(args[at + 1..].iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    cmd_script_may_move_codex(&script)
}

/// [`cmd_may_move_codex`] for the command line after `/C`: split on whitespace
/// and cmd's operators, with quotes trimmed from each word.
fn cmd_script_may_move_codex(script: &str) -> bool {
    script
        .split(|c: char| c.is_whitespace() || "&|()<>".contains(c))
        .map(|word| word.trim_matches('"'))
        .filter(|word| !word.is_empty())
        .any(|word| {
            let lower = word.to_ascii_lowercase();
            lower.contains("codex_home")
                || matches!(lower.as_str(), "cd" | "chdir" | "pushd" | "popd")
                || lower.starts_with("cd\\")
                || lower.starts_with("cd..")
                || is_directory_option(word)
        })
}

/// `-C`/`--cd` (Codex), `-C`/`--chdir` (`env`), with or without an attached
/// value.
fn is_directory_option(arg: &str) -> bool {
    (arg.starts_with("-C") && !arg.starts_with("--"))
        || arg == "--cd"
        || arg.starts_with("--cd=")
        || arg == "--chdir"
        || arg.starts_with("--chdir=")
}

/// [`command_may_move_codex`] for `env`'s arguments.
fn env_may_move_codex(args: &[String]) -> bool {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let arg = arg.as_str();
        if arg == "--" {
            // The end of `env`'s options, not of its assignments.
            return env_operands_move_codex(rest.as_slice());
        }
        if arg == "-" || arg == "--ignore-environment" || arg == "--split-string" {
            return true;
        }
        if arg.starts_with("--split-string=") || is_directory_option(arg) {
            return true;
        }
        if arg == "--unset" {
            if rest.next().is_some_and(|name| name == "CODEX_HOME") {
                return true;
            }
            continue;
        }
        if let Some(name) = arg.strip_prefix("--unset=") {
            if name == "CODEX_HOME" {
                return true;
            }
            continue;
        }
        if arg.starts_with("--") {
            continue;
        }
        if let Some(cluster) = arg.strip_prefix('-') {
            for (at, flag) in cluster.char_indices() {
                match flag {
                    'i' | 'S' => return true,
                    'u' | 'P' => {
                        let attached = &cluster[at + 1..];
                        let value = if attached.is_empty() {
                            rest.next().map(String::as_str)
                        } else {
                            Some(attached)
                        };
                        if flag == 'u' && value == Some("CODEX_HOME") {
                            return true;
                        }
                        break;
                    }
                    _ => {}
                }
            }
            continue;
        }
        // The first word that is not an option starts the operands: the
        // assignments, then the command `env` runs.
        let at = args.len() - rest.as_slice().len() - 1;
        return env_operands_move_codex(&args[at..]);
    }
    false
}

/// [`env_may_move_codex`] for `env`'s operands: `NAME=value` assignments, then
/// the command it runs, read by [`command_may_move_codex`].
fn env_operands_move_codex(operands: &[String]) -> bool {
    let assignments = operands
        .iter()
        .take_while(|operand| crate::event::is_env_assignment(operand))
        .count();
    if operands[..assignments]
        .iter()
        .any(|assignment| assignment.starts_with("CODEX_HOME="))
    {
        return true;
    }
    operands[assignments..]
        .split_first()
        .is_some_and(|(program, args)| command_may_move_codex(program, args))
}

/// [`command_may_move_codex`] for a shell's arguments: when the shell runs a
/// script given on its command line (`-c` alone or in a cluster such as `-lc`,
/// fish's `-C`, `--command`, `--init-command`), every argument that is not an
/// option is read as a script, which covers the script, an option's value and
/// the positional arguments after it alike, and so is a script attached to its
/// short option (`-Ccd /x`). A shell that runs a file or reads
/// standard input is opaque here.
fn shell_may_move_codex(args: &[String]) -> bool {
    const SCRIPT_OPTIONS: [&str; 2] = ["--command", "--init-command"];
    let inline = args.iter().any(|arg| {
        SCRIPT_OPTIONS.iter().any(|option| {
            arg.strip_prefix(option)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
        }) || (!arg.starts_with("--")
            && arg
                .strip_prefix('-')
                .or_else(|| arg.strip_prefix('+'))
                .is_some_and(|cluster| cluster.contains(['c', 'C'])))
    });
    inline
        && args.iter().any(|arg| {
            let script = SCRIPT_OPTIONS
                .iter()
                .find_map(|option| arg.strip_prefix(option)?.strip_prefix('='));
            match script.or_else(|| attached_script(arg)) {
                Some(script) => script_may_move_codex(script),
                None => {
                    !arg.starts_with('-') && !arg.starts_with('+') && script_may_move_codex(arg)
                }
            }
        })
}

/// The script attached to a short `-c`/`-C` option in the same argument, as
/// fish's `-Ccd /elsewhere` passes it: whatever follows the first `c` or `C`
/// in a `-`/`+` option cluster. `None` when nothing follows it.
fn attached_script(arg: &str) -> Option<&str> {
    if arg.starts_with("--") {
        return None;
    }
    let cluster = arg.strip_prefix('-').or_else(|| arg.strip_prefix('+'))?;
    let at = cluster.find(['c', 'C'])?;
    Some(&cluster[at + 1..]).filter(|script| !script.is_empty())
}

/// [`command_may_move_codex`] for a shell's `-c` script.
fn script_may_move_codex(script: &str) -> bool {
    let words: Vec<String> = script
        .split(|c: char| c.is_whitespace() || ";&|(){}`".contains(c))
        .map(|word| word.trim_matches(|c| c == '\'' || c == '"' || c == '\\' || c == '$'))
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect();
    words.iter().enumerate().any(|(at, word)| {
        word.contains("CODEX_HOME")
            || matches!(word.as_str(), "cd" | "pushd" | "popd" | "chdir")
            || is_directory_option(word)
            || (word == "env" && env_may_move_codex(&words[at + 1..]))
    })
}

/// PRD #20 R20-002: the last catchable termination signal delivered to the
/// wrapper (0 = none). Set by [`handle_wrap_signal`] (async-signal-safe: a lone
/// atomic store) and observed by BOTH wrap reap loops (PTY and pipe), which
/// forward it to the child's process group, escalate after a grace window, and
/// return through normal cleanup so [`RawModeGuard`] restores the terminal and
/// the child is always reaped — no raw-mode-left-on-signal, no orphaned child.
static WRAP_PENDING_SIGNAL: AtomicI32 = AtomicI32::new(0);

#[cfg(unix)]
extern "C" fn handle_wrap_signal(sig: libc::c_int) {
    WRAP_PENDING_SIGNAL.store(sig, Ordering::SeqCst);
}

/// Test-only self-defense for the wrapper: the orphan watchdog + max-lifetime
/// backstop that `daemon serve` has had all along (`daemon::run_daemon_with`),
/// applied to `wrap`.
///
/// Both env vars were previously read ONLY by the daemon, so a wrapper whose
/// test died without running its cleanup `Drop` (SIGKILL / panic-abort / nextest
/// timeout) leaked to PID 1 and stayed there **forever** — no orphan exit, no
/// lifetime cap. Observed in the wild: three `wrap --agent codex` stubs alive
/// for three days from a worktree that had already been deleted, two of them
/// spinning a `while [ ! -e "$WRAP_START" ]; do sleep 0.01; done` shell loop at
/// ~100 wakeups/second against a sentinel whose tempdir was long gone.
///
/// Termination is requested through [`WRAP_PENDING_SIGNAL`] rather than by
/// exiting or killing directly, so it takes the SAME audited path a real
/// SIGTERM takes: the reap loop forwards to the child's process group and
/// escalates to `SIGKILL` after [`crate::agent_pty::WRAP_TERMINATE_GRACE`]
/// (so a child that traps `TERM` still dies), and [`RawModeGuard`] still
/// restores the terminal. Both reap loops poll on a 50 ms cadence and call
/// `SignalForwarder::tick`, so the store is observed promptly.
///
/// Env-gated and OFF by default: a production wrapper sets neither var and so
/// never arms the thread.
#[cfg(unix)]
fn arm_wrap_self_defense() {
    use crate::agent_pty::{
        DOT_AGENT_DECK_EXIT_WHEN_ORPHANED, DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS,
    };
    use crate::daemon::{parse_bool_flag, parse_max_lifetime_secs, should_exit_orphaned};

    let exit_when_orphaned = std::env::var(DOT_AGENT_DECK_EXIT_WHEN_ORPHANED)
        .map(|v| parse_bool_flag(&v))
        .unwrap_or(false);
    let max_lifetime = std::env::var(DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS)
        .ok()
        .and_then(|v| parse_max_lifetime_secs(&v));
    // `checked_add`, not `+`: `parse_max_lifetime_secs` accepts every positive
    // `u64`, and `Instant + Duration` PANICS on overflow — so an exported
    // `DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS=18446744073709551615` would abort
    // the wrapper at startup rather than bound it. An unrepresentable deadline
    // is one nothing can reach, so it degrades to "no cap", which is what the
    // absurd value asked for; the guard below then declines to arm a thread
    // with nothing left to watch instead of leaking one that spins forever.
    // The harness clamps to 300 s (`tests/common/child_lifetime_bound.rs`)
    // before this is ever read — this is the path for a value that did not come
    // from the harness.
    let deadline = max_lifetime.and_then(|d| Instant::now().checked_add(d));
    if !exit_when_orphaned && deadline.is_none() {
        return;
    }

    let original_ppid = crate::platform::proc::current_ppid();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let orphaned = exit_when_orphaned
                && should_exit_orphaned(original_ppid, crate::platform::proc::current_ppid());
            let expired = deadline.is_some_and(|d| Instant::now() >= d);
            if orphaned || expired {
                WRAP_PENDING_SIGNAL.store(libc::SIGTERM, Ordering::SeqCst);
                return;
            }
        }
    });
}

/// Poll cadence of the forked child-group backstop below.
///
/// Also the width of its pid-reuse window, and the honest framing of that is a
/// **bounded same-UID residual, not an impossibility**. The reaper signals ONLY
/// at its deadline and only after re-checking that the group is still there, so
/// for it to reach an unrelated group the original would have to die and the
/// kernel hand the same number back out inside one tick. At 250 ms that needs
/// the whole pid space to wrap in a quarter of a second — >130k forks/second
/// even on a host pinned to the 32768 default, and correspondingly less on a
/// small pid namespace, which is the case this estimate does not generalise to.
/// It is a narrow window rather than a closed one: a revalidated numeric PGID
/// carries no identity, so nothing here can *prove* the group it signals is the
/// one it armed on. Unix permission checks still rule out signalling another
/// user; what remains possible is same-UID self-harm inside that window. A
/// strict guarantee would need an OS-owned containment mechanism that names the
/// processes rather than a number — a dedicated cgroup or equivalent — which is
/// a larger change than this backstop. See also `docs/develop/e2e-temp-dirs.md`
/// on why this codebase refuses to *infer* pid reuse; this bounds the window
/// instead of guessing at it.
#[cfg(unix)]
const CHILD_GROUP_BACKSTOP_POLL: Duration = Duration::from_millis(250);

/// How often the forked backstop re-sweeps for its tag once the child's group
/// is gone and a sweep found something still carrying it (issue #2132).
///
/// That first sweep runs the moment the group goes, which is also the moment
/// the rest of the pane's tree is coming down: a Codex the wrapper put in a
/// session of its own, the wrapper's own reaper (a fork of the wrapper, so its
/// environment carries the tag), a helper still exiting. Each is gone a moment
/// later. Before this the result of that one sweep was latched, so a reaper
/// that caught the tree mid-teardown waited out the whole cap with nothing
/// left to end — measured after `inbox/probe/041`: two daemon-forked reapers
/// at `ppid` of the user's subreaper, fixture cwd deleted, still waiting 30 s
/// after the test while no process on the machine carried either tag. A
/// re-sweep is a `/proc` walk rather than a `killpg(…, 0)`, so it runs at this
/// slower cadence, not at [`CHILD_GROUP_BACKSTOP_POLL`].
#[cfg(unix)]
const CHILD_GROUP_BACKSTOP_RESWEEP: Duration = Duration::from_secs(2);

/// Floor for the forked reaper's fallback close loop: never scan fewer
/// descriptors than this, whatever `RLIMIT_NOFILE` says. A wrapper holds well
/// under a dozen (the inner PTY master, the redirected-descriptor pipes, the std
/// fds), so 1024 covers every one it opened itself; `close(2)` on an
/// already-closed descriptor is a harmless `EBADF`.
///
/// This USED to be the whole story, and it was not enough. Descriptor *count*
/// does not bound descriptor *number*: a caller can enter `wrap` holding a
/// non-`CLOEXEC` descriptor above 1023, and once enough low numbers are taken
/// `openpty` will hand back the inner master up there too. The reaper never
/// `exec`s, so `FD_CLOEXEC` does nothing for it — anything it keeps open, it
/// keeps until the cap, which for a retained inner master means postponing the
/// very hangup this backstop exists to guarantee. Measured on the dev box this
/// was found on: `RLIMIT_NOFILE` soft is **524288**, i.e. 512x this floor.
#[cfg(unix)]
const CHILD_GROUP_BACKSTOP_MIN_FD: libc::c_int = 1024;

/// Ceiling for that same fallback loop, so a container's enormous
/// `RLIMIT_NOFILE` cannot turn it into a stall.
///
/// The loop is one `close(2)` per number and its cost is linear; measured on the
/// dev box, in a release build: 1024 calls take **0.41 ms**, 65 536 take
/// **28.8 ms**, and 1 048 576 take **416 ms**. A soft limit of 1 073 741 816 is
/// an ordinary container setting, so the unclamped loop is minutes of syscalls
/// in a process whose whole job is to poll every 250 ms. 65 536 keeps the worst
/// case inside a single poll tick, is paid once per reaper, and still covers
/// 64x more descriptor space than the old fixed bound.
///
/// On Linux none of this runs: `close_range(2)` closes the entire table in one
/// syscall (measured at **1.4 µs** for `close_range(900, UINT_MAX)`), and the
/// loop is only reached if that syscall is unavailable — a pre-5.9 kernel, a
/// seccomp policy that denies it — or the platform is not Linux at all.
#[cfg(unix)]
const CHILD_GROUP_BACKSTOP_MAX_FD: libc::c_int = 65_536;

/// How far the forked reaper's fallback close loop should count, read BEFORE the
/// `fork` so the post-fork path stays async-signal-safe.
///
/// `getrlimit` is not on POSIX's async-signal-safe list, and neither is
/// `sysconf(_SC_OPEN_MAX)`; that is exactly why the old code used a hard-coded
/// number instead of asking. Asking here and passing the answer down as a plain
/// integer keeps the child arm to `close`/`syscall` and gets a real bound.
/// Clamped into [`CHILD_GROUP_BACKSTOP_MIN_FD`]..=[`CHILD_GROUP_BACKSTOP_MAX_FD`]
/// so neither a tiny limit nor `RLIM_INFINITY` can make it useless or endless.
#[cfg(unix)]
fn child_group_backstop_close_ceiling() -> libc::c_int {
    // SAFETY: `getrlimit` fills the `rlimit` it is handed and touches nothing
    // else. A failure leaves the zeroed value, which the clamp lifts to the
    // floor — the old behaviour.
    let mut limit: libc::rlimit = unsafe { std::mem::zeroed() };
    let soft = if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } == 0 {
        limit.rlim_cur
    } else {
        0
    };
    let soft = libc::c_int::try_from(soft).unwrap_or(libc::c_int::MAX);
    soft.clamp(CHILD_GROUP_BACKSTOP_MIN_FD, CHILD_GROUP_BACKSTOP_MAX_FD)
}

/// Resolve this spawn's lifetime tag and put it in the child's environment, so
/// the forked reaper can still find that child's descendants after they have
/// left its process group (issue #861 — see [`child_group_backstop_main`]).
///
/// Usually the tag is one this wrapper already carries, because a deck-spawned
/// wrapper is itself a child of `agent_pty::spawn` and inherited the pane's;
/// [`crate::lifetime_tag::LifetimeTag::for_child`] reuses it so one tag covers
/// the whole subtree. A wrapper invoked directly — a developer's
/// `dot-agent-deck wrap`, `tests/wrap_io.rs`,
/// `tests/agent_lifetime_bound.rs` — mints its own. Setting the variable
/// explicitly either way rather than relying on inheritance costs nothing and
/// keeps the child's environment right even if some path between here and the
/// exec scrubs it.
///
/// `None` in production: [`crate::lifetime_tag::LifetimeTag::for_child`]
/// returns nothing unless `DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS` names a cap,
/// which the test harness sets and nothing else does. A production wrapper
/// therefore exports no extra variable and behaves exactly as before.
#[cfg(unix)]
fn inject_lifetime_tag(cmd: &mut StdCommand) -> Option<crate::lifetime_tag::LifetimeTag> {
    let tag = crate::lifetime_tag::LifetimeTag::for_child()?;
    cmd.env(
        crate::lifetime_tag::DOT_AGENT_DECK_TEST_LIFETIME_TAG,
        tag.value(),
    );
    Some(tag)
}

/// Issue #657: a test-only hard bound on the WRAPPED CHILD's process group that
/// deliberately does NOT depend on this wrapper staying alive.
///
/// [`arm_wrap_self_defense`] bounds the *wrapper*. The child is bounded only
/// transitively — by a reap loop calling [`kill_pid_group`], which requires the
/// wrapper to still be running to call it. Every path that ends a wrapper
/// *without* letting it reap therefore strands the child: an uncatchable
/// `SIGKILL` (the deck's own escalation past
/// [`crate::agent_pty::AGENT_TERMINATE_GRACE`], a
/// registry `force_kill_and_wait`, an OOM kill, a nextest timeout) is not
/// something [`SignalGuard`] can convert into a tidy teardown. And the child is
/// [`child_pre_exec`]'d into its own session, so once the wrapper is gone
/// *nothing above it can signal that group at all* — not the daemon, not the
/// deck, not the test harness's `killpg` of its own group.
///
/// Measured on 2026-08-23: four such Codex children alive at 21–29 minutes with
/// `ppid=1` and `pgrp == sid == own pid`, and historically one at 8 days, with
/// 385 directories / 14.2 GB accrued behind them. Note what an orphan does and
/// does not do to those roots: `cargo xtask clean-e2e-tmp` reads ownership off
/// the **test process's** pid in the root's NAME, not off the orphan, so a root
/// whose owning test is dead is `dead-pid` and reapable once the dead-owner
/// floor passes even with an orphan still sitting in a deleted directory under
/// it.
/// What the orphan costs instead is a persistent unkillable process, the deleted
/// files' disk blocks retained for as long as it runs, a polluted `ps` for every
/// later diagnosis, and the chance of it writing paths back under a root that
/// was just removed.
///
/// So fork a reaper that outlives us. It:
/// - `setsid`s out of the wrapper's process group FIRST — the deck tears a
///   wrapper down with `killpg(wrapper_pgid, …)`, which would otherwise take the
///   reaper down alongside the very wrapper whose death it exists to survive;
/// - closes every inherited descriptor, so it cannot hold the inner PTY master
///   or the child's stdin pipe open and suppress the EOF/`SIGHUP` that would
///   otherwise end the child on its own;
/// - polls the child's group and exits the moment it is gone — the normal case,
///   within one [`CHILD_GROUP_BACKSTOP_POLL`] of any clean teardown;
/// - and, if the group is still alive at the deadline, walks the same
///   `SIGTERM` → [`crate::agent_pty::WRAP_TERMINATE_GRACE`] → `SIGKILL` path the
///   reap loop walks.
///
/// It is itself bounded by deadline + grace and holds no descriptor, so it can
/// never become the leak it exists to prevent.
///
/// **It is forked after `spawn` returns, so there is a window with no reaper.**
/// The child is already running by then, and a wrapper `SIGKILL`ed before this
/// fork completes leaves nothing holding the deadline. On the PTY path the
/// inner master's hangup still ends the child; on the pipe path the child sees
/// at most an EOF on its stdin, which ends only a child that reads it.
/// The window is one scheduling gap wide rather than zero, and issue #963 is a
/// test that used to land its `SIGKILL` inside it under CI load.
///
/// **Telling a reaper apart from the leak it hunts.** It is a `fork` of this
/// wrapper, so it keeps the wrapper's argv and shows up in `ps` looking like a
/// second `dot-agent-deck wrap --agent … -- …` at `ppid=1`. Given #657 is partly
/// a story about stale processes producing misleading evidence, the two
/// discriminators are worth knowing, and both were measured on a live pair:
/// a reaper has an **empty** `/proc/<pid>/fd` (it closed everything) where a real
/// wrapper holds ~9, and its `pgid == sid != its own pid` (it inherited the
/// intermediate's session) where a stranded wrapper or agent child has
/// `pgid == sid == its own pid`.
///
/// Env-gated on `DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS` exactly like
/// [`arm_wrap_self_defense`], and for the same reason: a production wrapper never
/// sets it, forks nothing, and behaves precisely as before.
///
/// Deliberately NOT a substitute for the `setsid` in [`child_pre_exec`]: the
/// wrapper needs the child in its own group so `killpg` targets the child and
/// its descendants and nothing else. This adds a second, independent holder of
/// that same kill rather than trading the grouping away.
///
/// # Two callers since issue #861, and the second is the one that matters
///
/// `wrap`'s two spawn paths were the only callers, which covered exactly the
/// agents `wrap_launch_command` rewrites — the `IntegrationStrategy::Wrapper`
/// ones. Codex is one; **Claude Code is not** (it is `NativeHooks` and is
/// spawned bare), and the orphan #861 measured was a Claude Code Bash-tool
/// shell. So `agent_pty::spawn` calls this too, at the boundary every launch
/// path funnels through, and a pane gets a reaper whether or not there is a
/// wrapper in the middle. The `tag` parameter is what the two callers share
/// downwards: `LifetimeTag::for_child` reuses an inherited tag rather than
/// minting over it, so a deck-spawned wrapper's reaper and the pane's own reaper
/// hunt the same needle.
#[cfg(unix)]
pub(crate) fn arm_child_group_backstop(
    child_pid: libc::pid_t,
    tag: Option<crate::lifetime_tag::LifetimeTag>,
) {
    use crate::agent_pty::DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS;
    use crate::daemon::parse_max_lifetime_secs;

    if child_pid <= 0 {
        return;
    }
    let Some(max_lifetime) = std::env::var(DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS)
        .ok()
        .and_then(|v| parse_max_lifetime_secs(&v))
    else {
        return;
    };

    // Read BEFORE the fork: `getrlimit` is not async-signal-safe, and the child
    // arm below must be. It travels down as a plain integer.
    let close_ceiling = child_group_backstop_close_ceiling();

    // SAFETY: `fork` from a threaded process is defined as long as the child
    // touches nothing but async-signal-safe libc calls before `_exit` — which is
    // all either child arm below does. No allocation, no locks, no `tracing`, no
    // Rust destructor runs on those paths.
    let forked = unsafe { libc::fork() };
    match forked {
        -1 => {
            // Non-fatal: the wrapper's own backstop is unaffected, and this net
            // only exists under test. Say so rather than failing the launch.
            tracing::warn!(
                "could not fork the wrapped-child lifetime backstop; a SIGKILL'd \
                 wrapper may strand its agent child"
            );
        }
        // SAFETY (both child arms): see the note on the `fork` above.
        0 => unsafe {
            // Intermediate: escape the wrapper's group, then fork the reaper and
            // exit at once so the reaper is reparented to init instead of
            // lingering as a zombie under a wrapper that never waits for it.
            libc::setsid();
            if libc::fork() == 0 {
                child_group_backstop_main(child_pid, tag, max_lifetime, close_ceiling);
            }
            libc::_exit(0);
        },
        intermediate => {
            // Reap the intermediate immediately; all it does is `setsid`, fork
            // and `_exit`, so this cannot block, and targeting its pid cannot
            // steal the wrapped child's status from the reap loop. `SignalGuard`
            // is installed by now and deliberately does not set `SA_RESTART`, so
            // a signal landing in this window would `EINTR` the wait and leave a
            // zombie behind — retry rather than leak one.
            let mut status: libc::c_int = 0;
            loop {
                // SAFETY: `intermediate` is this process's own child, just forked.
                let reaped = unsafe { libc::waitpid(intermediate, &mut status, 0) };
                if reaped >= 0
                    || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
                {
                    break;
                }
            }
        }
    }
}

/// Body of the forked reaper described on [`arm_child_group_backstop`]. Runs in
/// a fresh single-threaded process and so restricts itself to async-signal-safe
/// libc calls (`signal`, `close`, `clock_gettime`, `nanosleep`, `killpg`,
/// `kill`, `getpid`, and — through [`crate::lifetime_tag::signal_tagged`] —
/// `open` / `read` / `getdents64`). Never returns.
///
/// # The group half, and the half a group cannot reach (issue #861)
///
/// `killpg(child_pid, …)` reaches the child and everything that stayed in its
/// process group, which is most of what an agent spawns. It reaches nothing that
/// left, and agents put processes outside the group as a matter of routine —
/// Claude Code's Bash tool `setsid`s every shell it runs into a session of its
/// own. Such a process inherits the cap in its environment and, before this,
/// was bounded by nothing: measured on the shared dev box, pid 2043710 at
/// `PPID 1` carrying `DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS=300` and alive four
/// days.
///
/// So the deadline now signals two sets: the child's process group, and every
/// process still carrying this spawn's [`crate::lifetime_tag::LifetimeTag`].
/// The two overlap heavily and that is fine — a second signal to a process
/// already being torn down is a no-op.
///
/// **The early exit had to change with it, and that is the substance rather than
/// a detail.** This loop used to `_exit(0)` the moment the child's group was
/// gone, on the reasoning that nothing was left to bound. An escapee falsifies
/// that: it outlives the group by definition, and the reported orphan's group
/// was long gone. So group death now triggers one tag sweep instead of an exit —
/// if nothing carries the tag the reaper still exits immediately, exactly as
/// before, and if something does the reaper stays to its deadline and ends it
/// there. While it waits it sweeps again every
/// [`CHILD_GROUP_BACKSTOP_RESWEEP`] and exits once nothing carries the tag
/// (issue #2132). The escapee's own cap says it may run until then, so killing it early
/// would be the reaper deciding a question the cap has already answered.
///
/// **What this does not cover.** A `SIGKILL` aimed at the reaper itself leaves
/// the deadline with no holder, and nothing here changes that — the reaper
/// leaves its parent's group so a group kill cannot take it, but a direct signal
/// still can. Nor does it reach a descendant that rebuilt its environment and
/// dropped the tag. And on a non-Linux Unix the sweep is a no-op returning `0`,
/// so the group half is all there is; see [`crate::lifetime_tag`].
#[cfg(unix)]
fn child_group_backstop_main(
    child_pid: libc::pid_t,
    tag: Option<crate::lifetime_tag::LifetimeTag>,
    max_lifetime: Duration,
    close_ceiling: libc::c_int,
) -> ! {
    // SAFETY: every call here is async-signal-safe, as required after `fork` in
    // a threaded process. `child_pid` is the wrapper's own child, `setsid`'d in
    // its pre-exec, so it is also its group id.
    unsafe {
        // A forked copy inherits `SignalGuard`'s handlers, and a reaper that
        // swallows SIGTERM is its own leak.
        for signo in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            libc::signal(signo, libc::SIG_DFL);
        }
        close_all_descriptors(close_ceiling);

        let self_pid = libc::getpid();
        // Signalling by tag with signal 0 delivers nothing and counts, which is
        // how "is any escapee still out there?" is asked without disturbing one.
        let tagged = |signal: libc::c_int| -> usize {
            match tag {
                // SAFETY (under this fn's enclosing `unsafe`): `signal_tagged`
                // is async-signal-safe by contract — no allocation and no call
                // off POSIX's list. See its docs.
                Some(tag) => crate::lifetime_tag::signal_tagged(tag.needle(), signal, self_pid),
                None => 0,
            }
        };

        let deadline = monotonic_millis().saturating_add(millis_saturating(max_lifetime));
        // Set once the group is gone AND a sweep found an escapee still holding
        // the tag, which is the only reason to keep waiting past group death.
        // While it is unset the poll stays a `killpg(…, 0)`; once it is set the
        // sweep is repeated every `CHILD_GROUP_BACKSTOP_RESWEEP`, not every
        // poll, and the reaper exits the first time nothing carries the tag
        // (issue #2132): an escapee that has gone needs no deadline held for it.
        let mut escapees_pending = false;
        let mut next_sweep: i64 = 0;
        while monotonic_millis() < deadline {
            if escapees_pending {
                if monotonic_millis() >= next_sweep {
                    if tagged(0) == 0 {
                        libc::_exit(0);
                    }
                    next_sweep = monotonic_millis()
                        .saturating_add(millis_saturating(CHILD_GROUP_BACKSTOP_RESWEEP));
                }
            } else if !pid_group_alive(child_pid) {
                if tagged(0) == 0 {
                    libc::_exit(0);
                }
                escapees_pending = true;
                next_sweep = monotonic_millis()
                    .saturating_add(millis_saturating(CHILD_GROUP_BACKSTOP_RESWEEP));
            }
            sleep_millis(millis_saturating(CHILD_GROUP_BACKSTOP_POLL));
        }

        // Re-check before signalling: the group id is a bare number carrying no
        // identity, so signalling one that has been gone since the last poll
        // risks a reused pgid. See [`CHILD_GROUP_BACKSTOP_POLL`] on how narrow
        // that window is and why it is bounded rather than closed. A tag needs
        // no such check — it names this spawn, not a number the kernel reissues.
        let group_alive = pid_group_alive(child_pid);
        if group_alive {
            libc::killpg(child_pid, libc::SIGTERM);
        }
        let escapees = tagged(libc::SIGTERM);
        if !group_alive && escapees == 0 {
            libc::_exit(0);
        }

        let escalate = monotonic_millis()
            .saturating_add(millis_saturating(crate::agent_pty::WRAP_TERMINATE_GRACE));
        while monotonic_millis() < escalate {
            // Only the group's departure can shorten the grace: an escapee was
            // just sent a SIGTERM it may be ignoring, and re-sweeping `/proc`
            // every 50 ms to find out would cost more than waiting out 1.5 s.
            if escapees == 0 && !pid_group_alive(child_pid) {
                libc::_exit(0);
            }
            sleep_millis(50);
        }
        // Re-checked here rather than trusting `group_alive` from before the
        // grace window: with an escapee pending, that window is now 1.5 s of
        // not looking, and the original code could never arrive here with a
        // dead group because it exited the loop the moment the group went.
        if pid_group_alive(child_pid) {
            libc::killpg(child_pid, libc::SIGKILL);
        }
        tagged(libc::SIGKILL);
        libc::_exit(0);
    }
}

/// Close every descriptor the forked reaper inherited, including 0/1/2.
///
/// The reaper must hold nothing: a retained inner PTY master would suppress the
/// hangup that ends the child on its own, and a retained file or socket would
/// keep a resource alive in a process the wrapper never waits for. It never
/// `exec`s, so `FD_CLOEXEC` is no help to it — closing is the only lever.
///
/// Two strategies, in order. On Linux, `close_range(2)` closes the whole table
/// in one syscall regardless of how high the numbers go; that is a single trap
/// with no libc state behind it, so it is safe after `fork`. Everywhere else —
/// and on a Linux too old for it (pre-5.9) or one whose seccomp policy denies it
/// — fall back to a bounded `close` loop, counting to a ceiling
/// [`child_group_backstop_close_ceiling`] read before the fork.
///
/// `close(2)` on an already-closed descriptor is a harmless `EBADF`, so the loop
/// does not need to know which numbers are live. Both arms are
/// async-signal-safe.
///
/// # Safety
///
/// Runs after `fork` in a threaded process, so the caller must not rely on any
/// descriptor afterwards. Every call here is async-signal-safe.
#[cfg(unix)]
unsafe fn close_all_descriptors(ceiling: libc::c_int) {
    #[cfg(target_os = "linux")]
    {
        // The raw syscall rather than glibc's `close_range` wrapper: the wrapper
        // exists only on `target_env = "gnu"`, and this is the same trap on musl.
        // SAFETY: `close_range` takes three integers and returns one; it touches
        // no memory of ours.
        if unsafe { libc::syscall(libc::SYS_close_range, 0_u32, libc::c_uint::MAX, 0_i32) } == 0 {
            return;
        }
    }
    for fd in 0..ceiling {
        // SAFETY: `close` on an arbitrary integer is defined — an unopened one
        // simply returns `EBADF`.
        unsafe { libc::close(fd) };
    }
}

/// A [`Duration`] as whole milliseconds in the reaper's `i64` clock domain,
/// saturating instead of wrapping.
///
/// `d.as_millis()` is a `u128`, and a bare `as i64` **truncates**: it keeps the
/// low 64 bits and reinterprets them signed. So `DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS`
/// values that are merely absurd become actively wrong rather than merely large
/// — `2^54` seconds truncates to a *negative* offset, which makes the deadline
/// already past and the reaper `SIGTERM`s the child on its first tick. That is
/// the exact opposite of what an enormous cap asked for, and it is silent.
/// `i64::MAX` milliseconds is ~292 million years, so saturating is
/// indistinguishable from "no deadline" in practice while staying total.
///
/// Async-signal-safe: pure arithmetic, no allocation, no libc call.
fn millis_saturating(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

/// `CLOCK_MONOTONIC` in milliseconds. Async-signal-safe (`clock_gettime` is on
/// POSIX's list), unlike anything that would allocate or lock — which is why the
/// reaper carries its own clock instead of using [`Instant`].
#[cfg(unix)]
fn monotonic_millis() -> i64 {
    // SAFETY: `clock_gettime` fills the `timespec` it is handed and touches
    // nothing else.
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
    }
    (ts.tv_sec as i64)
        .saturating_mul(1000)
        .saturating_add((ts.tv_nsec as i64) / 1_000_000)
}

/// A monotonic clock in milliseconds off Unix, where no forked reaper needs
/// one that is async-signal-safe: time since this process first asked, plus
/// one, so it never reads as [`InterfaceWatch`]'s "nothing written yet" `0`.
#[cfg(not(unix))]
fn monotonic_millis() -> i64 {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    millis_saturating(EPOCH.get_or_init(Instant::now).elapsed()).saturating_add(1)
}

/// Async-signal-safe sleep for the forked reaper. A short sleep cut off by a
/// signal simply shortens one poll tick; both loops re-check their deadline
/// against the clock rather than counting ticks, so an early return cannot move
/// a deadline.
#[cfg(unix)]
fn sleep_millis(millis: i64) {
    let ts = libc::timespec {
        tv_sec: (millis / 1000) as libc::time_t,
        tv_nsec: ((millis % 1000) * 1_000_000) as _,
    };
    // SAFETY: `nanosleep` reads one `timespec` and writes nothing through the
    // null remainder pointer.
    unsafe {
        libc::nanosleep(&ts, std::ptr::null_mut());
    }
}

/// Whether any process still belongs to process group `pgid`. A failed
/// `killpg(pgid, 0)` means `ESRCH` here — the reaper and the group share a uid,
/// so `EPERM` is not reachable — i.e. the group is gone and there is nothing
/// left to bound.
#[cfg(unix)]
fn pid_group_alive(pgid: libc::pid_t) -> bool {
    // SAFETY: signal 0 performs the existence/permission check only; it delivers
    // nothing.
    unsafe { libc::killpg(pgid, 0) == 0 }
}

/// PRD #20 finding #12: a RESTORABLE guard that installs async handlers for
/// `SIGTERM` / `SIGHUP` / `SIGINT` and restores the previous dispositions on
/// drop. It is installed BEFORE the child is spawned so a signal arriving in the
/// spawn/setup window is still recorded (and forwarded by the reap loop) instead
/// of terminating the wrapper outright and orphaning the child. `SA_RESTART` is
/// intentionally NOT set so a blocked read returns `EINTR` and the loops react
/// promptly; the pump read loops treat `Interrupted` as retry, not end-of-stream.
#[cfg(unix)]
struct SignalGuard {
    previous: Vec<(libc::c_int, libc::sigaction)>,
}

#[cfg(unix)]
impl SignalGuard {
    fn install() -> Self {
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = handle_wrap_signal as *const () as libc::sighandler_t;
        unsafe {
            libc::sigemptyset(&mut action.sa_mask);
        }
        action.sa_flags = 0;
        let mut previous = Vec::new();
        for sig in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
            unsafe {
                libc::sigaction(sig, &action, &mut old);
            }
            previous.push((sig, old));
        }
        Self { previous }
    }
}

#[cfg(unix)]
impl Drop for SignalGuard {
    fn drop(&mut self) {
        for (sig, old) in &self.previous {
            // SAFETY: `old` is the disposition this guard captured at install.
            unsafe {
                libc::sigaction(*sig, old, std::ptr::null_mut());
            }
        }
    }
}

/// Send `signal` to the wrapped child's entire process group (so descendants
/// that inherited its session are torn down too), falling back to the direct
/// child pid if the group send fails. The child is `setsid`'d in its pre-exec
/// (see [`child_pre_exec`]) so its process-group id equals its pid.
#[cfg(unix)]
fn kill_pid_group(pid: libc::pid_t, signal: libc::c_int) {
    if pid <= 0 {
        return;
    }
    // SAFETY: `killpg`/`kill` are async-signal-safe; `pid` is this wrapper's own
    // child, made a session/group leader via `setsid`, so this targets only its
    // group (or, on fallback, the child itself).
    let sent = unsafe { libc::killpg(pid, signal) };
    if sent != 0 {
        unsafe {
            libc::kill(pid, signal);
        }
    }
}

/// Per-loop signal forwarding + escalation shared by the PTY and pipe reap loops
/// (PRD #20 finding #12). Forwards the first catchable termination signal to the
/// child's process group, arms a grace window, and escalates to `SIGKILL` once
/// it elapses — so a signalled wrapper never orphans a long-running child.
#[cfg(unix)]
struct SignalForwarder {
    pid: libc::pid_t,
    escalate_deadline: Option<Instant>,
}

#[cfg(unix)]
impl SignalForwarder {
    fn new(pid: libc::pid_t) -> Self {
        Self {
            pid,
            escalate_deadline: None,
        }
    }

    /// Forward a pending signal (if any) to the child group and escalate to
    /// `SIGKILL` once the grace window elapses. Call once per reap-loop iteration.
    fn tick(&mut self) {
        let sig = WRAP_PENDING_SIGNAL.swap(0, Ordering::SeqCst);
        if sig != 0 {
            self.terminate_with(sig);
        }
        if let Some(deadline) = self.escalate_deadline
            && Instant::now() >= deadline
        {
            kill_pid_group(self.pid, libc::SIGKILL);
        }
    }

    /// Begin termination with `signal`, arming the escalation grace window once.
    /// Also used by the PTY path's downstream-closed teardown (R20-001).
    fn terminate_with(&mut self, signal: libc::c_int) {
        if self.escalate_deadline.is_none() {
            kill_pid_group(self.pid, signal);
            // Strictly shorter than the deck's own grace against THIS wrapper —
            // we are the only process that can signal the agent's group, so we
            // have to finish before the deck kills us. See
            // `WRAP_TERMINATE_GRACE`.
            self.escalate_deadline = Some(Instant::now() + crate::agent_pty::WRAP_TERMINATE_GRACE);
        }
    }
}

/// Child pre-exec setup, run in the forked child before `exec` on both wrap
/// paths (PRD #20 finding #12). Resets inherited signal dispositions to their
/// defaults, starts a new session so the child owns its process group (the
/// [`kill_pid_group`] forwarding target), and — when `ctty_fd >= 0` — acquires
/// the inner PTY as the controlling terminal so line discipline (Ctrl+C→SIGINT),
/// job control, and SIGWINCH work for an interactive child. Only async-signal-
/// safe libc calls are used, as required between `fork` and `exec`.
#[cfg(unix)]
fn child_pre_exec(ctty_fd: RawFd) -> std::io::Result<()> {
    for signo in [
        libc::SIGTERM,
        libc::SIGHUP,
        libc::SIGINT,
        libc::SIGQUIT,
        libc::SIGCHLD,
        libc::SIGALRM,
    ] {
        // SAFETY: async-signal-safe; resets any inherited handler/ignore.
        unsafe {
            libc::signal(signo, libc::SIG_DFL);
        }
    }
    // SAFETY: async-signal-safe; new session → own process group.
    if unsafe { libc::setsid() } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: async-signal-safe; `ctty_fd` is one of the child's std fds backed
    // by the inner PTY slave. Acquire it as the controlling terminal.
    // `TIOCSCTTY`'s integer type differs by platform (e.g. `c_ulong` on Linux,
    // `c_uint` on macOS); cast to `ioctl`'s request type so this compiles on both.
    if ctty_fd >= 0 && unsafe { libc::ioctl(ctty_fd, libc::TIOCSCTTY as _, 0) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Open a fresh inner pseudo-terminal sized to `(rows, cols)`, returning the
/// owned master and slave descriptors.
///
/// Issue #668: the **master** is marked `FD_CLOEXEC` before it can be inherited
/// by anything. `openpty` hands back a plain descriptor, so without this the
/// wrapped child inherits the master of the very terminal it is sitting on —
/// measured on a live stand-in as `fd 3 -> /dev/ptmx` whose `fdinfo`
/// `tty-index` is its own slave. That keeps the master's reference count off
/// zero for as long as the child lives, so when the wrapper dies the slave never
/// hangs up, the child's `read` never returns, and it blocks forever: 221 such
/// orphans were censused on one dev box, the oldest alive 9.4 days, each still
/// holding a working directory the tooling had already deleted (they do NOT pin
/// that root `live-pid` — `clean-e2e-tmp` keys on the test process's pid in the
/// root's name, not on the orphan; what an orphan actually costs is a persistent unkillable process, the deleted files' disk blocks retained for as long as it runs, a polluted `ps` for every later diagnosis, and the chance of it writing paths back under a root that was just removed).
/// `portable_pty` — the crate every *unwrapped* pane is spawned through, and
/// whose panes were measured leaking 0 times in 39 trials — does exactly this at
/// its `unix.rs:57`, which is why the leak is wrapper-shaped.
///
/// This is structural rather than env-gated, so unlike
/// [`arm_child_group_backstop`] it holds on a Ctrl-C'd developer run, an OOM
/// kill, a panic-abort and the deck's own `killpg(SIGKILL)` escalation alike. It
/// is not inert in production, deliberately: a wrapped agent whose wrapper is
/// `SIGKILL`ed now exits with its terminal instead of surviving as an unkillable
/// process holding a dead one.
///
/// The **slave** is marked too, and for a smaller but real reason. `route` hands
/// `Stdio` clones of it (`OwnedFd::try_clone` is `F_DUPFD_CLOEXEC`, so the clones
/// are marked as well), and `std` `dup2`s those onto 0/1/2, which CLEARS
/// `FD_CLOEXEC` on the copy. So the child keeps its terminal on 0/1/2 and, via
/// `TIOCSCTTY` in [`child_pre_exec`], its controlling terminal — `pre_exec` runs
/// *before* exec, so `FD_CLOEXEC` cannot reach its `ioctl` at all. What closes at
/// exec is only the ORIGINAL, which the child has no use for: measured on a live
/// stand-in as a fourth `/dev/pts/<n>` entry at fd 4 beside the intended three.
///
/// That spare cannot retain the master side, so unlike the master it does not
/// recreate the self-pinning defect — when the last master closes, every slave
/// descriptor hangs up together. It is still not merely untidy. It is a
/// read/write **terminal capability** that survives the child or any descendant
/// closing or redirecting its standard streams, from which they can go on
/// reading input or writing wrapper-observed output outside the routes the
/// wrapper set up, and can hold the slave open long enough to force the bounded
/// post-exit drain/kill path below.
#[cfg(unix)]
fn open_inner_pty(rows: u16, cols: u16) -> std::io::Result<(OwnedFd, OwnedFd)> {
    // Issue #1884: on macOS the allocation alone is retried on a transient
    // failure, never the `cloexec` setup below it.
    let (master, slave) = crate::pty_open_retry::open_raw(|| {
        let mut master: RawFd = -1;
        let mut slave: RawFd = -1;
        let mut ws = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: `openpty` fills both descriptors on success; each is turned into an
        // `OwnedFd` exactly once so ownership (and close-on-drop) is unambiguous.
        let rc = unsafe {
            // macOS declares `termp`/`winp` as `*mut` while Linux uses `*const`;
            // `null_mut()` and `&mut ws` satisfy the `*mut` signature and coerce to
            // `*const` on Linux, so this call compiles on both.
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::addr_of_mut!(ws),
            )
        };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `openpty` returned two fresh, valid descriptors; each becomes an
        // `OwnedFd` exactly once here, so close-on-drop is unambiguous from now on.
        Ok(unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) })
    })?;
    // Owned first, then flagged: if either fails, both descriptors are already
    // owned and close on the early return instead of leaking (the ordering
    // `portable_pty` uses at `unix.rs:52-58`, and for the same reason). Both
    // ends, exactly as `portable_pty` marks both at that line — the master
    // because inheriting it is the defect, the slave because the child gets its
    // terminal from the `dup2`'d copies on 0/1/2 and never needs the original.
    set_cloexec(&master)?;
    set_cloexec(&slave)?;
    Ok((master, slave))
}

/// Mark `fd` close-on-exec, preserving any other descriptor flags.
///
/// Read-modify-write rather than a bare `F_SETFD`: `FD_CLOEXEC` is the only
/// descriptor flag POSIX defines today, but clobbering the word would be a
/// silent trap for anything a future platform adds there.
#[cfg(unix)]
fn set_cloexec(fd: &OwnedFd) -> std::io::Result<()> {
    // SAFETY: `fd` is a live descriptor this process owns; `F_GETFD`/`F_SETFD`
    // take and return an int, no pointers.
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
    if flags == -1 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: as above.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, flags | libc::FD_CLOEXEC) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Resize an open PTY master, which sends `SIGWINCH` to its foreground process
/// group (the wrapped child).
#[cfg(unix)]
fn set_pty_size(fd: RawFd, rows: u16, cols: u16) {
    let ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: `TIOCSWINSZ` reads exactly one `winsize` through the pointer.
    unsafe {
        libc::ioctl(fd, libc::TIOCSWINSZ, &ws);
    }
}

/// Issue #243: how long the wrapped child's output must stay QUIET, after it has
/// written at least one byte, before [`InterfaceWatch`] calls its interface up.
///
/// The signal is the SETTLING, not the first byte. A child that is still coming
/// up is either silent (a launcher that has not printed yet — nothing fires) or
/// still painting (each chunk pushes the deadline out), so what this detects is
/// the transition from producing output to waiting for input. 750 ms is far
/// longer than the gap between two frames of a TUI painting itself and far
/// shorter than the 30 s fallback it replaces; a settle this long followed by an
/// injected prompt is exactly the sequence a human performs by hand.
const INTERFACE_SETTLE_WINDOW: Duration = Duration::from_millis(750);

/// Issue #243 audit F3: how long the interface-ready send may spend on the daemon
/// before it gives up.
///
/// This send is the wrapper's ONLY daemon I/O that originates on its supervisory
/// loop, so it is the only one whose latency could reach the code that forwards
/// the user's `Ctrl+C` to the child group. It is already moved off that loop onto
/// a detached thread ([`Emitter::emit_interface_ready`]); this bounds the thread
/// so a wedged or SIGSTOPped daemon leaves nothing behind for the life of the
/// session either.
///
/// Five seconds, the same budget `crate::hook`'s request/response paths give a
/// daemon that is merely busy, and deliberately generous rather than tight:
/// losing the event is not free. The card and the doorbell then wait for the
/// agent's own hooks, and for Codex those are first-turn-driven (its native
/// `SessionStart` arrives with the first turn), so an inbox task delivered to a
/// fresh Codex whose announcement was lost stays pending until a native event
/// or someone typing into the pane starts a turn. Nothing bounds that wait: no
/// readiness fallback stands behind this event (PRD #1666).
const INTERFACE_READY_SEND_TIMEOUT: Duration = Duration::from_secs(5);

/// Issue #243 (review finding 1): WHICH of [`InterfaceWatch`]'s two facts fired.
///
/// Reported rather than collapsed to a bool because the two are not equally
/// strong — see [`InterfaceWatch`] for what each one is worth and why.
///
/// Both exist on every platform, so the event and its origin values are
/// shared; only a Unix pty has the termios [`Self::RawInputMode`] is read
/// from, so off Unix only [`Self::OutputSettled`] is ever observed.
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InterfaceFact {
    /// The child cleared `ICANON`/`ECHO` on the inner PTY — fact 1, an
    /// observation that the child reads raw keystrokes. Unix only.
    RawInputMode,
    /// The child wrote at least one byte and then stayed quiet for
    /// [`INTERFACE_SETTLE_WINDOW`] — fact 2, a guess.
    OutputSettled,
}

impl InterfaceFact {
    /// The `session_start_origin` value this fact rides to the daemon. Distinct
    /// per fact so the event records which one fired; see [`InterfaceWatch`].
    fn origin(self) -> &'static str {
        match self {
            Self::RawInputMode => WRAPPER_INTERFACE_READY_SESSION_START_ORIGIN,
            Self::OutputSettled => WRAPPER_INTERFACE_SETTLED_SESSION_START_ORIGIN,
        }
    }

    /// A short, stable label for the log line — the answer to "why did the
    /// interface event fire on this pane?", which used to be computed and then
    /// discarded.
    fn reason(self) -> &'static str {
        match self {
            Self::RawInputMode => "raw-input-mode",
            Self::OutputSettled => "output-settled",
        }
    }
}

/// Issue #243: the wrapper's answer to "does the child's interface exist yet?".
///
/// The wrapper is the only party that can answer this. The daemon sees events;
/// the wrapper OWNS the inner PTY the child is painting on and reads every byte
/// that crosses it, so it can watch the interface come up instead of inferring it
/// from an event that arrives too late (Codex's native `SessionStart`) or never
/// (OpenCode has none at all).
///
/// TWO independent facts are accepted — [`InterfaceFact`] — and they are NOT
/// equally strong, which is why the watch reports WHICH one fired rather than a
/// bare bool. They ride distinct `session_start_origin` values so the event
/// records which one fired (issue #243 review finding 1), and they are latched
/// SEPARATELY so a session that produces the weak one can still produce the
/// strong one afterwards — which, for the production launch shape, is every
/// session (see [`InterfaceWatch::claim`]):
///
/// 1. **The child took the inner PTY out of cooked mode**
///    ([`InterfaceFact::RawInputMode`]) — it cleared `ICANON` and/or `ECHO`. A
///    genuine OBSERVATION, and the strong one: a child reading raw keystrokes is,
///    by construction, a program that consumes input rather than echoing it, so
///    this cannot be satisfied by a launcher. `devbox`, a shell script and `node`
///    starting up never do it; a full-screen TUI does.
///
///    **What it observes is the AGENT taking the terminal, not the agent being
///    ready for a prompt**, and the difference cost this issue two rounds. It was
///    written here as "a genuine observation of INPUT-READINESS, the exact
///    inverse of the defect the readiness gate exists to prevent" — PRD #225's
///    prompt loss being bytes written into a still-canonical line discipline,
///    echoed back and swallowed. The inverse half is true and the readiness half
///    is not, because a TUI does this as it INITIALIZES, *before* it paints:
///    measured on real codex-cli 0.149.0 at 85 ms after a direct exec, and by
///    `orchestration/delegate/009` at fork + 100 ms, where a prompt written on it
///    parked unsubmitted in the composer and no turn ever started. So this fact
///    does not prove the composer is listening, which is why, until Codex's own
///    hooks report, the doorbell's writer also waits for Codex's composer.
/// 2. **Output SETTLED** ([`InterfaceFact::OutputSettled`]) — the child wrote
///    something and then stopped for [`INTERFACE_SETTLE_WINDOW`]. The fallback
///    for an interface that stays in cooked mode (a line-oriented REPL, and the
///    test stand-ins), and for the redirected-descriptor paths where no inner PTY
///    termios exists to read.
///
///    **This one is a GUESS, and the wrapper cannot make it a better one AT THE
///    MOMENT IT FIRES.** Silence says the child stopped producing output; it
///    cannot say whether the thing that stopped is an interface waiting at its
///    prompt or a LAUNCHER stalled part-way through its own boot. The production
///    shape is `devbox run codex-big`, which prints one banner line at ~0.1 s and
///    then evaluates its shellenv in silence for a measured 2750–4132 ms before
///    `codex` is exec'd at all — so it satisfies this fact while the pty is still
///    canonical, which is PRD #225 Defect 1 exactly. Nothing observable at this
///    seam distinguishes the two cases *yet*.
///
///    What the wrapper CAN do is not make the guess final. The watch stays armed
///    after announcing it ([`InterfaceWatch::claim`] latches per fact, not per
///    session), so if the launcher was merely slow the strong fact follows later
///    on the same wrapper session — a few seconds warm, and a measured ~15 s on a
///    cold `devbox` that installs packages first. See
///    `crate::event::WRAPPER_INTERFACE_SETTLED_SESSION_START_ORIGIN`.
///
/// What is deliberately NOT accepted: elapsed time since `exec`, and the child's
/// FIRST byte. A wall-clock timer fires for a child that has not started, and a
/// first-byte rule fires for a launcher's `Starting…` banner — both would put the
/// deck straight back into writing a prompt into something that is not an agent.
/// A child that writes nothing and never leaves cooked mode is never announced
/// ready by this watch at all, which is correct: nothing about it is observable,
/// so the card and the doorbell wait for the agent's own hooks.
///
/// **What this watch observes is the inner PTY, which is not private to the
/// child.** A same-uid process can find it (`/proc/<wrapper-pid>/fd` → the pts
/// node, mode `0620`) and can therefore make either fact fire for a child that is
/// not ready — `tcsetattr` away `ICANON`/`ECHO`, or write one byte and go quiet.
/// The wrapper's report would be honest and the fact would be wrong. That costs
/// nothing beyond what the same process can already do by writing a forged event
/// straight to the daemon's hook socket (issue #243 audit F1/F2), but it does
/// mean "observation, not announcement" is a statement about the HONEST case and
/// not a security property. Do not build a new privilege on it.
///
/// Off Unix there is no termios to read, so the watch reports only fact 2
/// ([`Self::claim_settled`]); [`Self::claim`] and fact 1 are Unix-only.
struct InterfaceWatch {
    /// [`InterfaceFact::RawInputMode`] has been announced. Latching this ends
    /// the watch outright: nothing the child does afterwards can produce a
    /// STRONGER fact, and re-announcing the weaker one would be a downgrade.
    announced_ready: AtomicBool,
    /// [`InterfaceFact::OutputSettled`] has been announced. Latched SEPARATELY
    /// from `announced_ready`, which is the whole of issue #243's regression
    /// fix: a launcher settles, the daemon holds a bounded upgrade window, and
    /// the real agent then clears `ICANON`/`ECHO` behind it. A single shared
    /// latch made the weak fact the LAST word for that session, so the strong
    /// one the wrapper went on to observe was computed and thrown away.
    announced_settled: AtomicBool,
    /// [`monotonic_millis`] of the last byte the child wrote, or `0` while it has
    /// written nothing at all.
    last_output_ms: AtomicI64,
    /// The inner PTY's `c_lflag` as `openpty` handed it over, sampled BEFORE the
    /// child ran, so fact 1 above compares against what this pty actually started
    /// as rather than against an assumed default. `None` when it could not be
    /// read, which simply disables fact 1.
    #[cfg(unix)]
    cooked_lflag: Option<libc::tcflag_t>,
}

impl InterfaceWatch {
    #[cfg(unix)]
    fn new(cooked_lflag: Option<libc::tcflag_t>) -> Self {
        Self {
            cooked_lflag,
            ..Self::output_only()
        }
    }

    /// A watch that can report only fact 2, [`InterfaceFact::OutputSettled`]:
    /// for a child with no Unix pty to read termios from.
    fn output_only() -> Self {
        Self {
            announced_ready: AtomicBool::new(false),
            announced_settled: AtomicBool::new(false),
            last_output_ms: AtomicI64::new(0),
            #[cfg(unix)]
            cooked_lflag: None,
        }
    }

    /// Record that the child produced output. Called from every tee, on the raw
    /// byte chunk rather than on a classified line: a TUI can paint a whole frame
    /// of escape sequences without a single `\n` or `\r`, and this must see that.
    fn note_output(&self) {
        // A monotonic clock never yields 0 in practice, but clamp anyway so the
        // "nothing written yet" sentinel cannot be produced by a real write.
        self.last_output_ms
            .store(monotonic_millis().max(1), Ordering::SeqCst);
    }

    /// Has the child cleared `ICANON`/`ECHO` on the inner PTY since it started?
    ///
    /// Read from the MASTER descriptor: a pty's termios is one shared structure,
    /// so the master's `tcgetattr` reports the line discipline the slave-side
    /// child installed.
    #[cfg(unix)]
    fn child_took_raw_input(&self, master_fd: RawFd) -> bool {
        let Some(cooked) = self.cooked_lflag else {
            return false;
        };
        let Some(current) = pty_lflag(master_fd) else {
            return false;
        };
        // Only a CLEARED bit counts. A child that sets additional lflags has not
        // said anything about whether it consumes keystrokes.
        (cooked & !current & (libc::ICANON | libc::ECHO)) != 0
    }

    /// Claim the next unannounced interface fact, returning WHICH one fired.
    /// `None` while nothing new is observable, and `None` forever once
    /// [`InterfaceFact::RawInputMode`] has been claimed.
    ///
    /// The identity of the fact is part of the answer, not a diagnostic
    /// afterthought: the two are not equally strong (see [`InterfaceWatch`]),
    /// so a caller that collapses them back to a bool loses the difference
    /// anything granting more to the strong fact would need.
    ///
    /// **Per fact, not per session** (issue #243 regression fix). This used to
    /// latch once for the whole wrapper, which made whichever fact happened to
    /// fire FIRST the only one the daemon would ever hear — and for the
    /// production launch shape that is always the weak one: `devbox run
    /// codex-big` prints a banner at ~0.1 s and then computes its shellenv in
    /// silence for 2750–4132 ms, so the settle guess fires 2005–3370 ms before
    /// the real `codex` has even been exec'd, let alone taken the terminal out
    /// of cooked mode. Measured over 13 launcher probes and 8 wrapper spawns:
    /// output-settled fired 21/21 and raw-input-mode NEVER fired first, not
    /// once. With one latch the strong fact was computed on the very next tick
    /// after `codex` came up and silently dropped, and the daemon was left
    /// pricing a launcher as an interface.
    ///
    /// So the ORDER a caller can observe is: nothing, or fact 2, or fact 1, or
    /// fact 2 then fact 1 — never fact 1 then fact 2. A child that goes raw
    /// without ever settling still announces only fact 1, exactly as before.
    ///
    /// The cost of staying armed is one `tcgetattr` per supervisory tick for a
    /// child that settles and never goes raw — i.e. forever, for a cooked-mode
    /// REPL. That is the same order as the up-to-three `terminal_size` ioctls
    /// the same 50 ms tick already performs unconditionally, and it buys the
    /// only signal that can tell the two cases apart at all.
    #[cfg(unix)]
    fn claim(&self, master_fd: RawFd) -> Option<InterfaceFact> {
        if self.announced_ready.load(Ordering::SeqCst) {
            return None;
        }
        if self.child_took_raw_input(master_fd) {
            return (!self.announced_ready.swap(true, Ordering::SeqCst))
                .then_some(InterfaceFact::RawInputMode);
        }
        self.claim_settled()
    }

    /// Fact 2 alone: [`InterfaceFact::OutputSettled`] once the child has
    /// written and then stayed quiet for [`INTERFACE_SETTLE_WINDOW`], at most
    /// once per watch. [`Self::claim`]'s second half, and the whole claim
    /// where no termios can be read.
    fn claim_settled(&self) -> Option<InterfaceFact> {
        if self.announced_settled.load(Ordering::SeqCst) {
            return None;
        }
        let last = self.last_output_ms.load(Ordering::SeqCst);
        if last == 0 {
            return None;
        }
        if monotonic_millis().saturating_sub(last) < millis_saturating(INTERFACE_SETTLE_WINDOW) {
            return None;
        }
        (!self.announced_settled.swap(true, Ordering::SeqCst))
            .then_some(InterfaceFact::OutputSettled)
    }
}

/// PRD #1666 part 3, round 5-wake (plan §1.3): one supervisory tick of the
/// input-mode producer on the inner master, posting a report to `sender`;
/// a failed read is logged once per streak.
#[cfg(unix)]
fn input_mode_tick(
    watch: &mut crate::input_mode::InputModeWatch,
    master_fd: RawFd,
    sender: &crate::input_mode::ModeSender,
    failures: &mut u64,
) {
    use crate::input_mode::Tick;
    let mut clock = crate::input_mode::monotonic_ns;
    let tick = watch.tick(&mut clock, || {
        pty_lflag(master_fd).map(|lflag| (lflag & libc::ICANON != 0, lflag & libc::ECHO != 0))
    });
    let why = match tick {
        Tick::Report(sample) => {
            sender.post(sample);
            None
        }
        Tick::Unchanged => None,
        Tick::WideSample(sample) => {
            tracing::info!(
                seq = sample.seq,
                gap_ns = sample
                    .sample_done_mono_ns
                    .wrapping_sub(sample.sampled_mono_ns),
                "wrap input mode: sample discarded (wide_sample)"
            );
            None
        }
        Tick::ClockFailed => Some("clock"),
        Tick::TermiosFailed => Some("tcgetattr"),
    };
    match why {
        Some(why) => {
            if *failures == 0 {
                tracing::info!(why, "wrap input mode: no sample this tick");
            }
            *failures += 1;
        }
        None if *failures > 0 => {
            tracing::info!(streak = *failures, "wrap input mode: sampling again");
            *failures = 0;
        }
        None => {}
    }
}

/// Read a pty's local-mode flags through `fd`, or `None` when it is not a
/// terminal / the call fails.
#[cfg(unix)]
fn pty_lflag(fd: RawFd) -> Option<libc::tcflag_t> {
    // SAFETY: `tcgetattr` fills the `termios` it is handed and touches nothing
    // else; a bad descriptor is reported by the return code, not by a write.
    let mut termios: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut termios) } != 0 {
        return None;
    }
    Some(termios.c_lflag)
}

/// Issue #243: a passthrough writer that tells an [`InterfaceWatch`] the child
/// produced output.
///
/// Wraps the tee's downstream writer rather than changing [`tee`] itself, so the
/// observation sits on the same bytes the user sees and costs one atomic store
/// per chunk. The store happens whether or not the downstream write succeeds —
/// the child wrote those bytes either way, and whether the wrapper could forward
/// them is a different question.
struct ActivityWriter<W: Write> {
    inner: W,
    watch: Arc<InterfaceWatch>,
}

impl<W: Write> Write for ActivityWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if !buf.is_empty() {
            self.watch.note_output();
        }
        self.inner.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Classify one tee'd output `line` through the shared `detector` and emit the
/// resulting card event, if the state changed. Shared by every wrap tee (the PTY
/// master pump and the redirected-descriptor pipe pumps) so one coherent session
/// state drives the card.
fn classify_and_emit(line: &str, detector: &Arc<Mutex<Detector>>, emitter: &Emitter) {
    let mut det = detector.lock().unwrap_or_else(|p| p.into_inner());
    let Some(ev) = det.observe(line) else {
        return;
    };
    // Issue #1493: stamped while the detector is held, so the producer
    // timestamps of the tee's frames and `QuietOutputIdle`'s follow the order
    // the two decided in — which is what the deck orders them by.
    let event = emitter.build_event(ev.event_type(), output_classified_metadata());
    emitter.send_classified(&event, det);
}

/// Issue #1493: how long [`LatestSend`] waits on one send — the bound
/// `INTERFACE_READY_SEND_TIMEOUT` uses, for the same reason; not shared with
/// it because that one exists only where the interface watch does (Unix).
const CLASSIFIED_SEND_TIMEOUT: Duration = Duration::from_secs(5);

/// Issue #1493: a sender that keeps only the NEWEST frame waiting, on one
/// thread of its own. Used for a wrapped Codex's output-derived status frames
/// while its prompt hook is not running: they come from the tee and from the
/// supervisory loop, which must not wait on the daemon (see
/// [`Emitter::emit_interface_ready`]), so they are handed here instead. One
/// thread keeps them in order; keeping only the newest means a daemon that is
/// not reading cannot make the wrapper hold a growing backlog of statuses
/// nobody wants any more — the card only ever needs the latest.
struct LatestSend {
    slot: Mutex<Option<String>>,
    ready: std::sync::Condvar,
    closed: AtomicBool,
}

impl LatestSend {
    fn spawn() -> Arc<Self> {
        let sender = Arc::new(Self {
            slot: Mutex::new(None),
            ready: std::sync::Condvar::new(),
            closed: AtomicBool::new(false),
        });
        let worker = Arc::clone(&sender);
        std::thread::spawn(move || {
            loop {
                let json = {
                    let mut slot = worker.slot.lock().unwrap_or_else(|p| p.into_inner());
                    loop {
                        if let Some(json) = slot.take() {
                            break json;
                        }
                        slot = worker.ready.wait(slot).unwrap_or_else(|p| p.into_inner());
                    }
                };
                crate::hook::send_to_socket_bounded(&json, CLASSIFIED_SEND_TIMEOUT);
            }
        });
        sender
    }

    /// A sender with no worker thread, so a test can read what is waiting.
    #[cfg(test)]
    fn unspawned() -> Arc<Self> {
        Arc::new(Self {
            slot: Mutex::new(None),
            ready: std::sync::Condvar::new(),
            closed: AtomicBool::new(false),
        })
    }

    /// Replace whatever is waiting with `json` — unless [`Self::close`] ran.
    fn post(&self, json: String) {
        let mut slot = self.slot.lock().unwrap_or_else(|p| p.into_inner());
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        *slot = Some(json);
        drop(slot);
        self.ready.notify_one();
    }

    /// Drop whatever is waiting, and every later [`Self::post`].
    fn close(&self) {
        let mut slot = self.slot.lock().unwrap_or_else(|p| p.into_inner());
        self.closed.store(true, Ordering::SeqCst);
        *slot = None;
    }
}

/// Issue #714: the mark on every event this wrapper derives from the child's
/// output, because those events prove output, not work, and must not clear a
/// Blocked card. See `WRAPPER_OUTPUT_CLASSIFIED_METADATA_KEY`.
fn output_classified_metadata() -> HashMap<String, String> {
    HashMap::from([(
        crate::event::WRAPPER_OUTPUT_CLASSIFIED_METADATA_KEY.to_string(),
        crate::event::WRAPPER_OUTPUT_CLASSIFIED_METADATA_VALUE.to_string(),
    )])
}

/// Issue #1493: how long a wrapped Codex whose prompt hook is not running must
/// draw nothing before the wrapper reports it Idle. Measured against Codex
/// 0.160.0 on a pty: the idle TUI is silent once its boot paint ends (~3 s),
/// while a running turn redraws its elapsed-time header at least once a second.
const CODEX_QUIET_OUTPUT_IDLE: Duration = Duration::from_secs(3);

/// Issue #1493: the classification output going quiet (or resuming) calls
/// for, given the detector's last state, the monotonic time of the child's last
/// byte (`0` = none yet), the time of the last byte before the wrapper last
/// reported quiet, and now. Pure, so the rule is testable without a pty.
fn quiet_output_transition(
    last: Option<DetectedEvent>,
    last_output_ms: i64,
    quiet_reported_at_output_ms: Option<i64>,
    now_ms: i64,
    quiet: Duration,
) -> Option<DetectedEvent> {
    if last_output_ms <= 0 {
        return None;
    }
    match last {
        Some(DetectedEvent::Working)
            if now_ms.saturating_sub(last_output_ms) >= quiet.as_millis() as i64 =>
        {
            Some(DetectedEvent::Idle)
        }
        // Bytes since the quiet report: drawing again. A TUI redraw seldom
        // ends a line, so the line classifier cannot be relied on to notice.
        Some(DetectedEvent::Idle)
            if quiet_reported_at_output_ms.is_some_and(|at| last_output_ms > at) =>
        {
            Some(DetectedEvent::Working)
        }
        None => Some(DetectedEvent::Working),
        _ => None,
    }
}

/// Issue #1493: the degraded status a wrapped Codex gets when the deck could not
/// get its prompt hook trusted — the case where nothing will ever announce a
/// turn. Without it the card stayed busy from the first painted line until
/// Codex exited. With it, the card reads Thinking while Codex is drawing and Idle
/// once its output has been quiet for [`CODEX_QUIET_OUTPUT_IDLE`].
///
/// Ticked from the supervisory loop, the only thread awake when the output
/// stops. It shares the tee's [`Detector`], so the two never report the same
/// state twice, and in this mode both send through the emitter's
/// [`LatestSend`], so their frames leave in order and this loop — which
/// forwards the user's signals — never waits on the daemon.
struct QuietOutputIdle {
    quiet_reported_at_output_ms: Option<i64>,
}

impl QuietOutputIdle {
    fn new() -> Self {
        Self {
            quiet_reported_at_output_ms: None,
        }
    }

    /// The wrapper announced its child's output settled, which the card reads as
    /// Idle: record the quiet. When that moves the detector off Working, also
    /// send the Idle as a classified frame (Qodo on PR #1523): the start was
    /// stamped before this lock was taken, so a Thinking the tee classified in
    /// between is newer than it and the deck drops the start as stale. Stamped
    /// here, under the lock, this Idle is newer than that Thinking and leaves
    /// through the same ordered sender after it.
    fn note_settled(
        &mut self,
        detector: &Mutex<Detector>,
        watch: &InterfaceWatch,
        emitter: &Emitter,
    ) {
        let mut det = detector.lock().unwrap_or_else(|p| p.into_inner());
        let changed = det.observe_detected(Some(DetectedEvent::Idle));
        self.quiet_reported_at_output_ms = Some(watch.last_output_ms.load(Ordering::SeqCst));
        match changed {
            Some(idle) => {
                let event = emitter.build_event(idle.event_type(), output_classified_metadata());
                emitter.send_classified(&event, det);
            }
            None => drop(det),
        }
    }

    fn tick(&mut self, detector: &Mutex<Detector>, watch: &InterfaceWatch, emitter: &Emitter) {
        let last_output_ms = watch.last_output_ms.load(Ordering::SeqCst);
        let mut det = detector.lock().unwrap_or_else(|p| p.into_inner());
        let Some(next) = quiet_output_transition(
            det.last,
            last_output_ms,
            self.quiet_reported_at_output_ms,
            monotonic_millis(),
            CODEX_QUIET_OUTPUT_IDLE,
        ) else {
            return;
        };
        det.observe_detected(Some(next));
        // Stamped under the detector, as in `classify_and_emit`.
        let event = emitter.build_event(next.event_type(), output_classified_metadata());
        if next == DetectedEvent::Idle {
            self.quiet_reported_at_output_ms = Some(last_output_ms);
        }
        emitter.send_classified(&event, det);
    }
}

/// Bounded wait for `flag` to become `true`, polling briefly. Returns whether it
/// was observed within `timeout` — used for the post-exit output drain (R20-001)
/// so a wrapper never blocks forever on an unbounded `join`.
fn wait_flag(flag: &AtomicBool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while !flag.load(Ordering::SeqCst) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

/// Entry point for `dot-agent-deck wrap [--agent <name>] -- <command> <args...>`.
///
/// PRD #20 blocker-1: for an INTERACTIVE outer terminal, spawns `command` on a
/// fresh inner pseudo-terminal and proxies all three streams so the child sees
/// `isatty(0/1/2) == true` and an interactive agent (bare `codex`) keeps its
/// full TUI. R20-012: for a NON-INTERACTIVE outer terminal (piped/redirected),
/// uses a pipe-based path with SEPARATE stdout/stderr and byte-exact raw stdin
/// (no PTY line discipline), so `2>file`, stdout-only pipes, and binary/EOF
/// stdin are preserved. Both paths tee the child's output through pattern
/// detection into `AgentEvent`s and return the child's exit code.
///
/// On Windows the runtime is [`windows`]'s (PRD #164 item 6), which exits with
/// the child's exit code rather than returning.
#[cfg(windows)]
pub fn run_wrap(agent_override: Option<&str>, command: &[String]) -> ExitCode {
    windows::run_wrap(agent_override, command)
}

/// A platform that is neither Unix nor Windows has no wrapper runtime.
#[cfg(not(any(unix, windows)))]
pub fn run_wrap(_agent_override: Option<&str>, _command: &[String]) -> ExitCode {
    eprintln!("Error: `dot-agent-deck wrap` is not supported on this platform yet.");
    ExitCode::FAILURE
}

/// What both platforms' wrappers set up before they start the child: the
/// agent's identity, the session the deck files its events under, and, for a
/// Codex, the deck's hooks installed and trusted in the `CODEX_HOME` the child
/// is then pinned to.
fn start_session(
    agent_override: Option<&str>,
    program: &str,
    args: &[String],
) -> (Arc<Emitter>, Option<std::path::PathBuf>) {
    let agent_type = resolve_agent_type(agent_override, program);
    let pane_id = std::env::var(DOT_AGENT_DECK_PANE_ID).ok();
    // Optional — the daemon injects this on spawn (same pattern as the hook /
    // agent-event paths); a standalone wrap has none.
    let agent_id = std::env::var(DOT_AGENT_DECK_AGENT_ID).ok();
    let cwd = std::env::current_dir()
        .ok()
        .and_then(|p| p.to_str().map(String::from));
    // The standalone nonce is the wrapper's own pid: unique across concurrent
    // standalone `wrap` invocations, so two overlapping standalone sessions no
    // longer collide on a fixed `wrap-<program>` id (finding #4/#5). A managed
    // pane ignores the nonce and stays pane-derived.
    let session_id = session_id_for(pane_id.as_deref(), program, &std::process::id().to_string());

    // PRD #20 blocker-2: a wrapper running INSIDE a daemon-managed pane
    // (`DOT_AGENT_DECK_PANE_ID` set) is backed by that live PTY — the daemon's
    // dashboard writes reach the child through the pane PTY → this wrapper's
    // stdin → the inner PTY — so it declares `Pty`/`Live`. A STANDALONE wrap has
    // no deck-controlled target (the child's terminal is the user's own), so it
    // stays history-only.
    let live_target = if pane_id.is_some() {
        LiveTarget {
            kind: TargetKind::Pty,
            writable: Writable::Live,
        }
    } else {
        LiveTarget {
            kind: TargetKind::Process,
            writable: Writable::HistoryOnly,
        }
    };

    // PRD #20 W1: install the deck's native Codex hooks into the active
    // CODEX_HOME (for a `codex` program OR a deck-spawned Codex-identity launcher)
    // and record SCOPED, hash-pinned trust for exactly those hooks so Codex runs
    // them — no invocation-global bypass reaches argv (PRD #20 §4.1). Done once,
    // before either path spawns, and identically for every launch form.
    // PRD #20 Greptile finding #2: the returned `pinned_home` is set explicitly
    // on the spawned child so the home the deck installed into and trusted is
    // exactly the home Codex loads.
    // Issue #559: before the emitter exists, because its outcome decides what
    // every event — the first one included — says about prompt reports.
    let CodexSpawnPrep {
        pinned_home,
        prompt_reports_unavailable,
    } = codex_spawn_prep(program, args, &agent_type, pane_id.as_deref());

    let agent_type_is_codex = agent_type == AgentType::Codex;
    let emitter = Arc::new(Emitter {
        agent_type,
        session_id,
        pane_id,
        agent_id,
        token: crate::hook_provenance::token_from_env(),
        cwd,
        live_target,
        prompt_reports_unavailable,
        // Issue #1493: the quiet-output fallback's frames and the tee's must
        // leave in the order they were decided, from one thread.
        classified_sender: (agent_type_is_codex && prompt_reports_unavailable)
            .then(LatestSend::spawn),
    });
    (emitter, pinned_home)
}

#[cfg(unix)]
pub fn run_wrap(agent_override: Option<&str>, command: &[String]) -> ExitCode {
    let Some((program, args)) = command.split_first() else {
        eprintln!(
            "Error: `wrap` requires a command after `--`, e.g. `dot-agent-deck wrap -- codex`."
        );
        return ExitCode::FAILURE;
    };

    // Armed before either spawn path so a wrapper orphaned during setup is
    // still covered (mirrors `SignalGuard::install`'s spawn-window rationale).
    arm_wrap_self_defense();

    let (emitter, pinned_home) = start_session(agent_override, program, args);

    // R20-012 / finding #11: genuine per-descriptor routing. Detect the
    // tty-or-redirected nature of EACH standard descriptor independently. If any
    // descriptor is a real terminal the child needs an inner PTY (so its
    // terminal descriptors see `isatty == true`); each redirected descriptor is
    // threaded to the wrapper's matching real fd rather than merged into the PTY.
    // When NONE is a terminal the wholly non-interactive pipe path runs
    // (separate stdout/stderr, byte-exact stdin).
    let tty = [
        unsafe { libc::isatty(libc::STDIN_FILENO) == 1 },
        unsafe { libc::isatty(libc::STDOUT_FILENO) == 1 },
        unsafe { libc::isatty(libc::STDERR_FILENO) == 1 },
    ];

    // Issue #2002: decided once, so both paths start the same argv.
    let args = launch_args(program, args);
    if tty.iter().any(|&t| t) {
        run_wrap_pty(program, &args, &emitter, pinned_home.as_deref(), tty)
    } else {
        run_wrap_pipe(program, &args, &emitter, pinned_home.as_deref())
    }
}

/// Interactive path: spawn the child on a fresh inner PTY with GENUINE
/// per-descriptor routing (PRD #20 finding #11). Each of stdin/stdout/stderr is
/// wired to the inner PTY slave when the matching outer descriptor is a terminal
/// (so the child sees `isatty == true` there) or to a pipe teed to the wrapper's
/// matching real fd when it is redirected — so `2>error.log` reaches only the
/// file and `>out.log` leaves stdin/stderr on their terminals, instead of
/// merging everything onto one PTY. Implements the R20-001 / finding #12
/// robustness contract: cancellable output pump, owned child process group,
/// catchable-signal forwarding + escalation, bounded post-exit drain, and an
/// always-run reap so the terminal is restored on every exit path.
#[cfg(unix)]
fn run_wrap_pty(
    program: &str,
    args: &[String],
    emitter: &Arc<Emitter>,
    pinned_codex_home: Option<&std::path::Path>,
    tty: [bool; 3],
) -> ExitCode {
    let [stdin_tty, stdout_tty, stderr_tty] = tty;

    // Size the inner PTY from whichever descriptor is a real terminal so the
    // child's first frame paints at the right geometry (falls back to 24×80).
    let (rows, cols) = terminal_size(libc::STDIN_FILENO)
        .or_else(|| terminal_size(libc::STDOUT_FILENO))
        .or_else(|| terminal_size(libc::STDERR_FILENO))
        .unwrap_or((24, 80));

    let (master, slave) = match open_inner_pty(rows, cols) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("Error: failed to open a pseudo-terminal for `{program}`: {e}");
            return ExitCode::FAILURE;
        }
    };

    // Issue #243: the inner PTY's line discipline as `openpty` handed it over —
    // sampled BEFORE the child exists, so "the child took the terminal out of
    // cooked mode" is measured against this pty's real starting state rather than
    // an assumed default. See `InterfaceWatch::child_took_raw_input`.
    let interface = Arc::new(InterfaceWatch::new(pty_lflag(master.as_raw_fd())));

    // Build the child. `std::process::Command` inherits the wrapper's env (which
    // carries `DOT_AGENT_DECK_PANE_ID` / `_AGENT_ID` injected by the daemon), so
    // the child's own hooks and this wrapper's events attribute to the same pane.
    let mut cmd = StdCommand::new(program);
    cmd.args(args);
    // Finding #2: pin the vetted CODEX_HOME on the child so the home the deck
    // installed into and trusted is exactly the home Codex loads.
    if let Some(home) = pinned_codex_home {
        cmd.env("CODEX_HOME", home);
    }
    if let Ok(dir) = std::env::current_dir() {
        cmd.current_dir(dir);
    }

    // Per-descriptor routing: a terminal descriptor is backed by the inner PTY
    // slave (child sees a tty); a redirected descriptor is a pipe we tee to the
    // wrapper's own matching fd (child sees its real redirection).
    let route = |is_tty: bool, slave: &OwnedFd| -> std::io::Result<Stdio> {
        if is_tty {
            Ok(Stdio::from(File::from(slave.try_clone()?)))
        } else {
            Ok(Stdio::piped())
        }
    };
    let (child_stdin, child_stdout, child_stderr) = match (
        route(stdin_tty, &slave),
        route(stdout_tty, &slave),
        route(stderr_tty, &slave),
    ) {
        (Ok(i), Ok(o), Ok(e)) => (i, o, e),
        _ => {
            eprintln!("Error: failed to set up the wrapped `{program}` terminal descriptors");
            return ExitCode::FAILURE;
        }
    };
    cmd.stdin(child_stdin);
    cmd.stdout(child_stdout);
    cmd.stderr(child_stderr);

    // The first slave-backed std fd becomes the child's controlling terminal.
    let ctty_fd: RawFd = if stdin_tty {
        libc::STDIN_FILENO
    } else if stdout_tty {
        libc::STDOUT_FILENO
    } else {
        libc::STDERR_FILENO
    };
    // SAFETY: `child_pre_exec` performs only async-signal-safe libc calls.
    unsafe {
        cmd.pre_exec(move || child_pre_exec(ctty_fd));
    }

    let lifetime_tag = inject_lifetime_tag(&mut cmd);

    // finding #12: record catchable signals BEFORE the child exists so a signal
    // in the spawn/setup window is forwarded through normal cleanup rather than
    // killing the wrapper and orphaning the child. Restored on drop.
    let _signal_guard = SignalGuard::install();

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Error: failed to spawn `{program}`: {e}");
            return ExitCode::FAILURE;
        }
    };
    // The parent keeps only the master; drop every slave copy so the master
    // reader EOFs once the child (and its descendants) release the slave.
    drop(slave);

    let child_pid = child.id() as libc::pid_t;
    // Issue #657: armed AFTER the slave copies are dropped and before the reap
    // loop can be interrupted, so the child's group has a bound of its own even
    // if this wrapper is SIGKILL'd a moment from now. No-op outside tests.
    arm_child_group_backstop(child_pid, lifetime_tag);

    // Take the pipe ends for any redirected descriptor.
    let pipe_in = if stdin_tty { None } else { child.stdin.take() };
    let pipe_out = if stdout_tty {
        None
    } else {
        child.stdout.take()
    };
    let pipe_err = if stderr_tty {
        None
    } else {
        child.stderr.take()
    };

    // The session has begun — surface the card immediately. PRD #225 M3: this is
    // a CARD-SURFACING signal, not a readiness signal (the child may still be
    // `devbox`/a shell for seconds before the agent TUI exists), so it carries
    // the wrapper-fork origin marker. Keep it AFTER `arm_child_group_backstop`:
    // `tests/wrap_io.rs`'s stranded-child probe reads it as proof the reaper is
    // forked before it SIGKILLs this wrapper (issue #963).
    emitter.emit_fork_session_start();

    // Raw-mode the outer terminal ONLY when stdin is itself a terminal, so
    // keystrokes (incl. Ctrl+C and CR) reach the inner PTY unmodified; restored
    // on drop on every return path.
    let _raw_guard = stdin_tty.then(|| RawModeGuard::enable(libc::STDIN_FILENO));

    // One shared detector across every tee so the card reflects a single
    // coherent session state. PRD #20 M7: the rule set is keyed off the resolved
    // agent type ([`ruleset_for`]). Recover from a poisoned mutex instead of
    // panicking.
    let detector = Arc::new(Mutex::new(Detector::with_rules(ruleset_for(
        &emitter.agent_type,
    ))));

    // Terminal-output pump: the inner master carries whatever the child wrote to
    // the slave. Copy it to the real terminal fd (prefer stdout, else stderr),
    // tee'd through classification. R20-001: `output_done` reports pump
    // termination so a tee that stops on a downstream write failure (the outer
    // terminal closed) makes the main loop terminate the child rather than poll
    // forever while the child blocks on a full inner PTY. Only meaningful when a
    // terminal output descriptor exists; otherwise the master carries nothing.
    let has_tty_output = stdout_tty || stderr_tty;
    let output_done = Arc::new(AtomicBool::new(false));
    let output_thread = if has_tty_output {
        let out_fd = if stdout_tty {
            libc::STDOUT_FILENO
        } else {
            libc::STDERR_FILENO
        };
        let reader = match master.try_clone() {
            Ok(fd) => File::from(fd),
            Err(e) => {
                eprintln!("Error: failed to read the wrapped `{program}` terminal: {e}");
                kill_pid_group(child_pid, libc::SIGKILL);
                let _ = child.wait();
                return ExitCode::FAILURE;
            }
        };
        let emitter = Arc::clone(emitter);
        let detector = Arc::clone(&detector);
        let output_done = Arc::clone(&output_done);
        let watch = Arc::clone(&interface);
        Some(std::thread::spawn(move || {
            tee(
                reader,
                ActivityWriter {
                    inner: FdWriter(out_fd),
                    watch,
                },
                |line| {
                    classify_and_emit(line, &detector, &emitter);
                },
            );
            output_done.store(true, Ordering::SeqCst);
        }))
    } else {
        None
    };

    // Redirected output descriptors: tee each pipe to the matching real fd.
    let out_pipe_thread = pipe_out.map(|r| {
        let out = FdWriter(libc::STDOUT_FILENO);
        spawn_pipe_tee(r, out, emitter, &detector, Some(&interface))
    });
    let err_pipe_thread = pipe_err.map(|r| {
        let out = FdWriter(libc::STDERR_FILENO);
        spawn_pipe_tee(r, out, emitter, &detector, Some(&interface))
    });

    // Input pump (outer stdin → inner master when stdin is a terminal, else →
    // the child's stdin pipe). Detached: on child exit the main loop returns and
    // process exit reaps this possibly-blocked reader. Dropping the writer on EOF
    // closes the child's stdin so an EOF-sensitive child finishes.
    let input_writer: Option<Box<dyn Write + Send>> = if stdin_tty {
        match master.try_clone() {
            Ok(fd) => Some(Box::new(File::from(fd))),
            Err(_) => None,
        }
    } else {
        pipe_in.map(|p| Box::new(p) as Box<dyn Write + Send>)
    };
    if let Some(mut writer) = input_writer {
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                let n = unsafe {
                    libc::read(
                        libc::STDIN_FILENO,
                        buf.as_mut_ptr() as *mut libc::c_void,
                        buf.len(),
                    )
                };
                if n < 0 {
                    // finding #12: a handler-delivered signal interrupts the
                    // read; retry rather than tear down stdin forwarding.
                    if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                        continue;
                    }
                    break;
                }
                if n == 0 {
                    break;
                }
                if writer.write_all(&buf[..n as usize]).is_err() || writer.flush().is_err() {
                    break;
                }
            }
        });
    }

    // Main loop: forward outer resizes to the inner PTY (so the child receives
    // SIGWINCH), forward + escalate catchable signals, notice a dead output pump,
    // and poll for child exit. `try_wait` reaps the child once it returns `Some`.
    let master_fd = master.as_raw_fd();
    let mut last_size = (rows, cols);
    let mut output_gone_at: Option<Instant> = None;
    let mut fwd = SignalForwarder::new(child_pid);
    // Issue #1493: only a Codex whose prompt hook this spawn could not vouch
    // for; with the hooks running, they decide its status and output does not.
    // Not gated on a terminal output: a redirected stdout/stderr is teed with
    // the same `interface`, which records its bytes too (Qodo on PR #1523).
    let mut quiet_output_idle = (emitter.agent_type == AgentType::Codex
        && emitter.prompt_reports_unavailable)
        .then(QuietOutputIdle::new);
    // PRD #1666 part 3, round 5-wake (plan §1.3): only a wrapper inside a
    // deck pane reports its input mode; a standalone wrap has nobody to tell.
    let mode_sender = emitter.pane_id.clone().map(|pane_id| {
        crate::input_mode::ModeSender::spawn(
            crate::input_mode::ReportTarget {
                socket: crate::endpoint_resolve::client_socket_path(),
                pane_id,
                token: emitter.token.clone(),
            },
            crate::input_mode::IdentityLookups::PLATFORM,
        )
    });
    let mut mode_watch = crate::input_mode::InputModeWatch::default();
    let mut mode_failures = 0u64;
    let status = loop {
        if let Some(size) = terminal_size(libc::STDIN_FILENO)
            .or_else(|| terminal_size(libc::STDOUT_FILENO))
            .or_else(|| terminal_size(libc::STDERR_FILENO))
            && size != last_size
        {
            set_pty_size(master_fd, size.0, size.1);
            last_size = size;
        }

        // finding #12: forward a pending signal to the child group and escalate.
        fwd.tick();

        // Issue #243: the interface-ready `SessionStart`. Polled here rather than
        // pushed from the tee threads because one of the two facts it reads —
        // the inner PTY's line discipline — is state, not an event, and because
        // the settle window has to be noticed by SOMEBODY once the output stops
        // (the tee is blocked in `read` at exactly that moment, so it cannot
        // notice its own silence). This loop already ticks every 50 ms for
        // resizes and child reaping, so the watch costs one atomic load plus, at
        // most, one `tcgetattr` per tick and nothing at all once it has fired.
        //
        // Issue #243 review finding 4 / audit closing note: the FACT is logged as
        // well as acted on. It used to be computed and then dropped
        // (`let _ = reason;`), which threw away the single most useful field
        // diagnostic this mechanism produces — "was this a genuine TUI raw-mode
        // release, or the settle guess?" — at the one place that knows.
        //
        // `info!`, not `debug!`, and the level is load-bearing. The default
        // filter is `dot_agent_deck=info` (`crate::logging`), so a `debug!` here
        // would reach a log file only for an operator who already knew to set
        // `RUST_LOG` — and `crate::state::dispatch_one_owned` tells the reader
        // this fact IS in the wrapper's log, as the alternative to a tuning knob.
        // It fires at most twice per wrapped session (see
        // `InterfaceWatch::claim`), so the volume argument for `debug!` does not
        // apply. Nothing is printed to the terminal in any case: `main`'s
        // `init_logging_from_env` installs a FILE subscriber or none at all, so
        // this cannot put a byte into the pane the child is painting.
        //
        // Called on every tick even after the settle guess has fired, because the
        // strong fact usually arrives SECOND — see `InterfaceWatch::claim`.
        if let Some(fact) = interface.claim(master_fd) {
            tracing::info!(
                reason = fact.reason(),
                origin = fact.origin(),
                "wrap: observed the child's interface; announcing pre-prompt readiness"
            );
            emitter.emit_interface_ready(fact);
            // Issue #1493: that start reads Idle on the card, and it says the
            // output went quiet, so the quiet-output detector agrees with it —
            // or the next burst of drawing would find it still "working" and
            // report nothing.
            if fact == InterfaceFact::OutputSettled
                && let Some(quiet) = quiet_output_idle.as_mut()
            {
                quiet.note_settled(&detector, &interface, emitter);
            }
        }
        if let Some(quiet) = quiet_output_idle.as_mut() {
            quiet.tick(&detector, &interface, emitter);
        }

        // PRD #1666 part 3, round 5-wake (plan §1.3): the inner PTY's line
        // discipline, for the daemon's input-mode evidence.
        if let Some(sender) = &mode_sender {
            input_mode_tick(&mut mode_watch, master_fd, sender, &mut mode_failures);
        }

        // R20-001: the terminal output pump ended while the child is still alive
        // → the downstream terminal consumer closed; after a short settle window
        // terminate the group so the child can't block on a full inner PTY.
        if has_tty_output && output_done.load(Ordering::SeqCst) {
            let since = output_gone_at.get_or_insert_with(Instant::now);
            if since.elapsed() >= Duration::from_millis(200) {
                fwd.terminate_with(libc::SIGTERM);
            }
        }

        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(e) => {
                eprintln!("Error: failed to wait on wrapped `{program}`: {e}");
                kill_pid_group(child_pid, libc::SIGKILL);
                break None;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    };

    if let Some(sender) = &mode_sender {
        sender.close();
    }

    // R20-001 cleanup: the direct child exited (or was killed). Drain the
    // terminal-output tee with a BOUNDED wait instead of an unbounded join — a
    // background descendant that retained the slave PTY keeps the reader blocked,
    // so if the drain times out force the whole group down (releasing the slave
    // and EOFing the reader), then reap. Never `join()` that pump: process exit
    // reaps a still-blocked reader thread.
    drop(master);
    if has_tty_output && !wait_flag(&output_done, Duration::from_millis(300)) {
        kill_pid_group(child_pid, libc::SIGTERM);
        if !wait_flag(&output_done, crate::agent_pty::AGENT_TERMINATE_GRACE) {
            kill_pid_group(child_pid, libc::SIGKILL);
            let _ = wait_flag(&output_done, Duration::from_millis(500));
        }
    }
    let _ = child.wait();
    // The redirected-output tees see EOF once the child's pipe ends close (the
    // child is reaped, or the group was killed above); join them so all output
    // reaches the file/pipe before the final event.
    if let Some(t) = out_pipe_thread {
        let _ = t.join();
    }
    if let Some(t) = err_pipe_thread {
        let _ = t.join();
    }
    drop(output_thread);

    // PRD #20 finding #14: emit Idle only after a SUCCESSFUL exit; a nonzero /
    // signalled failure (or a wait error) ends as a visible Error rather than a
    // false idle card. Preserve the child's numeric exit code as the wrapper's
    // own (truncated to a byte, as shells do); a signalled/wait failure maps to 1.
    let (success, code) = match status {
        Some(s) => (s.success(), s.code().unwrap_or(1) as u8),
        None => (false, 1),
    };
    // Issue #1493 (Qodo on PR #1523): nothing derived from the child's output
    // may follow its exit status — a frame still waiting would repaint a
    // finished pane. One already on the wire is stamped before this one and
    // the deck drops it as stale.
    emitter.close_classified();
    emitter.emit_with_metadata(
        if success {
            EventType::Idle
        } else {
            EventType::Error
        },
        child_exit_metadata(status.as_ref()),
    );
    ExitCode::from(code)
}

/// Non-interactive path (R20-012): the outer stream is piped/redirected, so
/// there is no TTY to proxy and no line discipline to honor. Spawn the child
/// with SEPARATE stdout/stderr pipes and a raw stdin pipe, copy each stream
/// verbatim to the matching outer fd (tee'd through classification), and forward
/// the outer stdin byte-for-byte — closing the child's stdin on EOF so an
/// EOF-sensitive child (`cat`) terminates. This preserves `2>file`, stdout-only
/// pipes, and binary/partial stdin that the merged-PTY path would mangle.
#[cfg(unix)]
fn run_wrap_pipe(
    program: &str,
    args: &[String],
    emitter: &Arc<Emitter>,
    pinned_codex_home: Option<&std::path::Path>,
) -> ExitCode {
    let mut cmd = StdCommand::new(program);
    cmd.args(args);
    // Finding #2: pin the vetted CODEX_HOME on the child so the home the deck
    // installed into and trusted is exactly the home Codex loads.
    if let Some(home) = pinned_codex_home {
        cmd.env("CODEX_HOME", home);
    }
    if let Ok(dir) = std::env::current_dir() {
        cmd.current_dir(dir);
    }
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    // finding #12: own the child's process group (no controlling terminal on
    // this non-interactive path) and reset inherited signal dispositions, so a
    // signal delivered to the wrapper is forwarded to and reaps the child.
    // SAFETY: `child_pre_exec` performs only async-signal-safe libc calls.
    unsafe {
        cmd.pre_exec(|| child_pre_exec(-1));
    }

    let lifetime_tag = inject_lifetime_tag(&mut cmd);

    // finding #12: install the restorable signal guard BEFORE spawning so a
    // signal in the spawn window is recorded and forwarded, not fatal.
    let _signal_guard = SignalGuard::install();

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Error: failed to spawn `{program}`: {e}");
            return ExitCode::FAILURE;
        }
    };
    let child_pid = child.id() as libc::pid_t;
    // Issue #657: same independent bound on the child's group as the PTY path.
    arm_child_group_backstop(child_pid, lifetime_tag);

    // PRD #225 M3: same fork-time card-surfacing event as the PTY path, and the
    // same marker — it says "a session exists", not "the agent is ready".
    // After the arm above for the same reason as there (issue #963).
    emitter.emit_fork_session_start();

    let child_stdout = child.stdout.take().expect("piped child stdout");
    let child_stderr = child.stderr.take().expect("piped child stderr");
    let child_stdin = child.stdin.take().expect("piped child stdin");

    // One shared detector across both output streams so the card reflects a
    // single coherent state (mirrors the PTY path).
    let detector = Arc::new(Mutex::new(Detector::with_rules(ruleset_for(
        &emitter.agent_type,
    ))));

    // Issue #1493 (Qodo on PR #1523): a Codex whose prompt hook is not running
    // still needs its output's quiet noticed here, or its card holds the first
    // Thinking until the process exits. The watch is used for its last-output
    // time only — `claim` is never called on this path, so it announces no
    // interface readiness (see `spawn_pipe_tee`).
    let quiet = (emitter.agent_type == AgentType::Codex && emitter.prompt_reports_unavailable)
        .then(|| {
            (
                QuietOutputIdle::new(),
                Arc::new(InterfaceWatch::output_only()),
            )
        });
    let watch = quiet.as_ref().map(|(_, watch)| watch);
    let out_thread = spawn_pipe_tee(
        child_stdout,
        FdWriter(libc::STDOUT_FILENO),
        emitter,
        &detector,
        watch,
    );
    let err_thread = spawn_pipe_tee(
        child_stderr,
        FdWriter(libc::STDERR_FILENO),
        emitter,
        &detector,
        watch,
    );
    let mut quiet = quiet;

    // Input pump (outer stdin → child stdin, verbatim). On EOF/close of our
    // stdin, dropping `child_stdin` closes it so an EOF-sensitive child finishes.
    let in_thread = std::thread::spawn(move || {
        let mut child_stdin = child_stdin;
        let mut buf = [0u8; 8192];
        loop {
            let n = unsafe {
                libc::read(
                    libc::STDIN_FILENO,
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                )
            };
            if n < 0 {
                if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                break;
            }
            if n == 0 {
                break;
            }
            if child_stdin.write_all(&buf[..n as usize]).is_err() || child_stdin.flush().is_err() {
                break;
            }
        }
        drop(child_stdin);
    });

    // finding #12: reap through a NON-blocking loop (never a bare blocking
    // `child.wait`) so a catchable termination signal delivered to the wrapper
    // is forwarded to the child group and escalated, guaranteeing the child is
    // reaped rather than orphaned when the wrapper is signalled.
    let mut fwd = SignalForwarder::new(child_pid);
    let status = loop {
        fwd.tick();
        if let Some((quiet, watch)) = quiet.as_mut() {
            quiet.tick(&detector, watch, emitter);
        }
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) => {}
            Err(e) => break Err(e),
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // The child exited (or was killed) → its stdout/stderr pipe write ends close
    // → the tees see EOF and finish. Join them so all output is flushed before
    // the final event.
    let _ = out_thread.join();
    let _ = err_thread.join();
    // The stdin pump may still block on our stdin; detach it (process exit reaps
    // it). Dropping the handle does not wait.
    drop(in_thread);

    let (success, code) = match status {
        Ok(s) => (s.success(), s.code().unwrap_or(1) as u8),
        Err(_) => (false, 1),
    };
    // Issue #1493 (Qodo on PR #1523): nothing derived from the child's output
    // may follow its exit status — a frame still waiting would repaint a
    // finished pane. One already on the wire is stamped before this one and
    // the deck drops it as stale.
    emitter.close_classified();
    emitter.emit_with_metadata(
        if success {
            EventType::Idle
        } else {
            EventType::Error
        },
        child_exit_metadata(status.as_ref().ok()),
    );
    ExitCode::from(code)
}

/// PRD #1666 part 3, round 5-wake (plan rev 2 §6): the final event's
/// [`crate::event::WRAPPER_CHILD_EXIT_METADATA_KEY`], from the wrapped
/// command's exit status (`None`: the wait failed).
#[cfg(unix)]
fn child_exit_metadata(status: Option<&std::process::ExitStatus>) -> HashMap<String, String> {
    use std::os::unix::process::ExitStatusExt;
    let ended = match status {
        Some(status) => match (status.code(), status.signal()) {
            (Some(code), _) => code.to_string(),
            (None, Some(signal)) => format!("signal:{signal}"),
            (None, None) => "unknown".to_string(),
        },
        None => "unknown".to_string(),
    };
    HashMap::from([(
        crate::event::WRAPPER_CHILD_EXIT_METADATA_KEY.to_string(),
        ended,
    )])
}

/// Spawn a tee thread copying `reader` verbatim to `out` while feeding
/// completed lines through the shared classification `detector`. Used for
/// every REDIRECTED descriptor on both wrap paths (the non-interactive pipe
/// path's stdout/stderr, and a PTY-path descriptor that was redirected) so each
/// stays separate on its own outer stream. On Unix `out` is an unbuffered
/// [`FdWriter`] on the outer descriptor; on Windows it is the wrapper's own
/// stdout or stderr.
fn spawn_pipe_tee<R: Read + Send + 'static, W: Write + Send + 'static>(
    reader: R,
    out: W,
    emitter: &Arc<Emitter>,
    detector: &Arc<Mutex<Detector>>,
    interface: Option<&Arc<InterfaceWatch>>,
) -> std::thread::JoinHandle<()> {
    let emitter = Arc::clone(emitter);
    let detector = Arc::clone(detector);
    // Issue #243: `Some` on the interactive path, where a redirected descriptor
    // is still one of the ways a wrapped child's interface can reach the user, so
    // its bytes count as the child painting. On the wholly non-interactive pipe
    // path it is `None`, except for a Codex whose prompt hook is not running,
    // where the watch only records when output last arrived for its quiet-output
    // Idle (issue #1493): nothing there ever asks it about readiness, since
    // there is no terminal for an interface to exist on.
    let interface = interface.map(Arc::clone);
    std::thread::spawn(move || match interface {
        Some(watch) => tee(reader, ActivityWriter { inner: out, watch }, |line| {
            classify_and_emit(line, &detector, &emitter);
        }),
        None => tee(reader, out, |line| {
            classify_and_emit(line, &detector, &emitter);
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    /// Audit N1 (PRD #2828): the batch file the wrapper starts on Windows is not
    /// given an argument it could hand on split after a quote, nor one with a
    /// line break; the refusal says so in words. Other text, quotes and
    /// `cmd.exe`'s operators included, is written for it.
    #[test]
    fn a_batch_file_the_wrapper_starts_is_not_given_what_it_would_split() {
        let batch = r"C:\Users\me\AppData\Roaming\npm\codex.cmd";
        let own = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let split = cmd_exe_batch_file_line(batch, &own(&["exec", r#"x" --flag "y"#])).unwrap_err();
        assert!(split.contains("a quote with a blank after it"), "{split}");
        assert!(split.contains(batch), "{split}");
        let broken = cmd_exe_batch_file_line(batch, &own(&["one\ntwo"])).unwrap_err();
        assert!(broken.contains("a line break"), "{broken}");
        assert!(cmd_exe_batch_file_line(batch, &own(&["a\0b"])).is_err());
        let line = cmd_exe_batch_file_line(batch, &own(&["--model", "m", r#"say "hi"&calc"#]))
            .expect("nothing in these is split");
        assert!(!line.args.is_empty());
    }

    /// `cmd.exe` takes no longer line, and it is given a quote and a `%` as the
    /// name of a variable, so fewer of those fit (PRD #2828).
    #[test]
    fn a_batch_file_the_wrapper_starts_is_not_given_more_than_cmd_exe_takes() {
        let batch = r"C:\Users\me\AppData\Roaming\npm\codex.cmd";
        for (text, fit, too_many) in [("a", 7_000, 8_000), ("\"", 500, 600), ("%", 780, 900)] {
            assert!(
                cmd_exe_batch_file_line(batch, &[text.repeat(fit)]).is_ok(),
                "{fit} times {text}"
            );
            let long = cmd_exe_batch_file_line(batch, &[text.repeat(too_many)])
                .expect_err(&format!("{too_many} times {text}"));
            assert!(long.contains("longer than the batch file"), "{long}");
            assert!(long.contains(batch), "{long}");
        }
        let many = vec!["a".repeat(100); 80];
        assert!(cmd_exe_batch_file_line(batch, &many).is_err(), "together");
    }

    /// Issue #2002: only a direct Codex gets the embedded pair, once, in front.
    #[test]
    fn only_a_direct_codex_gets_the_embedded_pair_once() {
        let own = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let user = own(&["--model", "m", "a b"]);
        let embedded = own(&[
            CODEX_EMBEDDED_ARGS[0],
            CODEX_EMBEDDED_ARGS[1],
            "--model",
            "m",
            "a b",
        ]);
        for program in ["codex", "/opt/bin/codex"] {
            assert_eq!(*launch_args(program, &user), embedded[..], "{program}");
            assert_eq!(*launch_args(program, &embedded), embedded[..], "{program}");
        }
        for program in ["devbox", "/bin/sh", "codex-big", "opencode"] {
            assert_eq!(*launch_args(program, &user), user[..], "{program}");
        }
    }

    // Pure-data pattern-detection tests — plain `#[test]` unit tests (no
    // `#[spec]` / CATALOG reproducer needed: these assert a pure function, not
    // runtime TUI behaviour).

    /// The forked reaper's fallback close loop counts to a real limit, but a
    /// bounded one: never below the old fixed 1024 (so it can only improve on
    /// it), never above 65 536 (so a container's `RLIMIT_NOFILE` of ~1e9 cannot
    /// turn a 250 ms-poll process into 416 ms of `close(2)` calls at startup).
    ///
    /// Issue #668, audit Low 4. Asserts the bracket rather than the value,
    /// because the value is whatever this host's soft limit happens to be — on
    /// the box this was found on, 524 288, which clamps down to the ceiling.
    #[cfg(unix)]
    #[test]
    fn child_group_backstop_close_ceiling_is_clamped_both_ways() {
        let ceiling = child_group_backstop_close_ceiling();

        assert!(
            ceiling >= CHILD_GROUP_BACKSTOP_MIN_FD,
            "the reaper must still close at least the {CHILD_GROUP_BACKSTOP_MIN_FD} \
             descriptors the old fixed bound covered, got {ceiling}"
        );
        assert!(
            ceiling <= CHILD_GROUP_BACKSTOP_MAX_FD,
            "an unbounded ceiling makes the fallback loop a startup stall, got \
             {ceiling}"
        );
    }

    /// Milliseconds out of a `Duration` saturate instead of truncating.
    ///
    /// Issue #668, audit Medium 2: `d.as_millis()` is a `u128` and a bare
    /// `as i64` keeps the low 64 bits, so a cap large enough to set bit 63
    /// lands NEGATIVE — a deadline already in the past, which makes the reaper
    /// signal the child on its first tick instead of bounding it generously.
    /// That is the opposite of what an enormous cap asked for, and silent.
    #[cfg(unix)]
    #[test]
    fn millis_saturating_never_wraps_a_huge_duration() {
        assert_eq!(millis_saturating(Duration::from_millis(0)), 0);
        assert_eq!(millis_saturating(Duration::from_secs(300)), 300_000);
        assert_eq!(millis_saturating(Duration::from_secs(u64::MAX)), i64::MAX);
        // The specific shape that used to invert: `as i64` on this value is
        // negative, so the old code produced an already-expired deadline.
        let inverting = Duration::from_millis(1 << 63);
        assert!((inverting.as_millis() as i64) < 0, "precondition");
        assert_eq!(millis_saturating(inverting), i64::MAX);
    }

    /// A normal, substantive output line classifies as `Working`.
    #[test]
    fn normal_line_is_working() {
        assert_eq!(
            classify_line("Reading src/main.rs"),
            Some(DetectedEvent::Working)
        );
        assert_eq!(
            classify_line("  running `cargo build`"),
            Some(DetectedEvent::Working)
        );
    }

    /// Lines carrying a common failure marker classify as `Error`, regardless
    /// of case, and even when other text surrounds the marker.
    #[test]
    fn error_looking_lines_are_error() {
        assert_eq!(
            classify_line("error: cannot find value `x`"),
            Some(DetectedEvent::Error)
        );
        assert_eq!(
            classify_line("ERROR something broke"),
            Some(DetectedEvent::Error)
        );
        assert_eq!(
            classify_line("thread 'main' panicked at 'boom'"),
            Some(DetectedEvent::Error)
        );
        assert_eq!(
            classify_line("Traceback (most recent call last):"),
            Some(DetectedEvent::Error)
        );
        assert_eq!(
            classify_line("fatal: not a git repository"),
            Some(DetectedEvent::Error)
        );
    }

    /// Blank / whitespace-only lines signal no state change (`None`) — the
    /// wrapper still passes them through, it just emits no event.
    #[test]
    fn blank_lines_are_no_event() {
        assert_eq!(classify_line(""), None);
        assert_eq!(classify_line("   "), None);
        assert_eq!(classify_line("\t  \t"), None);
    }

    /// The error check wins over the generic activity fallback: a line that is
    /// non-blank AND contains an error marker is `Error`, not `Working`.
    #[test]
    fn error_marker_beats_generic_activity() {
        assert_eq!(
            classify_line("compiling: encountered an exception in module"),
            Some(DetectedEvent::Error)
        );
    }

    /// An explicit rule set drives classification: an idle marker maps to
    /// `Idle`, proving the M7 seam works without touching the generic path.
    #[test]
    fn explicit_ruleset_detects_idle_marker() {
        static CUSTOM: RuleSet = RuleSet {
            error_markers: &["boom"],
            idle_markers: &["done", "waiting for input"],
        };
        assert_eq!(
            classify_line_with("Task done", &CUSTOM),
            Some(DetectedEvent::Idle)
        );
        assert_eq!(
            classify_line_with("waiting for input", &CUSTOM),
            Some(DetectedEvent::Idle)
        );
        assert_eq!(
            classify_line_with("boom happened", &CUSTOM),
            Some(DetectedEvent::Error)
        );
        assert_eq!(
            classify_line_with("just chugging along", &CUSTOM),
            Some(DetectedEvent::Working)
        );
    }

    /// Each detected state maps to the wire `EventType` that drives the card.
    #[test]
    fn detected_event_maps_to_event_type() {
        assert_eq!(DetectedEvent::Working.event_type(), EventType::Thinking);
        assert_eq!(DetectedEvent::Error.event_type(), EventType::Error);
        assert_eq!(DetectedEvent::Idle.event_type(), EventType::Idle);
    }

    /// Issue #1493 (Qodo on PR #1523): the latest-wins sender ends up holding
    /// the LAST decision, whichever path made it — the tee classifying a line
    /// or the settled-output Idle — because both post while still holding the
    /// detector. Posting after the release let an older Idle replace a newer
    /// Thinking that slipped in between, leaving a drawing pane Idle.
    #[cfg(unix)]
    #[test]
    fn the_classified_sender_holds_the_last_decision() {
        let waiting = |sender: &LatestSend| -> EventType {
            let json = sender
                .slot
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
                .expect("a frame is waiting");
            serde_json::from_str::<AgentEvent>(&json)
                .expect("a frame")
                .event_type
        };
        for settled_last in [true, false] {
            let sender = LatestSend::unspawned();
            let emitter = Emitter {
                agent_type: AgentType::Codex,
                session_id: "wrap-test".to_string(),
                pane_id: None,
                agent_id: None,
                token: None,
                cwd: None,
                live_target: LiveTarget {
                    kind: TargetKind::Process,
                    writable: Writable::HistoryOnly,
                },
                prompt_reports_unavailable: true,
                classified_sender: Some(Arc::clone(&sender)),
            };
            let detector = Arc::new(Mutex::new(Detector::with_rules(&CODEX)));
            let watch = InterfaceWatch::new(None);
            watch.note_output();
            let mut quiet = QuietOutputIdle::new();
            classify_and_emit("> Ask Codex to do anything", &detector, &emitter);
            assert_eq!(waiting(&sender), EventType::Thinking);
            if settled_last {
                quiet.note_settled(&detector, &watch, &emitter);
                assert_eq!(waiting(&sender), EventType::Idle);
            } else {
                quiet.note_settled(&detector, &watch, &emitter);
                classify_and_emit("  gpt-test low  ~/work", &detector, &emitter);
                assert_eq!(waiting(&sender), EventType::Thinking);
            }
        }
    }

    /// Issue #1493 (Qodo on PR #1523): once closed for the child's exit, the
    /// output-derived sender holds nothing and takes nothing more, so no stale
    /// Thinking can follow the exit status.
    #[test]
    fn a_closed_classified_sender_keeps_nothing() {
        let sender = LatestSend::spawn();
        sender.close();
        sender.post("{}".to_string());
        assert!(
            sender
                .slot
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_none()
        );
    }

    /// Issue #1493: for a wrapped Codex with no prompt hook, output going quiet
    /// for the window reports Idle exactly once, and only bytes drawn AFTER that
    /// report bring Working back — so a quiet TUI cannot flap, and one that
    /// starts drawing again is noticed even if it never ends a line.
    #[test]
    fn quiet_output_reports_idle_once_and_new_output_reports_working() {
        let quiet = Duration::from_secs(3);
        let w = Some(DetectedEvent::Working);
        let i = Some(DetectedEvent::Idle);
        // Nothing drawn yet: nothing to say.
        assert_eq!(quiet_output_transition(None, 0, None, 10_000, quiet), None);
        // Drawn, but no line classified yet: drawing is activity.
        assert_eq!(quiet_output_transition(None, 500, None, 600, quiet), w);
        // Drawing within the window: still working.
        assert_eq!(quiet_output_transition(w, 1_000, None, 3_999, quiet), None);
        // Quiet for the whole window: Idle.
        assert_eq!(quiet_output_transition(w, 1_000, None, 4_000, quiet), i);
        // Idle and still quiet: no repeat, however long it stays quiet.
        assert_eq!(
            quiet_output_transition(i, 1_000, Some(1_000), 60_000, quiet),
            None
        );
        // A byte after the quiet report: drawing again.
        assert_eq!(
            quiet_output_transition(i, 1_001, Some(1_000), 1_002, quiet),
            w
        );
        // An Error the wrapper did not derive from silence is never touched.
        assert_eq!(
            quiet_output_transition(Some(DetectedEvent::Error), 1_000, None, 60_000, quiet),
            None
        );
    }

    /// The detector debounces: a burst of activity lines yields exactly one
    /// `Working` transition, an error line flips to `Error`, and a return to
    /// activity flips back — blank lines never change state.
    #[test]
    fn detector_emits_only_on_state_change() {
        let mut d = Detector::new();
        assert_eq!(d.observe("doing work"), Some(DetectedEvent::Working));
        // Repeated activity: no new event.
        assert_eq!(d.observe("more work"), None);
        assert_eq!(d.observe(""), None); // blank: no classification
        // Transition to error.
        assert_eq!(d.observe("error: nope"), Some(DetectedEvent::Error));
        assert_eq!(d.observe("error again"), None);
        // Back to activity.
        assert_eq!(
            d.observe("recovered, continuing"),
            Some(DetectedEvent::Working)
        );
    }

    /// `tee` passes bytes through verbatim (including a trailing newline-less
    /// prompt) and classifies each completed line plus a trailing partial line.
    #[test]
    fn tee_passes_through_and_classifies_lines() {
        let input = b"line one\nerror: boom\nEnter name: ";
        let mut out: Vec<u8> = Vec::new();
        let mut lines: Vec<String> = Vec::new();
        tee(&input[..], &mut out, |l| lines.push(l.to_string()));
        // Everything the child wrote reached the writer unchanged.
        assert_eq!(out, input);
        // Two full lines plus the trailing partial prompt were classified.
        assert_eq!(lines, vec!["line one", "error: boom", "Enter name: "]);
    }

    /// Agent identity resolution: an explicit override resolves through the
    /// registry; otherwise it is inferred from the wrapped binary. An
    /// unrecognized command (the generic fallback) yields the neutral `None`.
    #[test]
    fn resolve_agent_type_override_and_inference() {
        // Override wins, resolved via the registry.
        assert_eq!(
            resolve_agent_type(Some("claude"), "somethingelse"),
            AgentType::ClaudeCode
        );
        // No override: inferred from the wrapped binary (path-tolerant).
        assert_eq!(
            resolve_agent_type(None, "/usr/local/bin/opencode"),
            AgentType::OpenCode
        );
        // Unknown command → neutral None (generic fallback, still passes through).
        assert_eq!(resolve_agent_type(None, "cat"), AgentType::None);
        // Unknown override name → neutral None rather than a guess.
        assert_eq!(resolve_agent_type(Some("nope"), "cat"), AgentType::None);
    }

    /// Session id mirrors the `agent-event` `{pane_id}-session` convention in a
    /// managed pane (nonce ignored, stable for card continuity), and folds the
    /// per-session nonce into the standalone id so concurrent standalone wrappers
    /// stay distinct (PRD #20 Greptile finding #4/#5).
    #[test]
    fn session_id_derivation() {
        // Managed pane: pane-derived, nonce ignored.
        assert_eq!(
            session_id_for(Some("pane-7"), "codex", "4242"),
            "pane-7-session"
        );
        // Standalone: basename plus the per-session nonce.
        assert_eq!(
            session_id_for(None, "/usr/bin/codex", "4242"),
            "wrap-codex-4242"
        );
        // Distinct nonces (concurrent wrappers) yield distinct standalone ids.
        assert_ne!(
            session_id_for(None, "/bin/sh", "111"),
            session_id_for(None, "/bin/sh", "222"),
        );
    }

    /// PRD #20 M8: a Wrapper-strategy agent's bare command is rewritten to its
    /// `dot-agent-deck wrap --agent <basename> -- <command>` invocation, using
    /// the registry detection basename as the `--agent` alias.
    #[test]
    fn wrap_launch_command_wraps_wrapper_strategy() {
        // The binary is resolved, not hardcoded (see `deck_binary_for_wrap`), so
        // assert the shape: some `dot-agent-deck` followed by the exact wrap
        // invocation. Under `cargo test` the resolved binary is the sibling the
        // build just produced, so this is usually an absolute path.
        let rewritten = line(wrap_launch_command("codex", &AgentType::Codex, "/bin/sh"));
        let (program, rest) = rewritten
            .split_once(' ')
            .expect("rewritten command has a program and arguments");
        // The co-located build carries the platform's executable suffix; the
        // bare `$PATH` fallback does not.
        let name = std::path::Path::new(program)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string);
        assert!(
            name.as_deref() == Some(crate::platform::paths::DEFAULT_BINARY_NAME)
                || name == Some(crate::platform::paths::durable_binary_file_name()),
            "the rewrite must name a dot-agent-deck binary; got {rewritten:?}"
        );
        assert_eq!(rest, "wrap --agent codex -- codex");
    }

    /// The rewrite must name THIS build, not whatever `$PATH` resolves to — the
    /// command is run through a login shell that re-reads the user's profile, so
    /// a bare name silently picks up an installed release. Pin that the resolved
    /// program is the binary sitting next to the test harness.
    #[test]
    fn wrap_launch_command_names_this_build_not_path() {
        let rewritten = line(wrap_launch_command("codex", &AgentType::Codex, "/bin/sh"));
        let program = rewritten.split_once(' ').expect("program present").0;
        let sibling_name = crate::platform::paths::durable_binary_file_name();
        let sibling = std::env::current_exe().ok().and_then(|exe| {
            let dir = exe.parent()?;
            let direct = dir.join(&sibling_name);
            if direct.is_file() {
                return Some(direct);
            }
            crate::platform::paths::cargo_harness_profile_dir(dir)
                .map(|profile| profile.join(&sibling_name))
                .filter(|p| p.is_file())
        });
        match sibling {
            Some(expected) => assert_eq!(
                program,
                expected.to_str().expect("sibling path is UTF-8"),
                "must resolve the co-located build, not a $PATH lookup"
            ),
            // No co-located binary (e.g. a bare `cargo test` before any build of
            // the bin target) — falling back to the bare name is the contract.
            None => assert_eq!(program, "dot-agent-deck"),
        }
    }

    /// Non-Wrapper agents (and the neutral unknown type) launch bare — the
    /// transform only fires for the Wrapper strategy.
    #[test]
    fn wrap_launch_command_leaves_non_wrapper_agents_bare() {
        for (command, agent) in [
            ("claude", AgentType::ClaudeCode),
            ("opencode", AgentType::OpenCode),
            ("pi", AgentType::Pi),
            ("cat", AgentType::None),
            // Shell syntax is not a reason to wrap a non-Wrapper agent either.
            ("FOO=1 claude", AgentType::ClaudeCode),
        ] {
            assert_eq!(
                wrap_launch_command(command, &agent, "/bin/sh"),
                LaunchCommand::Line(command.to_string())
            );
        }
    }

    /// Idempotent: a command that is already a `dot-agent-deck wrap …`
    /// invocation is returned unchanged, even with a leading binary path, so a
    /// restore never double-wraps.
    #[test]
    fn wrap_launch_command_is_idempotent() {
        for command in [
            "dot-agent-deck wrap --agent codex -- codex",
            "/usr/local/bin/dot-agent-deck wrap --agent codex -- codex",
            // Issue #1685: a wrapped command that is shell syntax is still not
            // wrapped a second time.
            "dot-agent-deck wrap --agent codex -- FOO=1 codex",
        ] {
            assert_eq!(
                wrap_launch_command(command, &AgentType::Codex, "/bin/sh"),
                LaunchCommand::Line(command.to_string())
            );
        }
    }

    /// Issue #1685: a Codex command the shell has to run itself is handed to
    /// the given shell inside the wrapper, verbatim and as one argument, while
    /// a plain invocation keeps the line form `codex/spawn/006`–`010` pin. A
    /// POSIX shell's rules, on any host (`codex/wrap/017` has `cmd.exe`'s).
    #[test]
    fn wrap_launch_command_hands_shell_syntax_to_the_shell_inside_the_wrapper() {
        for command in [
            "CODEX_WRAPPER_PROBE=1 codex",
            "(umask 077; mkdir -p x); exec codex",
            "exec codex --model 'o4 mini'",
        ] {
            let LaunchCommand::Argv(argv) =
                wrap_launch_command_for_host(command, &AgentType::Codex, "/usr/bin/fish", false)
            else {
                panic!("{command:?} must reach the wrapper through the shell");
            };
            assert_eq!(
                argv[1..],
                [
                    "wrap",
                    "--agent",
                    "codex",
                    "--",
                    "/usr/bin/fish",
                    "-c",
                    command,
                ],
                "{command:?}"
            );
        }
        let plain = line(wrap_launch_command_for_host(
            "devbox run codex-big",
            &AgentType::Codex,
            "/bin/sh",
            false,
        ));
        assert!(
            plain.ends_with(" wrap --agent codex -- devbox run codex-big"),
            "{plain:?}"
        );
    }

    /// Issue #1703: which wrapped commands can start Codex in a home or
    /// directory the wrapper did not install and trust its hooks for.
    #[test]
    fn command_may_move_codex_reads_assignments_env_and_directory_changes() {
        let argv = |words: &[&str]| -> (String, Vec<String>) {
            let (program, args) = words.split_first().expect("a program");
            (
                program.to_string(),
                args.iter().map(|arg| arg.to_string()).collect(),
            )
        };
        for moves in [
            &["/bin/zsh", "-c", "CODEX_HOME=/elsewhere codex"][..],
            &["bash", "-lc", "cd project && codex"],
            &["sh", "-c", "export CODEX_HOME=/elsewhere; codex"],
            &["sh", "-c", "pushd /x >/dev/null; codex"],
            &["sh", "-c", "env -C /x codex"],
            &["sh", "-c", "env -i PATH=/usr/bin codex"],
            &["sh", "-c", "(cd /x; codex)"],
            &["fish", "-c", "set -x CODEX_HOME /x; codex"],
            &["sh", "-c", "codex --cd /x"],
            &["sh", "-o", "pipefail", "-c", "cd /x && codex"],
            &["env", "CODEX_HOME=/elsewhere", "codex"],
            &["/usr/bin/env", "FOO=1", "CODEX_HOME=/x", "codex"],
            &["env", "-u", "CODEX_HOME", "codex"],
            &["env", "-uCODEX_HOME", "codex"],
            &["env", "--unset=CODEX_HOME", "codex"],
            &["env", "-i", "codex"],
            &["env", "-", "codex"],
            &["env", "-C", "/x", "codex"],
            &["env", "--chdir=/x", "codex"],
            &["env", "-S", "CODEX_HOME=/x codex"],
            &["env", "FOO=1", "sh", "-c", "cd /x && codex"],
            &["env", "-u", "FOO", "sh", "-c", "cd /x && codex"],
            &["codex", "-C", "/x"],
            &["/opt/bin/codex", "--cd=/x"],
            // Review on PR #2241: assignments still count after `env --`, and
            // fish takes its script through long options and `-C` too.
            &["env", "--", "CODEX_HOME=/x", "codex"],
            &[
                "env",
                "-u",
                "FOO",
                "--",
                "FOO=1",
                "sh",
                "-c",
                "cd /x && codex",
            ],
            &["fish", "--command=cd /x; codex"],
            &["fish", "--command", "cd /x; codex"],
            &["fish", "--init-command=set -x CODEX_HOME /x", "-c", "codex"],
            &["fish", "-C", "cd /x", "-c", "codex"],
            // A script attached to the short option, in the same argument.
            &["fish", "-Ccd /x", "-c", "codex"],
            &["fish", "-iCset -x CODEX_HOME /x", "-c", "codex"],
        ] {
            let (program, args) = argv(moves);
            assert!(command_may_move_codex(&program, &args), "{moves:?}");
        }
        for stays in [
            &["codex"][..],
            &[
                "codex",
                "-c",
                "shell_environment_policy.set={}",
                "fix the bug",
            ],
            &["/bin/sh", "-c", "codex"],
            &["bash", "-c", "FOO=1 codex --model x"],
            &["env", "FOO=1", "codex"],
            &["env", "-u", "FOO", "codex"],
            &["env", "--", "FOO=1", "codex"],
            &["fish", "--command=codex"],
            &["fish", "-Ccodex"],
            &["bash", "-lc", "codex"],
            &["bash", "-l", "launcher.sh"],
            &["env"],
            // A launcher script or a shell running a file is opaque here.
            &["./run-codex.sh"],
            &["devbox", "run", "codex-big"],
            &["sh", "launcher.sh", "cd"],
            &["unknown-shell", "-c", "cd /x && codex"],
        ] {
            let (program, args) = argv(stays);
            assert!(!command_may_move_codex(&program, &args), "{stays:?}");
        }
    }

    /// PRD #164 review R2: a Windows pane hands a compound Codex command to
    /// `cmd.exe /C` (`wrap_launch_command_for_host`), and runs Codex as
    /// `codex.exe` or npm's `codex.cmd`. Each of those can start Codex in a
    /// home or folder the wrapper did not install and trust its hooks for, so
    /// the classifier must say so: a `set CODEX_HOME=…` (any case, quoted or
    /// not), a `cd`/`cd /d`/`chdir`/`pushd`, or Codex's own `--cd`/`-C`. The
    /// program names are plain words here, so this holds on every host;
    /// `command_may_move_codex_reads_windows_paths` adds full Windows paths.
    #[test]
    fn command_may_move_codex_reads_cmd_exe_and_windows_codex_names() {
        let argv = |words: &[&str]| -> (String, Vec<String>) {
            let (program, args) = words.split_first().expect("a program");
            (
                program.to_string(),
                args.iter().map(|arg| arg.to_string()).collect(),
            )
        };
        for moves in [
            &["cmd.exe", "/C", r"set CODEX_HOME=D:\other&& codex"][..],
            &["cmd", "/c", r"cd /d D:\other&& codex"],
            &["CMD.EXE", "/C", r"set codex_home=D:\other&& codex"],
            &["cmd.exe", "/C", r#"set "CODEX_HOME=D:\other" && codex"#],
            &["cmd.exe", "/C", r"cd D:\other && codex --model mini"],
            &["cmd.exe", "/C", r"chdir /d D:\other & codex"],
            &["cmd.exe", "/C", r"pushd D:\other && codex"],
            &["cmd.exe", "/C", r"codex.exe --cd D:\other"],
            &["codex.exe", "--cd", r"D:\other"],
            &["codex.exe", r"--cd=D:\other"],
            &["codex.cmd", "-C", r"D:\other"],
            &["CODEX.EXE", "--cd", r"D:\other"],
        ] {
            let (program, args) = argv(moves);
            assert!(command_may_move_codex(&program, &args), "{moves:?}");
        }
        for stays in [
            &["codex.exe"][..],
            &["codex.cmd", "--model", "mini"],
            &["cmd.exe", "/C", "codex"],
            &["cmd.exe", "/C", "set FOO=1&& codex --model mini"],
        ] {
            let (program, args) = argv(stays);
            assert!(!command_may_move_codex(&program, &args), "{stays:?}");
        }
    }

    /// PRD #164 review R2 with the program as a Windows pane runs it: the
    /// full path `%ComSpec%` names, and Codex by its installed path.
    #[cfg(windows)]
    #[test]
    fn command_may_move_codex_reads_windows_paths() {
        let to_args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert!(command_may_move_codex(
            r"C:\Windows\system32\cmd.exe",
            &to_args(&["/C", r"set CODEX_HOME=D:\other&& codex"])
        ));
        assert!(command_may_move_codex(
            r"C:\Users\dev\AppData\Roaming\npm\codex.cmd",
            &to_args(&["--cd", r"D:\other"])
        ));
        assert!(!command_may_move_codex(
            r"C:\Windows\system32\cmd.exe",
            &to_args(&["/C", "codex --model mini"])
        ));
    }

    /// Issue #1685: the classification behind the two launch shapes.
    #[test]
    fn runs_as_plain_argv_rejects_what_only_a_shell_can_run() {
        for plain in [
            "codex",
            "codex --model mini -c 'model_reasoning_effort=\"low\"'",
            "/opt/bin/codex --cd /tmp/a=b",
            "\"/opt/OpenAI Codex/codex\" --model mini",
            "env FOO=1 codex",
            "devbox run codex-big",
            "sh -c 'codex'",
            "codex 2>/dev/null",
            "codex >log 2>&1",
            "codex &>log </dev/null",
            "",
        ] {
            assert!(runs_as_plain_argv(plain, false), "{plain:?}");
        }
        for shell_syntax in [
            "FOO=1 codex",
            "_X=a=b codex",
            "(umask 077; true); exec codex",
            "cd /tmp && codex",
            "codex; echo done",
            "codex | tee log",
            "codex |& tee log",
            "codex & wait",
            "codex\necho done",
            "exec codex",
            "{ codex; }",
            "if true; then codex; fi",
            "codex --prompt \"$(cat prompt)\"",
        ] {
            assert!(!runs_as_plain_argv(shell_syntax, false), "{shell_syntax:?}");
        }
    }

    /// PRD #2828: a line that is one program and its arguments is split as
    /// that program would read it, and every other line is left to `cmd.exe`.
    #[test]
    fn a_line_of_one_program_needs_no_cmd_exe() {
        for (line, words) in [
            ("claude", &["claude"][..]),
            (" claude  --model\thaiku ", &["claude", "--model", "haiku"]),
            (
                r#""C:\Program Files\x\claude.exe" -p "a & b (c)! ^" """#,
                &[r"C:\Program Files\x\claude.exe", "-p", "a & b (c)! ^", ""],
            ),
            (r#"codex -c model="a b""#, &["codex", "-c", "model=a b"]),
            (r"codex C:\x\ go", &["codex", r"C:\x\", "go"]),
            (
                "claude --allowedTools Bash(node:*) (x) )",
                &["claude", "--allowedTools", "Bash(node:*)", "(x)", ")"],
            ),
            (
                r#"claude --allowedTools "Bash(npm run *)" Bash(node:*)"#,
                &[
                    "claude",
                    "--allowedTools",
                    "Bash(npm run *)",
                    "Bash(node:*)",
                ],
            ),
        ] {
            assert_eq!(
                words_without_cmd_exe(line).as_deref(),
                Some(
                    &words
                        .iter()
                        .map(|word| word.to_string())
                        .collect::<Vec<_>>()[..]
                ),
                "{line}"
            );
        }
        for line in [
            "",
            r#""" x"#,
            "claude && calc",
            "claude > log",
            "claude ^& x",
            "claude %HOME%",
            r#"claude "%HOME%""#,
            r#"claude "a"#,
            r#"claude "a""b""#,
            r#"claude \"a"#,
            r#"claude "C:\dir\" x"#,
            "@claude",
            "Echo hi",
            "claude\ncalc",
            "(claude)",
            "(claude go)",
            ") claude",
            "claude(x) go",
            "claude Bash(node:*) & calc",
            "claude Bash(a|b)",
            "claude Bash(a>b)",
            "claude Bash(^a)",
            "claude Bash(%A%)",
        ] {
            assert_eq!(words_without_cmd_exe(line), None, "{line:?}");
        }
    }

    /// Scenario: Classify Codex launch commands for a pane whose shell is
    /// Windows' `cmd.exe`. A command holding an operator `cmd.exe` reads, or
    /// opening with a word only `cmd.exe` runs (`call`, `start`, `pushd`,
    /// `echo`, `title`, `setlocal`, and `set`, `cd` and `if` in any case), must
    /// not be handed to the wrapper as a plain argv, while a plain program call,
    /// a quoted path included, stays plain. The POSIX dialect keeps its own
    /// rules: there `echo` is a program.
    #[spec("codex/wrap/017")]
    #[test]
    fn codex_wrap_017_runs_as_plain_argv_reads_cmd_exe_on_a_windows_host() {
        for plain in [
            "codex",
            "codex --model mini",
            r#"codex --model mini "fix the bug""#,
            r#""C:\Program Files\OpenAI\codex.cmd" --model mini"#,
            r"C:\Users\dev\scoop\shims\codex.exe --model mini",
            "devbox run codex-big",
            "",
        ] {
            assert!(runs_as_plain_argv(plain, true), "{plain:?}");
        }
        for cmd_syntax in [
            "set X=1 && codex",
            "set DAD_TEST_X=1&& codex go",
            "codex ^& calc",
            "codex | more",
            "(codex)",
            "call codex",
            "CALL codex.cmd --model mini",
            "start /b codex",
            "Start codex",
            r"pushd C:\work",
            "echo codex",
            "title Codex",
            "setlocal",
            r"SET CODEX_HOME=C:\x",
            r"Set CODEX_HOME=C:\x",
            r"cd C:\work",
            r"CD C:\work",
            r"if exist C:\x codex",
            r"IF exist C:\x codex",
        ] {
            assert!(!runs_as_plain_argv(cmd_syntax, true), "{cmd_syntax:?}");
        }
        assert!(runs_as_plain_argv("echo codex", false));
    }

    /// Scenario: Rewrite Codex launch commands for a pane whose shell is
    /// Windows' `cmd.exe`. A command only `cmd.exe` can run reaches the wrapper
    /// as `<shell> /C <command>`, verbatim and as one argument, a plain program
    /// call keeps the one-line form, and a POSIX host still gets `-c`.
    #[spec("codex/wrap/017")]
    #[test]
    fn codex_wrap_017_a_windows_host_hands_cmd_syntax_to_cmd_slash_c() {
        let shell = r"C:\Windows\system32\cmd.exe";
        for command in [
            "set DAD_TEST_X=1&& codex go",
            "codex ^& calc",
            "call codex",
            r"SET CODEX_HOME=C:\x",
        ] {
            let LaunchCommand::Argv(argv) =
                wrap_launch_command_for_host(command, &AgentType::Codex, shell, true)
            else {
                panic!("{command:?} must reach the wrapper through cmd.exe");
            };
            assert_eq!(
                argv[1..],
                ["wrap", "--agent", "codex", "--", shell, "/C", command],
                "{command:?}"
            );
        }
        let plain = line(wrap_launch_command_for_host(
            "codex --model mini",
            &AgentType::Codex,
            shell,
            true,
        ));
        assert!(
            plain.ends_with(" wrap --agent codex -- codex --model mini"),
            "{plain:?}"
        );
        let LaunchCommand::Argv(argv) =
            wrap_launch_command_for_host("FOO=1 codex", &AgentType::Codex, "/bin/sh", false)
        else {
            panic!("a POSIX assignment must reach the wrapper through the shell");
        };
        assert_eq!(argv[5..], ["/bin/sh", "-c", "FOO=1 codex"]);
    }

    fn line(launch: LaunchCommand) -> String {
        match launch {
            LaunchCommand::Line(line) => line,
            LaunchCommand::Argv(argv) => panic!("expected a command line, got argv {argv:?}"),
        }
    }

    /// The idempotency guard recognises a `dot-agent-deck wrap` invocation (with
    /// or without a leading path) and rejects anything else.
    #[test]
    fn is_wrap_invocation_matches_only_wrap() {
        let deck = "dot-agent-deck";
        assert!(is_wrap_invocation(
            "dot-agent-deck wrap --agent codex -- codex",
            deck
        ));
        assert!(is_wrap_invocation(
            "/opt/bin/dot-agent-deck wrap -- codex",
            deck
        ));
        assert!(!is_wrap_invocation("codex", deck));
        assert!(!is_wrap_invocation("dot-agent-deck daemon serve", deck));
        assert!(!is_wrap_invocation("", deck));
    }

    /// Issue #533: a build under a non-default file name names ITSELF as the
    /// wrapper. It used to be rejected by name and lose to a co-located
    /// `dot-agent-deck` — a different build — planted here to prove it.
    #[test]
    fn resolve_deck_binary_for_wrap_takes_a_renamed_build_itself() {
        let root = tempfile::tempdir().expect("tempdir");
        let renamed = root.path().join("dot-agent-deck-linux-amd64");
        std::fs::write(&renamed, b"").expect("seed renamed build");
        std::fs::write(
            root.path()
                .join(crate::platform::paths::durable_binary_file_name()),
            b"",
        )
        .expect("seed co-located default-named build");

        assert_eq!(
            resolve_deck_binary_for_wrap(Ok(renamed.clone()), cfg!(windows)),
            renamed.to_str().expect("tempdir path is UTF-8"),
            "a renamed build must name its own executable, not a sibling build"
        );
    }

    /// Nothing quotes the wrapper's command word, so a renamed executable (or
    /// a directory above it) the shell would reinterpret is refused, never
    /// quoted: the resolution falls back as it does for any unusable path.
    ///
    /// Unix-only because several of these names (`"`, `|`) cannot be created on
    /// Windows at all; the Windows dialect of the allowlist is covered by
    /// `is_shell_inert_path_char_admits_backslash_and_tilde_only_for_windows`.
    #[cfg(unix)]
    #[test]
    fn resolve_deck_binary_for_wrap_refuses_shell_syntax_in_the_path() {
        let root = tempfile::tempdir().expect("tempdir");
        let hostile_names = [
            "deck$(touch pwned)",
            "deck`id`",
            "deck;id",
            "deck'q",
            "deck\"q",
            "deck&id",
            "deck|id",
            "deck (1)",
            "-deck",
        ];
        for name in hostile_names {
            let exe = root.path().join(name);
            std::fs::write(&exe, b"").expect("seed hostile build");
            assert_eq!(
                resolve_deck_binary_for_wrap(Ok(exe), false),
                crate::platform::paths::DEFAULT_BINARY_NAME,
                "{name:?} must not reach the unquoted command word"
            );
        }

        // A hostile DIRECTORY is refused too, including for a default-named
        // build — the sibling lookup shares the directory, so it falls back to
        // the bare name rather than to a sibling.
        let dir = root.path().join("d$(id)");
        std::fs::create_dir(&dir).expect("hostile dir");
        let exe = dir.join(crate::platform::paths::durable_binary_file_name());
        std::fs::write(&exe, b"").expect("seed build in hostile dir");
        assert_eq!(
            resolve_deck_binary_for_wrap(Ok(exe), false),
            crate::platform::paths::DEFAULT_BINARY_NAME
        );
    }

    #[test]
    fn is_shell_inert_path_char_admits_backslash_and_tilde_only_for_windows() {
        assert!(is_shell_inert_path_char('\\', true));
        assert!(!is_shell_inert_path_char('\\', false));
        // 8.3 short names (`RUNNER~1`) are ordinary Windows paths.
        assert!(is_shell_inert_path_char('~', true));
        assert!(!is_shell_inert_path_char('~', false));
        for c in ['/', '.', '_', '-', '+', ':', 'a', 'Z', '0'] {
            assert!(is_shell_inert_path_char(c, false), "{c:?}");
        }
        for c in [
            ' ', '$', '`', ';', '\'', '"', '&', '|', '(', ')', '*', '#', '!',
        ] {
            assert!(!is_shell_inert_path_char(c, false), "{c:?}");
            assert!(!is_shell_inert_path_char(c, true), "{c:?}");
        }
    }

    /// A real deck that merely sits in a directory named `deps` is not a test
    /// harness: without cargo's `-<16 hex>` hash on its stem it names itself.
    #[test]
    fn resolve_deck_binary_for_wrap_takes_a_renamed_build_in_a_deps_dir() {
        let root = tempfile::tempdir().expect("tempdir");
        let deps = root.path().join("deps");
        std::fs::create_dir(&deps).expect("deps dir");
        let renamed = deps.join("dot-agent-deck-linux-amd64");
        std::fs::write(&renamed, b"").expect("seed renamed build");
        assert_eq!(
            resolve_deck_binary_for_wrap(Ok(renamed.clone()), cfg!(windows)),
            renamed.to_str().expect("tempdir path is UTF-8")
        );
    }

    /// The name check #533 removed was what kept a cargo test harness from
    /// naming itself as the wrapper. It still cannot: a harness is passed over
    /// for the deck in its profile directory, in the layout cargo used before
    /// 1.100 and in the one it uses since.
    #[test]
    fn resolve_deck_binary_for_wrap_passes_over_a_test_harness() {
        for harness_dir in ["deps", "build/dot-agent-deck/0123456789abcdef/out"] {
            let root = tempfile::tempdir().expect("tempdir");
            let profile = root.path().join("target").join("debug");
            let dir = profile.join(harness_dir);
            std::fs::create_dir_all(&dir).expect("harness dir");
            let harness = dir.join("dot_agent_deck-0123456789abcdef");
            std::fs::write(&harness, b"").expect("seed harness");
            let built = profile.join(crate::platform::paths::durable_binary_file_name());

            // No build beside the harness yet: the bare name, never the harness.
            assert_eq!(
                resolve_deck_binary_for_wrap(Ok(harness.clone()), cfg!(windows)),
                crate::platform::paths::DEFAULT_BINARY_NAME,
                "{harness_dir}"
            );

            std::fs::write(&built, b"").expect("seed built deck");
            assert_eq!(
                resolve_deck_binary_for_wrap(Ok(harness), cfg!(windows)),
                built.to_str().expect("tempdir path is UTF-8"),
                "{harness_dir}"
            );
        }
    }

    /// Issue #533: a renamed build recognises the `wrap` invocation it produced
    /// itself, so re-applying the rewrite does not stack a second wrapper. The
    /// rewrite and the
    /// guard are driven through the same resolved program, exactly as
    /// [`wrap_launch_command`] drives them.
    #[test]
    fn is_wrap_invocation_recognises_a_renamed_build() {
        let root = tempfile::tempdir().expect("tempdir");
        let renamed = root.path().join("deck-beta");
        std::fs::write(&renamed, b"").expect("seed renamed build");
        let deck = resolve_deck_binary_for_wrap(Ok(renamed), cfg!(windows));

        let wrapped = format!("{deck} wrap --agent codex -- codex");
        assert!(
            is_wrap_invocation(&wrapped, &deck),
            "a renamed build must recognise its own wrap invocation: {wrapped:?}"
        );
        // Also by bare name, as a saved command from that build would carry it.
        assert!(is_wrap_invocation(
            "deck-beta wrap --agent codex -- codex",
            &deck
        ));
        // A default-named build's saved command is still recognised.
        assert!(is_wrap_invocation(
            "dot-agent-deck wrap --agent codex -- codex",
            &deck
        ));
        // And recognising the renamed build does not widen to other programs.
        assert!(!is_wrap_invocation(
            "other wrap --agent codex -- codex",
            &deck
        ));
        assert!(!is_wrap_invocation("deck-beta daemon serve", &deck));
    }

    /// PRD #164 item 6: for a pane on a Windows host, a deck installed under a
    /// folder whose name holds a space, `&`, `%` or `(` is named by its path,
    /// quoted for `cmd.exe`, instead of falling back to a bare name `PATH`
    /// may resolve to another build; a POSIX host still refuses that path. The
    /// one-line form starts with that quoted word.
    #[test]
    fn a_windows_hosts_deck_path_is_quoted_for_cmd_exe_rather_than_refused() {
        let root = tempfile::tempdir().expect("tempdir");
        for folder in [
            "deck folder",
            "r&d",
            "100% deck",
            "deck (x86)",
            "a & b (100%)",
        ] {
            let dir = root.path().join(folder);
            std::fs::create_dir(&dir).expect("deck folder");
            let exe = dir.join("dot-agent-deck");
            std::fs::write(&exe, b"").expect("seed deck");
            let path = exe.to_str().unwrap().to_string();
            assert_eq!(
                resolve_deck_binary_for_wrap(Ok(exe.clone()), true),
                path,
                "{folder:?}"
            );
            assert_eq!(
                deck_command_word(&path, true),
                crate::platform::shell::cmd_exe_path(&path),
                "{folder:?}"
            );
            assert!(
                deck_command_word(&path, true).starts_with('"'),
                "{folder:?}"
            );
            assert_eq!(
                resolve_deck_binary_for_wrap(Ok(exe), false),
                crate::platform::paths::DEFAULT_BINARY_NAME,
                "{folder:?}"
            );
        }
        // A path with nothing to quote is left as it is, on either host.
        for plain in [
            r"C:\Users\RUNNER~1\scoop\shims\dot-agent-deck.exe",
            "dot-agent-deck",
        ] {
            assert_eq!(deck_command_word(plain, true), plain);
        }
        assert_eq!(deck_command_word("/opt/a b/deck", false), "/opt/a b/deck");

        let deck = deck_binary_for_wrap(true);
        let launched = line(wrap_launch_command_for_host(
            "codex",
            &AgentType::Codex,
            r"C:\Windows\system32\cmd.exe",
            true,
        ));
        assert_eq!(
            launched,
            format!(
                "{} wrap --agent codex -- codex",
                deck_command_word(&deck, true)
            )
        );
    }

    /// PRD #164 item 6: on a Windows host a program is Codex by the name
    /// Windows starts it by, in any case and with one of the extensions it
    /// starts a program by, so npm's `codex.cmd` gets the embedded-mode pair; a
    /// POSIX host takes the file name exactly.
    #[test]
    fn program_is_codex_reads_a_windows_file_name_on_a_windows_host() {
        for codex in [
            "codex",
            "codex.cmd",
            "codex.exe",
            "CODEX",
            "Codex.CMD",
            r"C:\Users\dev\AppData\Roaming\npm\codex.cmd",
            r"C:\Users\dev\scoop\shims\codex.exe",
            "C:/tools/codex.bat",
        ] {
            assert!(program_is_codex_for_host(codex, true), "{codex:?}");
        }
        for other in [
            "codex.ps1",
            "codex-big",
            "codexx.exe",
            "codex.cmd.txt",
            "devbox",
            "",
        ] {
            assert!(!program_is_codex_for_host(other, true), "{other:?}");
        }
        assert!(program_is_codex_for_host("/opt/bin/codex", false));
        for other in ["codex.cmd", "CODEX", "codex.exe"] {
            assert!(!program_is_codex_for_host(other, false), "{other:?}");
        }
    }

    /// PRD #164 item 6: the guard against wrapping twice reads a quoted deck
    /// path, the way the one-line form writes one on a Windows host, as one
    /// word.
    #[test]
    fn is_wrap_invocation_reads_a_quoted_deck_path() {
        let deck = "dot-agent-deck";
        assert!(is_wrap_invocation(
            r#""C:/Program Files/dot-agent-deck" wrap --agent codex -- codex"#,
            deck
        ));
        assert!(is_wrap_invocation(
            r#"  "/opt/a b/dot-agent-deck" wrap -- codex"#,
            deck
        ));
        assert!(!is_wrap_invocation(
            r#""C:\Program Files\dot-agent-deck.exe"wrap -- codex"#,
            deck
        ));
        assert!(!is_wrap_invocation(r#""C:\a b\codex.exe" wrap"#, deck));
        assert!(!is_wrap_invocation(r#""unterminated wrap"#, deck));
        assert!(!is_wrap_invocation("dot-agent-deck", deck));
    }

    // PRD #20 finding #12 targeted coverage for the edges the subprocess harness
    // (`tests/wrap_io.rs`, `codex/wrap/004`) left to the coder: the restorable
    // pre-spawn signal guard and terminal-state restoration. Both mutate
    // process-global disposition/termios but RESTORE it, and each `#[spec]`-free
    // unit test runs isolated under nextest, so they cannot leak into siblings.

    #[cfg(unix)]
    fn query_sigaction(sig: libc::c_int) -> libc::sigaction {
        let mut current: libc::sigaction = unsafe { std::mem::zeroed() };
        // SAFETY: a null new-action only queries the current disposition.
        unsafe {
            libc::sigaction(sig, std::ptr::null(), &mut current);
        }
        current
    }

    /// The signal guard installs the wrap handler for SIGTERM/SIGHUP/SIGINT the
    /// moment it is constructed — the pre-spawn window finding #12 requires — and
    /// restores the previous disposition on drop so a returning wrapper leaves
    /// the process's signal state as it found it.
    #[cfg(unix)]
    #[test]
    fn signal_guard_installs_before_spawn_and_restores_on_drop() {
        let handler = handle_wrap_signal as *const () as libc::sighandler_t;
        let before = query_sigaction(libc::SIGHUP).sa_sigaction;
        {
            let _guard = SignalGuard::install();
            assert_eq!(query_sigaction(libc::SIGTERM).sa_sigaction, handler);
            assert_eq!(query_sigaction(libc::SIGHUP).sa_sigaction, handler);
            assert_eq!(query_sigaction(libc::SIGINT).sa_sigaction, handler);
        }
        assert_eq!(
            query_sigaction(libc::SIGHUP).sa_sigaction,
            before,
            "dropping the guard restores the previous SIGHUP disposition"
        );
    }

    /// The raw-mode guard puts a terminal into raw mode (clearing the canonical
    /// line-discipline flags) and restores the ORIGINAL termios on drop, so a
    /// signalled or normally-exiting wrapper never leaves the terminal in raw
    /// mode.
    #[cfg(unix)]
    #[test]
    fn raw_mode_guard_restores_termios_on_drop() {
        let (_master, slave) = open_inner_pty(24, 80).expect("open inner pty");
        let fd = slave.as_raw_fd();
        // PENDIN/FLUSHO are driver-managed status bits, not line-discipline mode
        // bits: macOS's tty layer sets PENDIN as a side effect of a canonical-mode
        // change, while Linux leaves them clear. RawModeGuard restores the exact
        // termios it saved; mask these transient bits so the assertion checks the
        // mode the guard actually manages rather than driver status.
        let read_lflag = || {
            let mut t: libc::termios = unsafe { std::mem::zeroed() };
            assert_eq!(unsafe { libc::tcgetattr(fd, &mut t) }, 0, "tcgetattr");
            t.c_lflag & !(libc::PENDIN | libc::FLUSHO)
        };
        let before = read_lflag();
        {
            let _guard = RawModeGuard::enable(fd);
            assert_ne!(
                read_lflag(),
                before,
                "raw mode clears canonical/echo/signal line-discipline flags"
            );
        }
        assert_eq!(
            read_lflag(),
            before,
            "termios restored to the original on drop"
        );
    }

    /// PRD #1666 part 3, round 5-wake: the final event names how the wrapped
    /// command ended, its code, a signal, or a failed wait.
    #[cfg(unix)]
    #[test]
    fn the_final_event_carries_the_childs_exit() {
        use std::os::unix::process::ExitStatusExt;
        let ended = |status: Option<std::process::ExitStatus>| {
            child_exit_metadata(status.as_ref())
                .remove(crate::event::WRAPPER_CHILD_EXIT_METADATA_KEY)
                .unwrap()
        };
        assert_eq!(ended(Some(std::process::ExitStatus::from_raw(0))), "0");
        assert_eq!(ended(Some(std::process::ExitStatus::from_raw(2 << 8))), "2");
        assert_eq!(
            ended(Some(std::process::ExitStatus::from_raw(9))),
            "signal:9"
        );
        assert_eq!(ended(None), "unknown");
    }
}
