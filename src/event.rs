use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EventType {
    ToolStart,
    ToolEnd,
    Thinking,
    Compacting,
    SubagentStart,
    SubagentStop,
    WaitingForInput,
    PermissionRequest,
    Idle,
    Error,
    SessionStart,
    SessionEnd,
    /// PRD #370 M2: synthesized daemon-side (never sent by an agent's own
    /// hooks/wrapper) when a pane's agent process has a transitive descendant
    /// running in a POSIX session of its own — i.e. a shelled-out command is
    /// actively running with no agent-emitted event to say so. See
    /// [`crate::state::AppState::apply_event`]'s `ShellBusy`/`ShellIdle` arms
    /// for the precedence rules against real, agent-emitted status.
    ShellBusy,
    /// PRD #370 M2: the paired synthesized event — the detached descendant is
    /// gone, i.e. the previously-running foreground command has finished. See
    /// [`ShellBusy`](Self::ShellBusy).
    ShellIdle,
    /// Issue #714: the agent's provider refused it for an exhausted usage limit
    /// or credit pool. Reported by a producer from a structured signal — the
    /// Claude Code `StopFailure` hook, OpenCode's `session.error` fields — or by
    /// the daemon's Codex rollout tailer (`crate::codex_rollout_tail`). Its
    /// kind, reset time and display detail ride the `quota_blocked_*` metadata
    /// keys in [`crate::quota_block`], which the daemon normalises on arrival
    /// and strips from every other event type. An older reader decodes it as
    /// [`EventType::Unknown`], a no-op.
    QuotaBlocked,
    /// PRD #1401: the DAEMON's report of the pull request a session's branch
    /// has — or, with no [`PULL_REQUEST_METADATA_KEY`], that it has none any
    /// more. Synthesized only by [`crate::pull_request`]'s monitor and
    /// broadcast straight onto the fan-out; the hook socket drops a producer's
    /// copy (`daemon::admit_producer_event`), so the URL a client opens is
    /// always one the daemon resolved.
    ///
    /// Status-neutral: it sets [`crate::state::SessionState::pull_request`] on
    /// the card it names and nothing else ([`crate::state::AppState::apply_event`]).
    /// An older reader decodes it as [`EventType::Unknown`], the `QuotaBlocked`
    /// precedent, so no `PROTOCOL_VERSION` bump; the daemon stamps it at the
    /// session's current `last_activity`, so even that reader's activity clock
    /// does not move.
    PullRequest,
    /// PRD #2557: the DAEMON's doorbell that a dispatcher's Fleet view row
    /// changed. Synthesized only by [`crate::fleet_view_store`] and broadcast
    /// straight onto the fan-out; the hook socket drops a producer's copy. A
    /// **doorbell, not a payload**: its metadata names the dispatcher's pane
    /// ([`crate::fleet_view_store::DOORBELL_DISPATCHER_METADATA_KEY`]), and a
    /// client re-reads `list-fleet-views`. Named for the agent cards that
    /// first rang it (removed in issue #3013); the name is on the wire.
    ///
    /// Status-neutral: [`crate::state::AppState::apply_event`] ignores it. An
    /// older reader decodes it as [`EventType::Unknown`], the `PullRequest`
    /// precedent, so no `PROTOCOL_VERSION` bump.
    AgentCard,
    /// PRD #370 / precedent PRD #201 (`AgentType`'s identical retrofit):
    /// forward-compat catch-all for a future/unknown `event_type` string on
    /// the wire, so a build newer than THIS one can add further variants
    /// without another `PROTOCOL_VERSION` bump. No producer sends it; the one
    /// frame this build emits with it is the daemon's own question release
    /// ([`QUESTION_RELEASED_BY_DECK_METADATA_KEY`]), chosen precisely because
    /// every build reads it as a no-op. Treated as a no-op wherever `EventType`
    /// is matched (never proof of agent activity, never changes
    /// `SessionStatus`).
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AgentType {
    ClaudeCode,
    OpenCode,
    Pi,
    /// OpenAI Codex CLI (PRD #20 M7) — the first wrapper-strategy agent. Wired
    /// in via `dot-agent-deck wrap -- codex …`; its events are synthesized from
    /// stdout by [`crate::wrap`] and ride the existing raw-`AgentEvent` socket.
    /// Serializes to `"codex"` (snake_case); resolved from the `codex` binary
    /// basename through the registry ([`crate::agent_registry`]).
    Codex,
    /// Google's Antigravity CLI (`agy`, PRD #211) — a `NativeHooks` agent.
    /// Serializes to `"antigravity"` (snake_case); resolved from
    /// the `agy` binary basename through the registry
    /// ([`crate::agent_registry`]). A reader older than this variant decodes
    /// `"antigravity"` to [`AgentType::None`] through the `#[serde(other)]`
    /// catch-all below.
    Antigravity,
    /// "No recognized agent type." Produced by [`AgentType::from_command`] for
    /// any unrecognized binary, mapped to `Option::None` by
    /// [`crate::state::SessionState::live_snapshot`], and rendered as the "No
    /// agent" dashboard placeholder.
    ///
    /// PRD #201 forward-compat catch-all: this variant also carries
    /// `#[serde(other)]`, so any UNRECOGNIZED wire value (e.g. a `pi` record
    /// reaching a pre-Pi reader, or a future agent type reaching today's
    /// build) deserializes here instead of failing the whole `AgentEvent` /
    /// `AgentRecord` decode. That mirrors [`crate::state::SessionStatus::Unknown`]
    /// — but reuses the pre-existing neutral variant rather than adding a new
    /// one: `None` already means "type not known", already maps to the "No
    /// agent" placeholder, and is exactly what an unrecognized binary yields
    /// via `from_command`, so an unknown wire value landing on `None` is the
    /// consistent, non-active outcome (it never masquerades as a real agent).
    /// `#[serde(other)]` is deserialize-only; `None` still serializes to
    /// `"none"` (and `"none"` still deserializes back to `None` via this same
    /// catch-all), so round-trips are unchanged.
    #[serde(other)]
    None,
}

impl AgentType {
    /// PRD #76 M2.13: best-effort inference of agent type from the binary
    /// name in a spawn command. Used by TUI spawn sites to populate
    /// `StartAgentOptions.agent_type` so the daemon's registry can echo it
    /// back via `list_agents` and a remote reconnect can build placeholder
    /// sessions with the correct type instead of "No agent".
    ///
    /// Returns `Some(AgentType)` only for recognized agent binaries
    /// (`claude` → `ClaudeCode`, `opencode` → `OpenCode`, `pi` → `Pi`,
    /// `codex` → `Codex`);
    /// unknown commands and `None` input return `None` so the daemon stores
    /// "type not known yet" rather than misclassifying. Whitespace
    /// before the binary name is ignored to match shell-style invocations.
    ///
    /// PRD #20 M2: the per-agent basename→type mapping now lives in the agent
    /// registry ([`crate::agent_registry`]); this fn keeps the command-parsing
    /// (basename extraction, arg stripping) and delegates the lookup. The
    /// recognized set and the "unknown → `None`" behaviour are unchanged.
    ///
    /// PRD #20 finding #19: the parser is no longer limited to the first
    /// whitespace token. It tokenizes the command with quote awareness and
    /// conservatively looks through common launch forms so a Wrapper-strategy
    /// agent behind a launcher is still detected and wrapped:
    /// - leading `VAR=VALUE` assignments and an `env`/`sudo` prefix (with their
    ///   own option flags/assignments) are skipped to reach the real binary;
    /// - a quoted executable path (`"/opt/OpenAI Codex/codex"`) resolves by its
    ///   basename;
    /// - a shell launcher (`sh -c '<script>'`, `bash -lc "<script>"`) is
    ///   recursed into via its `-c` script argument.
    ///
    /// Everything still degrades to `None` for an unrecognized binary, so a
    /// non-agent command is never misclassified.
    pub fn from_command(cmd: Option<&str>) -> Option<Self> {
        let program = command_program(cmd?)?;
        crate::agent_registry::detect_from_basename(basename(&program))
    }
}

/// The word of `cmd` that names the program it runs, looked for as
/// [`AgentType::from_command`] does.
pub(crate) fn command_program(cmd: &str) -> Option<String> {
    program_in_tokens(&tokenize_command(cmd), DETECT_RECURSION_BUDGET)
}

/// The file name of `token`, or all of it when it has none.
fn basename(token: &str) -> &str {
    let name = std::path::Path::new(token).file_name();
    name.and_then(|s| s.to_str()).unwrap_or(token)
}

/// PRD #20 finding R20-016: hard cap on shell-launcher recursion, decremented
/// across [`program_in_tokens`] calls (NOT reset per call). A deeply nested
/// `sh -c "sh -c \"sh -c …\""` can otherwise recurse until stack exhaustion;
/// with an explicit budget each `-c` level costs one unit and the chain
/// terminates safely at `None`.
const DETECT_RECURSION_BUDGET: usize = 8;

/// Short options (matched WITH their leading dash) that consume the FOLLOWING
/// token as their argument for a given launcher, so command detection skips both
/// the option and its argument to reach the real binary (`sudo -u root codex`,
/// `env -u FOO codex`). Conservative allow-list: only these consume the next
/// token; every other flag is treated as self-contained.
fn launcher_option_takes_arg(launcher: &str, opt: &str) -> bool {
    match launcher {
        "sudo" => matches!(
            opt,
            "-u" | "-g" | "-h" | "-p" | "-C" | "-D" | "-R" | "-T" | "-U" | "-r" | "-t"
        ),
        "env" => matches!(opt, "-u" | "-C" | "-S"),
        _ => false,
    }
}

/// Whether `arg` is a shell SHORT-option cluster that selects command mode
/// (`-c`) — e.g. `-c`, `-lc`, `-ic`. Only a single-dash cluster of ASCII-letter
/// options containing `c` counts; a LONG option like `--rcfile` (which merely
/// happens to contain the letter `c`) is deliberately NOT command mode, so a
/// startup-file path is never mistaken for a `-c` script.
pub(crate) fn is_shell_command_flag(arg: &str) -> bool {
    match arg.strip_prefix('-') {
        Some(rest) if !rest.is_empty() && !rest.starts_with('-') => {
            rest.chars().all(|c| c.is_ascii_alphabetic()) && rest.contains('c')
        }
        _ => false,
    }
}

/// Whether `token` looks like a leading `NAME=VALUE` environment assignment
/// (e.g. `FOO=1`) rather than a program or path. Conservative: `NAME` must be a
/// shell-identifier-shaped run before the first `=`, so a path that merely
/// contains `=` isn't misread as an assignment.
pub(crate) fn is_env_assignment(token: &str) -> bool {
    match token.split_once('=') {
        Some((name, _)) => {
            !name.is_empty()
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && name.chars().next().is_some_and(|c| !c.is_ascii_digit())
        }
        None => false,
    }
}

/// The program an already-tokenized command runs, looking through
/// `env`/`sudo`/shell-launcher prefixes. See [`AgentType::from_command`].
fn program_in_tokens(tokens: &[String], budget: usize) -> Option<String> {
    // R20-016: the recursion budget is decremented across calls (a `-c` script
    // recurse below spends one unit), so a deeply nested `sh -c "sh -c …"` can no
    // longer recurse until stack exhaustion — it terminates at `None`.
    if budget == 0 {
        return None;
    }
    let mut idx = 0;
    // Bound the number of prefix hops (`env`/`sudo` chains) within one frame.
    for _ in 0..8 {
        // Skip a run of leading environment assignments (`FOO=1 codex`).
        while tokens.get(idx).is_some_and(|t| is_env_assignment(t)) {
            idx += 1;
        }
        let token = tokens.get(idx)?;
        let basename = basename(token);

        // `env` / `sudo` prefix: skip the launcher and any of its own flags,
        // `VAR=VALUE` assignments, and — R20-016 — the ARGUMENT of an
        // option that consumes one (`sudo -u root`, `env -u FOO`), then
        // re-resolve from the next real token. `--` ends option parsing.
        if basename == "env" || basename == "sudo" {
            idx += 1;
            while let Some(next) = tokens.get(idx) {
                if next == "--" {
                    idx += 1;
                    break;
                } else if is_env_assignment(next) {
                    idx += 1;
                } else if next.starts_with('-') {
                    // A single-dash short option may consume the following
                    // token as its argument (e.g. `-u root`); a `--long` option
                    // either bundles its value (`--unset=FOO`) or is a flag, so
                    // never over-consume for those.
                    let consumes =
                        !next.starts_with("--") && launcher_option_takes_arg(basename, next);
                    idx += 1;
                    if consumes && tokens.get(idx).is_some_and(|t| !t.starts_with('-')) {
                        idx += 1;
                    }
                } else {
                    break;
                }
            }
            continue;
        }

        // Shell launcher: `sh -c '<script>'`, `bash -lc "<script>"`. Recurse into
        // the script argument that follows a valid command-mode short-option
        // cluster ([`is_shell_command_flag`]); a shell with no `-c` (or one given
        // only a `--rcfile`-style long option) stays an unrecognized binary.
        if matches!(basename, "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash") {
            let mut j = idx + 1;
            while let Some(arg) = tokens.get(j) {
                if arg.starts_with('-') {
                    if is_shell_command_flag(arg)
                        && let Some(script) = tokens.get(j + 1)
                    {
                        let inner = tokenize_command(script);
                        return program_in_tokens(&inner, budget - 1);
                    }
                    j += 1;
                } else {
                    break;
                }
            }
        }

        // An ordinary binary token, or a shell that runs no script.
        return Some(token.clone());
    }
    None
}

/// Split a command string into whitespace-separated tokens, honoring single and
/// double quotes (the quote characters are stripped, and whitespace inside a
/// quoted run is preserved so a quoted executable path stays one token). This is
/// a deliberately small shell-word splitter — enough for agent detection
/// ([`AgentType::from_command`]), not a full POSIX parser.
pub(crate) fn tokenize_command(cmd: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut started = false;
    let mut in_single = false;
    let mut in_double = false;
    for c in cmd.chars() {
        match c {
            '\'' if !in_double => {
                in_single = !in_single;
                started = true;
            }
            '"' if !in_single => {
                in_double = !in_double;
                started = true;
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if started {
                    tokens.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        tokens.push(cur);
    }
    tokens
}

/// PRD #20 M3: the concrete handle, if any, through which a session's input is
/// delivered — the `kind` half of a [`LiveTarget`] descriptor. Serializes
/// kebab-case (`process`, `pty`, `tmux`, `sdk`, `none`). Purely descriptive: it
/// tells the UI what *kind* of thing (if any) backs the session; whether it can
/// actually be written to *now* is the separate [`Writable`] axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TargetKind {
    /// A child process the producer owns (e.g. a `dot-agent-deck wrap` child).
    Process,
    /// A pseudo-terminal the daemon controls — the live, writable Claude
    /// Code / OpenCode / Pi pane case.
    Pty,
    /// A `tmux` pane/window.
    Tmux,
    /// An in-process SDK/agent handle.
    Sdk,
    /// No concrete handle — the session is known only from history/logs.
    ///
    /// Forward-compat catch-all (matches [`AgentType::None`]): a future/unknown
    /// `kind` on the wire deserializes here via `#[serde(other)]` instead of
    /// failing the whole `LiveTarget`/`AgentEvent` decode. Deserialize-only —
    /// `None` still serializes to `"none"`.
    #[serde(other)]
    None,
}

/// PRD #20 M3: whether the dashboard can deliver input to a session right now —
/// the `writable` half of a [`LiveTarget`] descriptor. Serializes kebab-case
/// (`live`, `history-only`, `none`).
///
/// A dashboard-visible session is not necessarily a live, writable target:
/// today's Claude/OpenCode/Pi panes are `Live` (a PTY the daemon drives), but a
/// wrapped Codex session surfaced via [`crate::wrap`] is `HistoryOnly` — the
/// user's keystrokes reach the child through the inherited terminal, not a
/// daemon-controlled handle, so the *dashboard* cannot inject live input. The UI
/// reads this to render non-`Live` sessions distinctly and to refuse (with
/// honest feedback) an attempt to type into a card that can't accept input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Writable {
    /// Input can be delivered to the running session now.
    Live,
    /// The session can only be resumed/replayed from history — no live write.
    HistoryOnly,
    /// Neither live write nor history resume — view-only.
    ///
    /// Forward-compat catch-all (matches [`AgentType::None`]): a future/unknown
    /// `writable` on the wire deserializes here via `#[serde(other)]` — the
    /// safe, non-writable outcome — instead of failing the decode.
    /// Deserialize-only; `None` still serializes to `"none"`.
    #[serde(other)]
    None,
}

/// PRD #20 M3: a per-session descriptor of whether/how a session can receive
/// input. Carried on [`AgentEvent::live_target`] (optional + additive) so an
/// adapter can declare that the session it surfaces is a live PTY target, a
/// history-only wrapper session, or view-only — and the UI never invites users
/// to type into a card that can't accept input.
///
/// See the "Liveness & Write Semantics" section of PRD #20: the `kind`
/// ([`TargetKind`]) names the concrete handle and `writable` ([`Writable`])
/// names what can be done with it now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveTarget {
    pub kind: TargetKind,
    pub writable: Writable,
}

/// PRD #201 M1.2 (test-plan row 3): map a lifecycle **state** string an agent's
/// extension reports via `dot-agent-deck agent-event --type <state>` to the
/// [`EventType`] that drives the target pane's card status. This is the single
/// production seam the CLI subcommand and the fast-tier status tests share.
///
/// The canonical `--type` vocabulary is three lifecycle states — `running`,
/// `waiting`, `finished` — plus, since issue #622, three detail reports that
/// give a card what every other native integration's card shows: `prompt` (a
/// submitted prompt, [`EventType::Thinking`] carrying `user_prompt`),
/// `tool-start` and `tool-end` ([`EventType::ToolStart`] / [`EventType::ToolEnd`]
/// carrying the tool name and detail). All six land on variants the
/// [`AgentEvent`] schema already has, so the wire is unchanged. Anything else
/// returns `None` so the subcommand can reject an unknown `--type` with a clear
/// non-zero error instead of silently emitting a wrong (or default) status.
/// The bundled Pi extension (`pi-extension/src/orchestrator.ts`,
/// `AGENT_EVENT_TYPES`) and the docs MUST use the same six strings.
pub fn agent_event_type_from_state(state: &str) -> Option<EventType> {
    match state {
        "running" => Some(EventType::Thinking),
        "waiting" => Some(EventType::WaitingForInput),
        "finished" => Some(EventType::Idle),
        "prompt" => Some(EventType::Thinking),
        "tool-start" => Some(EventType::ToolStart),
        "tool-end" => Some(EventType::ToolEnd),
        _ => None,
    }
}

/// Every `--type` [`agent_event_type_from_state`] accepts, in the order the
/// CLI's error message lists them.
pub const AGENT_EVENT_TYPES: [&str; 6] = [
    "running",
    "waiting",
    "finished",
    "prompt",
    "tool-start",
    "tool-end",
];

/// `AgentEvent.metadata` key carrying a human-friendly card title (PRD #127
/// finding #2). The daemon's live-surface path (`surface_spawned_pane`) sets
/// this to the schedule's task name so an ALREADY-ATTACHED TUI titles the
/// live card with the friendly name — matching what a disconnect/reconnect
/// already renders from the daemon registry's `display_name`. Real agent hooks
/// don't emit it; consumers treat its absence as "no friendly name known".
pub const DISPLAY_NAME_METADATA_KEY: &str = "display_name";

/// `AgentEvent.metadata` key carrying the daemon registry id of the agent a
/// card-surfacing `SessionStart` draws (issue #1507), so an already-attached
/// TUI can place the live card in creation order before the agent's first real
/// hook — and at all for a pane that never sends one (a shell, `cat`).
///
/// Not the SESSION's identity: the event's own `agent_id` stays `None` so the
/// agent's real `SessionStart` still supersedes the placeholder (see
/// `surface_spawned_pane`). PRD #1666 §2.8 adds one identity use: it names
/// the agent generation the start's [`SURFACED_INBOX_METADATA_KEY`] summary
/// belongs to, which becomes the pane's inbox owner; and PR #2660 fix30 a
/// second: a client matches a daemon label to the card by it
/// (`state::card_agent`). **Daemon-authoritative** since PR #2660 fix34: the
/// hook socket strips it, and the card-surface marker, from every producer
/// frame (`daemon::admit_producer_event`). Additive on the wire: an older daemon sends no key
/// and the card falls back to the pane-id order, and an older TUI ignores it.
pub const SURFACED_AGENT_ID_METADATA_KEY: &str = "surfaced_agent_id";

/// `AgentEvent.metadata` key carrying, as JSON, the inbox summary
/// ([`crate::inbox_hub::InboxSummary`]) of the agent a card-surfacing
/// `SessionStart` draws (PRD #1666 §2.8), the agent named by
/// [`SURFACED_AGENT_ID_METADATA_KEY`].
///
/// The daemon reads the summary and broadcasts the start under the inbox's
/// lock ([`crate::inbox_hub::InboxHub::with_summary`]), the lock every
/// [`BroadcastMsg::Inbox`] notice is sent under, so on the ordered event
/// stream the summary includes every notice for the pane before the start and
/// none after it. A client takes it as the pane's inbox at that point and
/// applies the later notices on top; notices for a pane it neither manages nor
/// has had such an account of are dropped. The notices the daemon raises while it spawns an
/// agent — a failed integration refresh among them — therefore reach the card
/// through this start, whether or not the agent ever sends a hook.
///
/// **Daemon-authoritative**: the hook socket strips it from every producer
/// frame (`daemon::admit_producer_event`), and a client reads it only from a
/// card-surfacing start. Additive on the wire: an older client ignores it.
pub const SURFACED_INBOX_METADATA_KEY: &str = "surfaced_inbox";

/// `AgentEvent.metadata` key carrying a DAEMON-AUTHORED report that an
/// automatic prompt delivery failed on this pane (issue #424).
///
/// Only [`crate::daemon`] sets it, on one synthetic [`EventType::Error`] event
/// bound to the pane's existing card; no agent ever emits it. Consumers that
/// don't know the key ignore it (the documented `metadata` contract), which is
/// why reporting this way needs no protocol change: the value rides the same
/// free-form map `DISPLAY_NAME_METADATA_KEY` and
/// [`SESSION_START_ORIGIN_METADATA_KEY`] already use.
///
/// The value is FIXED daemon text. Nothing a repository, a prompt or a role
/// controls is interpolated into it — the same rule that governed the in-pane
/// notice this replaced, kept because the text still reaches a human.
pub const DELIVERY_NOTICE_METADATA_KEY: &str = "delivery_notice";

/// Metadata key: the agent's own words for why its card is in Error or Needs
/// Input (PRD #211) — the error a failed turn reported, or what the agent is
/// waiting on when it raised no question the deck can read. Shown on the card
/// beside the status it explains ([`crate::state::SessionState::status_reason`]).
///
/// Set by the hook CLI from an Antigravity `Stop` that ended in an error, and
/// by the daemon from the agent's OSC 7501 status ([`crate::status_osc`]).
/// Agent-derived text: bounded and stripped of control characters where it is
/// produced and again where a card reads it. It rides the free-form `metadata`
/// map, so a consumer that does not know the key ignores it.
pub const STATUS_REASON_METADATA_KEY: &str = "status_reason";

/// `AgentEvent.metadata` key marking an event the DAEMON authored from the
/// status an agent writes to its terminal (OSC 7501, PRD #211,
/// [`crate::status_osc`]) rather than from one of the agent's hooks. Its one
/// effect is on `working`, a `Thinking` that moves only a card that is not
/// already busy and keeps the active tool ([`AgentEvent::is_status_signal`]).
/// Daemon-owned: the hook socket strips it from every producer frame.
pub const STATUS_SIGNAL_METADATA_KEY: &str = "status_signal";

/// The one [`STATUS_SIGNAL_METADATA_KEY`] value: the OSC 7501 reader.
pub const STATUS_SIGNAL_METADATA_VALUE: &str = "osc7501";

/// PRD #211 (audit, CWE-345/451): `AgentEvent.metadata` key carrying what an
/// Antigravity tool call acts on, exactly as `agy`'s `PreToolUse` gave it —
/// `run_command`'s `CommandLine` or `write_file`'s `Path` — unaltered, so the
/// daemon can bind an OSC 7501 permission prompt to the call it is for and
/// authorize from the original text rather than from the signal's cleaned
/// display copy ([`crate::question::antigravity_permission`]). Set by the
/// hook CLI only when it is at most [`TOOL_SUBJECT_MAX_BYTES`]; a longer one
/// is left out, and its prompt is answered at the keyboard. Additive like
/// [`SUBAGENT_ID_METADATA_KEY`]: an older daemon ignores it.
pub const TOOL_SUBJECT_METADATA_KEY: &str = "tool_subject";

/// The longest [`TOOL_SUBJECT_METADATA_KEY`] value the hook CLI sends.
pub const TOOL_SUBJECT_MAX_BYTES: usize = 4096;

/// `AgentEvent.metadata` key marking the `Idle` event the DAEMON authors when a
/// compaction that began at the agent's prompt ended with no report of its own
/// (issue #2937, `AppState::overdue_compactions`). It moves a `Compacting` card
/// to `Idle` and no other status ([`AgentEvent::is_compaction_end`]); a client
/// from before it reads a plain `Idle`. Daemon-owned: the hook loop strips it
/// from every producer frame, and [`AgentEvent::is_daemon_synthetic`] keys on
/// it.
pub const COMPACTION_ENDED_METADATA_KEY: &str = "compaction_ended";

/// The one [`COMPACTION_ENDED_METADATA_KEY`] value.
pub const COMPACTION_ENDED_METADATA_VALUE: &str = "1";

/// `AgentEvent.metadata` key marking the `Thinking` event the DAEMON authors
/// when a message it reported not delivered ([`DELIVERY_NOTICE_METADATA_KEY`])
/// was acknowledged after all (PRD #1666 long-turn delivery). It lifts the
/// card's not-delivered `Error` to `Thinking` — the agent has just taken the
/// message into its context — and moves no other status
/// ([`AgentEvent::is_delivery_notice_cleared`]). Daemon-owned: the hook loop
/// strips it from every producer frame, and [`AgentEvent::is_daemon_synthetic`]
/// keys on it.
pub const DELIVERY_NOTICE_CLEARED_METADATA_KEY: &str = "delivery_notice_cleared";

/// The one [`DELIVERY_NOTICE_CLEARED_METADATA_KEY`] value.
pub const DELIVERY_NOTICE_CLEARED_METADATA_VALUE: &str = "1";

/// `AgentEvent.metadata` key carrying a DAEMON-AUTHORED report that the pane
/// this event came from is an ORPHANED orchestration role pane (issue #770) —
/// a role pane the daemon spawned in a previous life, whose agent survived the
/// daemon restart that destroyed the in-memory role maps. Such a pane can no
/// longer delegate: [`crate::state::AppState::handle_delegate`] refuses it with
/// "the daemon holds no orchestration role for pane …". Every other signal
/// about it stays healthy — its hook events are still accepted and its card
/// still updates — so without this marker the failure surfaces only at the next
/// delegate, which for an orchestrator can be hours into a run.
///
/// Only [`crate::daemon`] sets it, in `ingest_event`, from
/// [`crate::state::AppState::is_orphaned_orchestration_pane`]. It is
/// **daemon-authoritative**: `ingest_event` REMOVES any incoming value before
/// deciding, so a hook payload cannot paint its own card orphaned (or, worse,
/// paint over a real one). The same-uid hook socket is unauthenticated, which
/// is the standing reason a producer-writable marker cannot be trusted — see
/// [`SESSION_START_ORIGIN_METADATA_KEY`].
///
/// Consumers that don't know the key ignore it (the documented `metadata`
/// contract), so this needs no protocol change: the value rides the same
/// free-form map [`DISPLAY_NAME_METADATA_KEY`] and
/// [`DELIVERY_NOTICE_METADATA_KEY`] already use.
pub const ORCHESTRATION_ORPHANED_METADATA_KEY: &str = "orchestration_orphaned";

/// The [`ORCHESTRATION_ORPHANED_METADATA_KEY`] value meaning "yes". The key's
/// presence is what carries the meaning; the value is fixed so the marker never
/// becomes a channel for text the daemon did not author.
pub const ORCHESTRATION_ORPHANED_METADATA_VALUE: &str = "1";

/// `AgentEvent.metadata` key marking a `SessionEnd` the DAEMON authored to say
/// "this pane's agent was stopped and the pane is gone" (PRD #1223).
///
/// The removal half of the live-surface broadcast. `StopAgent` removed an agent
/// from the registry and told only the client that sent it, so a TUI already
/// attached when the DESKTOP stopped an agent kept its card — and, for an
/// orchestration, its now-empty tab — indefinitely
/// (`newagent/visibility/003` / `004`). The daemon now announces every
/// successful `StopAgent` that gave the pane up
/// ([`crate::spawn::surface_attach_stopped_agent`]), and an attached TUI applies
/// the same cleanup a native close performs
/// ([`crate::state::AppState::apply_daemon_pane_closed`]).
///
/// **Daemon-authoritative**, like [`ORCHESTRATION_ORPHANED_METADATA_KEY`]: the
/// event is broadcast straight onto the fan-out and never ingested, and
/// `ingest_event` REMOVES the key from every inbound hook event, so a producer on
/// the unauthenticated same-uid hook socket cannot make a TUI drop a live pane.
///
/// Additive on the wire in both directions, so no
/// [`crate::daemon_protocol::PROTOCOL_VERSION`] bump: an older TUI reads it as
/// an ordinary `SessionEnd` for the pane's placeholder key, which restores the
/// same placeholder it removes (today's stale card, unchanged), and the desktop
/// reads any `SessionEnd` as "refetch the agent list now".
pub const DAEMON_PANE_CLOSED_METADATA_KEY: &str = "daemon_pane_closed";

/// `AgentEvent.metadata` key carrying the JSON of the
/// [`crate::pull_request_info::PullRequestInfo`] an [`EventType::PullRequest`]
/// reports (PRD #1401). Absent on that event means "no pull request".
///
/// **Daemon-authoritative**, like [`DAEMON_PANE_CLOSED_METADATA_KEY`]: the hook
/// socket removes it from every producer frame and drops a producer's
/// `pull_request` event outright, so a producer on the unauthenticated same-uid
/// socket cannot put a URL of its choosing behind a card's badge.
pub const PULL_REQUEST_METADATA_KEY: &str = "pull_request";

/// `AgentEvent.metadata` key carrying, in decimal, the revision of the pull
/// request an [`EventType::PullRequest`] reports — present on a report of none
/// too (PRD #1401). It orders the report against a `ListAgents` reply, see
/// [`crate::state::SessionState::pull_request_revision`]. Daemon-authoritative
/// like [`PULL_REQUEST_METADATA_KEY`], and removed from producer frames with it.
pub const PULL_REQUEST_REVISION_METADATA_KEY: &str = "pull_request_revision";

/// The [`DAEMON_PANE_CLOSED_METADATA_KEY`] value meaning "yes". Fixed for the
/// same reason as [`ORCHESTRATION_ORPHANED_METADATA_VALUE`].
pub const DAEMON_PANE_CLOSED_METADATA_VALUE: &str = "1";

/// `AgentEvent.metadata` key marking the DAEMON's report that a spawn's process
/// is gone, so the background work its card showed is over (issue #1678). It
/// rides a [`EventType::ShellIdle`] naming the departed agent, its card's
/// session key and its pane, stamped at the card's own last activity, carrying
/// the explicit-zero aggregate with the advanced revision and the Displaced
/// generation verdict ([`AgentEvent::is_background_retirement`]).
///
/// An attached client applies it to that agent's existing card on that pane
/// and to nothing else: it creates, adopts, retires and re-keys no card and
/// moves no status, so a successor on the same pane is out of its reach
/// (`crate::state::AppState::apply_background_retirement`).
///
/// **Daemon-authoritative**, like [`DAEMON_PANE_CLOSED_METADATA_KEY`]: the
/// event is broadcast straight onto the fan-out and never ingested, and
/// `ingest_event` removes the key from every inbound hook event. Additive on the
/// wire: an older client reads a plain `ShellIdle` stamped Displaced, which
/// v0.46.0's generation gate refuses before any status or card logic — read
/// from that release's source, not observed in a running released binary
/// (`status/background/015` models the gate).
pub const BACKGROUND_RETIRED_METADATA_KEY: &str = "background_retired";

/// The one [`BACKGROUND_RETIRED_METADATA_KEY`] value.
pub const BACKGROUND_RETIRED_METADATA_VALUE: &str = "spawn_exited";

/// `AgentEvent.metadata` key carrying the DAEMON's verdict that a hook event is
/// UNPROVEN (issues #601, #697): the hook-provenance gate admitted it for a pane
/// (or a paneless agent) this daemon never issued a hook capability token for,
/// so it comes from an agent this daemon did not spawn: an outside agent, or
/// one a previous daemon spawned that survived a restart.
///
/// An attached client reads it to file the event's card as an outside agent's
/// ([`crate::state::AppState::apply_event`]): such a card never makes its pane
/// one of the client's own (`managed_pane_ids`), and it counts against
/// [`crate::state::MAX_UNPROVEN_SESSIONS`]. On a pane the client registered
/// itself it is refused, except that a report also stamped
/// [`DAEMON_NO_LIVE_AGENT_METADATA_KEY`] or
/// [`ORCHESTRATION_ORPHANED_METADATA_KEY`] may update the bounded reporting
/// state (and, with the latter, the badge) of the restart survivor's own card
/// there, with no structural, per-pane or per-agent write.
///
/// **Daemon-authoritative**, like [`ORCHESTRATION_ORPHANED_METADATA_KEY`]:
/// `ingest_event` REMOVES any incoming value and sets it only from the gate's
/// own verdict.
///
/// Additive on the wire, so no [`crate::daemon_protocol::PROTOCOL_VERSION`]
/// bump: an older client ignores the key and files the card as it always did.
pub const UNPROVEN_METADATA_KEY: &str = "daemon_unproven";

/// `AgentEvent.metadata` key marking the DAEMON's announcement that it evicted
/// an unproven card to stay within [`crate::state::MAX_UNPROVEN_SESSIONS`]
/// (issue #697). Carried on a `SessionEnd` for the evicted session, so an
/// attached client that holds the card drops it too
/// ([`crate::state::AppState::apply_event`]).
///
/// **Daemon-authoritative**: `ingest_event` REMOVES any incoming value, and the
/// daemon broadcasts the announcement directly rather than ingesting it.
///
/// Additive on the wire: an older client reads it as an ordinary `SessionEnd`
/// for the evicted session. That removes the same card, but an older client
/// registered the outside pane as its own when the card was drawn, so it then
/// restores an empty placeholder card for that pane as it does for any ended
/// session.
pub const UNPROVEN_EVICTED_METADATA_KEY: &str = "daemon_unproven_evicted";

/// `AgentEvent.metadata` key carrying the DAEMON's verdict, on an UNPROVEN
/// report naming a pane, that it holds no live agent on that pane (issue #318,
/// round 3). Decided under the daemon's state lock, at the same point as
/// [`ORCHESTRATION_ORPHANED_METADATA_KEY`], whose "no live agent" half it is
/// without the role-pane half.
///
/// It is what lets a client that stayed attached across a daemon restart keep
/// a PLAIN pane's restart survivor reporting: the new daemon never issued that
/// pane a token, so its reports arrive unproven, and a client refuses an
/// unproven report on a pane it registered. A report carrying this marker may
/// update the bounded reporting state of the ONE card the client holds on that
/// pane, and only when it names that card's agent
/// ([`crate::state::AppState::apply_event`]); it confers nothing else, and the
/// orphan badge still needs [`ORCHESTRATION_ORPHANED_METADATA_KEY`].
///
/// **Daemon-authoritative**, like [`ORCHESTRATION_ORPHANED_METADATA_KEY`]:
/// `ingest_event` REMOVES any incoming value and sets it only on a report it
/// also marks [`UNPROVEN_METADATA_KEY`].
///
/// Additive on the wire, so no [`crate::daemon_protocol::PROTOCOL_VERSION`]
/// bump: an older client ignores the key.
pub const DAEMON_NO_LIVE_AGENT_METADATA_KEY: &str = "daemon_no_live_agent";

/// `AgentEvent.metadata` key carrying the agent the DAEMON's hook provenance
/// gate attested a frame to — the spawn its hook capability token was minted
/// for (issue #318, Greptile on PR #1559).
///
/// The daemon re-checks, under its state lock, that a frame naming no agent
/// still comes from its pane's current generation, but a respawn is not
/// ordered against that check, so a successor can claim the pane between the
/// check and the broadcast. An attached client has no registry to judge the
/// frame by, and would land it on the pane's card, which may by then be the
/// successor's. With this marker it refuses a frame that names no agent when
/// the card it would land on carries a different agent id
/// ([`crate::state::AppState::apply_event`]); the frame's own absent
/// `agent_id` is left as it is, so the rules for untagged status are
/// unchanged.
///
/// **Daemon-authoritative**, like [`ORCHESTRATION_ORPHANED_METADATA_KEY`]:
/// `ingest_event` REMOVES any incoming value and sets it only from the gate's
/// own verdict.
///
/// Additive on the wire, so no [`crate::daemon_protocol::PROTOCOL_VERSION`]
/// bump: an older client ignores the key, and a frame an older daemon relays
/// carries none, which a client reads as it did before this key existed.
pub const ATTESTED_OWNER_METADATA_KEY: &str = "daemon_attested_owner";

/// The value of [`UNPROVEN_METADATA_KEY`], [`UNPROVEN_EVICTED_METADATA_KEY`]
/// and [`DAEMON_NO_LIVE_AGENT_METADATA_KEY`] meaning "yes".
pub const UNPROVEN_METADATA_VALUE: &str = "1";

/// `AgentEvent.metadata` key carrying the DAEMON's verdict on which generation
/// of its pane a frame comes from (issue #320) — see [`GenerationVerdict`].
///
/// The daemon's `AgentPtyRegistry` knows each pane's current generation: the
/// spawn reserving it, else the record no successor has taken it from. An
/// attached TUI has no registry, so before this it ordered a takeover by the
/// only evidence a frame carries — its type and its PRODUCER-supplied
/// timestamp — and a late `SessionStart`, or a late frame stamped newer, from
/// the OUTGOING generation retired the live card. The daemon now asks its
/// registry in `ingest_event` and stamps the answer here, before the fan-out,
/// so both sides order generations by the registry and neither by a clock.
///
/// **Daemon-authoritative**, like [`ORCHESTRATION_ORPHANED_METADATA_KEY`]:
/// `ingest_event` REMOVES any incoming value before deciding. Absent when the
/// frame names no pane or no agent id, when the registry holds no generation
/// for the pane or has never published the frame's agent on it, and when it
/// cannot answer — and absent on every frame an OLDER daemon relays, which a
/// consumer reads exactly as it did before this key existed.
///
/// Additive on the wire in both directions, so no
/// [`crate::daemon_protocol::PROTOCOL_VERSION`] bump: an older TUI ignores the
/// key and keeps the timestamp rule it always had.
pub const PANE_GENERATION_METADATA_KEY: &str = "pane_generation";

/// The [`PANE_GENERATION_METADATA_KEY`] value for [`GenerationVerdict::Current`].
pub const PANE_GENERATION_CURRENT: &str = "current";

/// The [`PANE_GENERATION_METADATA_KEY`] value for [`GenerationVerdict::Displaced`].
pub const PANE_GENERATION_DISPLACED: &str = "displaced";

/// Issue #320: the daemon registry's answer to "is the generation this frame
/// names its pane's CURRENT one?", for a frame naming both a pane and an agent
/// id on a pane the registry holds a generation for. See
/// [`PANE_GENERATION_METADATA_KEY`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenerationVerdict {
    /// The frame's agent id is the pane's current generation.
    Current,
    /// The frame's agent id is a generation the registry itself published on
    /// this pane earlier, and a different one is current now: it has been
    /// replaced. An id the registry never published on the pane gets no
    /// verdict at all rather than this one.
    Displaced,
}

impl GenerationVerdict {
    /// The fixed metadata value for this verdict.
    pub fn metadata_value(self) -> &'static str {
        match self {
            GenerationVerdict::Current => PANE_GENERATION_CURRENT,
            GenerationVerdict::Displaced => PANE_GENERATION_DISPLACED,
        }
    }
}

/// `AgentEvent.metadata` key declaring WHERE a `SessionStart` came from (PRD
/// #225 M3). The wrapper adapter is the only INTENDED producer, with one of the
/// three values [`WRAPPER_FORK_SESSION_START_ORIGIN`] /
/// [`WRAPPER_INTERFACE_READY_SESSION_START_ORIGIN`] /
/// [`WRAPPER_INTERFACE_SETTLED_SESSION_START_ORIGIN`]; every other producer omits
/// it, and consumers read an absent key as "this `SessionStart` came from an
/// initialized session".
///
/// "Intended" is not "enforced". `metadata` is a free-form, unvalidated map on an
/// unauthenticated socket, so any same-uid process can write any of these values
/// (issue #243 audit F1, reproduced). Anything a consumer GRANTS on the strength
/// of a value here has to establish provenance for itself — see
/// [`WRAPPER_INTERFACE_READY_SESSION_START_ORIGIN`].
///
/// Additive on the wire in both directions: an OLD wrapper emits no key (or only
/// the fork one) and a new daemon treats its events exactly as it does today; a
/// NEW wrapper's key is ignored by an old daemon. The KEY is therefore not a
/// [`crate::daemon_protocol::PROTOCOL_VERSION`] bump — but issue #243's second
/// value is a semantic change behind that stable wire, because a wrapper now
/// emits TWO `SessionStart` events where it emitted one. See
/// `changelog.d/243.breaking.md`.
pub const SESSION_START_ORIGIN_METADATA_KEY: &str = "session_start_origin";

/// Issue #2495: the conversation id the agent itself resumes by, for an agent
/// whose event `session_id` is not that id. Pi's events are keyed on
/// `<pane>-session` (`crate::hook::build_agent_event_cli`), and the deck's
/// OpenCode plugin files every later session in a folder under the folder's
/// first one, so neither `session_id` names the conversation to resume. The
/// Pi extension sends Pi's own session id with `agent-event --agent-session`,
/// and the OpenCode plugins send the root session's raw id as the payload's
/// `agent_session`; [`agent_session`] reads it back.
///
/// The daemon records it, not `session_id`, as the attempt's session for
/// those two agents (`crate::work_tracking::conversation_of`). It is held to
/// the same provenance as the event's `session_id`: only an attested report
/// of the pane's own agent is recorded. Additive: an older daemon ignores the
/// key, and a report without it records no session for Pi or OpenCode.
pub const AGENT_SESSION_METADATA_KEY: &str = "agent_session";

/// The longest [`AGENT_SESSION_METADATA_KEY`] value the deck accepts.
pub const MAX_AGENT_SESSION_BYTES: usize = 128;

/// `id` as an [`AGENT_SESSION_METADATA_KEY`] value, or `None` when it is
/// empty, longer than [`MAX_AGENT_SESSION_BYTES`], or holds anything but
/// ASCII letters, digits, `-` and `_` (the ids Pi and OpenCode report, and
/// nothing a shell or a terminal reads specially).
pub fn plausible_agent_session(id: &str) -> Option<&str> {
    (!id.is_empty()
        && id.len() <= MAX_AGENT_SESSION_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    .then_some(id)
}

/// The conversation id `event` carries under [`AGENT_SESSION_METADATA_KEY`],
/// when it is a plausible one ([`plausible_agent_session`]).
pub fn agent_session(event: &AgentEvent) -> Option<&str> {
    event
        .metadata
        .get(AGENT_SESSION_METADATA_KEY)
        .and_then(|id| plausible_agent_session(id))
}

/// The [`SESSION_START_ORIGIN_METADATA_KEY`] value meaning "this `SessionStart`
/// was emitted by `dot-agent-deck wrap` right after `fork`/`exec`, purely to
/// surface the dashboard card for a slow-booting agent" (PRD #225 M3). It does
/// NOT mean the wrapped agent can accept input yet — for Codex the real TUI is
/// still seconds away — so a reader must not treat it as proof of
/// interactivity for an agent that will emit a genuine native `SessionStart`
/// later.
pub const WRAPPER_FORK_SESSION_START_ORIGIN: &str = "wrapper_fork";

/// The [`SESSION_START_ORIGIN_METADATA_KEY`] value meaning "the DAEMON authored
/// this `SessionStart` to draw a spawned pane's card, and no producer has spoken
/// for this pane yet" (issue #684).
///
/// [`crate::spawn`]'s `surface_spawned_pane` broadcasts such an event straight
/// onto the client fan-out so a spawned pane gets a card immediately instead of
/// at its first real hook. It never passes through `daemon::ingest_event`, so the
/// daemon's own `AppState` never applies it — only attached TUIs do. That is why
/// the defect below appears in no daemon log.
///
/// It is a statement ABOUT a pane, not a producer speaking FOR one: its
/// `session_id` IS the pane id and it carries no `agent_id`. Without this marker
/// [`crate::state::AppState::apply_event`] read it as a conversation announcing
/// itself, so a TUI-owned prompt bound the pane id as its generation and the
/// agent's genuine `SessionStart` then read as a rollover — abandoning the prompt
/// with "the agent's conversation changed" (`prompt/pane-input/033`).
///
/// MARKED rather than inferred from its shape. `session_id == pane_id` with no
/// `agent_id` also describes a legacy untagged hook, and the permissive
/// both-absent branch of `apply_event`'s reuse guard exists precisely to keep
/// serving those — so inferring provenance from the shape would have taken the
/// generation away from real conversations too. The hook socket strips this
/// value, and the [`SURFACED_AGENT_ID_METADATA_KEY`] beside it, from every
/// producer frame (PR #2660 fix34, `daemon::admit_producer_event`): the agent
/// id a marked start names decides which agent's labels reach the card. The
/// key's wrapper values stay producer-writable.
pub const CARD_SURFACE_SESSION_START_ORIGIN: &str = "daemon_card_surface";

/// The [`SESSION_START_ORIGIN_METADATA_KEY`] value meaning "`dot-agent-deck wrap`
/// watched the wrapped child take the inner PTY OUT OF COOKED MODE" (issue #243).
///
/// It is the wrapper's pre-prompt signal for an agent such as Codex, whose own
/// native `SessionStart` arrives only when its first turn starts. The daemon
/// reads it, and [`WRAPPER_INTERFACE_SETTLED_SESSION_START_ORIGIN`] the same
/// way, as a wrapper-authored `SessionStart`: its `Idle` stands in for the
/// agent's own until the agent's hooks report, which is what lets the doorbell
/// ring for a wrapped Codex before its first prompt
/// ([`crate::state::AppState::agent_doorbell_idle`]). The fork-time
/// [`WRAPPER_FORK_SESSION_START_ORIGIN`] does not, because it is sent before
/// the agent has drawn anything.
///
/// **One fact, not two.** The wrapper observes the child two ways
/// (`InterfaceWatch` in [`crate::wrap`]) and labels them with different values,
/// because they are not equally strong. This value is fact 1 — the child
/// cleared `ICANON`/`ECHO`, a genuine observation that the child consumes
/// keystrokes rather than echoing them. Fact 2 — output went quiet for a while
/// — carries [`WRAPPER_INTERFACE_SETTLED_SESSION_START_ORIGIN`]; see that
/// constant for why it is the weaker one.
///
/// **What this fact does NOT establish: that the child will accept a submit.**
/// A full-screen TUI enables raw mode at INIT, before it paints: real codex-cli
/// 0.149.0 does it 85 ms after a direct exec. Raw mode is NECESSARY for
/// input-readiness and not SUFFICIENT — it says the AGENT owns the terminal,
/// not that the composer is listening — which is why, until Codex's own hooks
/// report, the doorbell's writer also waits for Codex's composer before it
/// types (PRD #1666 S7).
///
/// It is still WRAPPER PROVENANCE rather than an agent conversation: the session
/// id on it is the wrapper's own, not the agent's, so it must never bind a
/// pane's generation or move a pane's hook session. That is what
/// [`AgentEvent::is_wrapper_session_start`] separates from
/// [`AgentEvent::is_wrapper_fork_session_start`], which stays fork-only so the
/// doorbell can still tell the wrapper's fork-time start apart.
///
/// **What carrying this value does NOT establish: that a wrapper wrote it.**
/// `dot-agent-deck hook` refuses to forward it (`crate::hook` narrows that
/// forwarding to the fork value alone), and that narrowing is worth keeping — but
/// it is not the trust boundary, because the daemon's hook socket ALSO accepts a
/// raw [`AgentEvent`] JSON line whose `metadata` map is free-form and
/// unvalidated. Any same-uid process can therefore post an event carrying this
/// value; it was reproduced during issue #243's audit from a bare `python3` with
/// no deck environment at all. What a forgery can buy is bounded by what the
/// daemon grants this value, and today that is nothing an unmarked event does
/// not already buy: a wrapper-authored start LOSES generation standing, and its
/// `Idle` counts for the doorbell only while the agent's own hooks have not
/// reported, which an unmarked `Idle` would count for anyway. Do not add a
/// privilege keyed on this value without first establishing, at the site that
/// acts on it, that this daemon spawned the named agent as a Wrapper-strategy
/// agent — from the launch type the registry froze at spawn
/// (`crate::agent_pty::RunningAgent::spawn_agent_type`), which no hook path can
/// write.
pub const WRAPPER_INTERFACE_READY_SESSION_START_ORIGIN: &str = "wrapper_interface_ready";

/// The [`SESSION_START_ORIGIN_METADATA_KEY`] value meaning "`dot-agent-deck wrap`
/// saw the wrapped child's output SETTLE" — it wrote something and then went
/// quiet for `INTERFACE_SETTLE_WINDOW` (750 ms; `crate::wrap`) (issue #243).
///
/// The weaker of the wrapper's two interface facts, and split out from
/// [`WRAPPER_INTERFACE_READY_SESSION_START_ORIGIN`] because settling is a GUESS
/// where raw-input mode is an observation. Silence means "stopped producing
/// output"; whether the thing that stopped is an interface waiting at its prompt
/// or a LAUNCHER stalled part-way through its own boot is precisely what it
/// cannot tell you. The production launch shape is `devbox run codex-big`, which
/// prints one banner line at ~0.1 s and then computes its shellenv in SILENCE for
/// a measured 2750–4132 ms before `codex` is exec'd at all — so it satisfies this
/// fact while the pty is still in cooked mode, which is PRD #225 Defect 1
/// exactly.
///
/// The daemon reads both interface values the same way today (see
/// [`WRAPPER_INTERFACE_READY_SESSION_START_ORIGIN`]), so the split is kept for
/// what it records: which fact the wrapper actually saw, in the event and in
/// the wrapper's log line. Anything that would grant more to an interface
/// start must key on the strong value, never on this one.
///
/// Everything said about provenance on
/// [`WRAPPER_INTERFACE_READY_SESSION_START_ORIGIN`] applies to this value too.
pub const WRAPPER_INTERFACE_SETTLED_SESSION_START_ORIGIN: &str = "wrapper_interface_settled";

/// `AgentEvent.metadata` key declaring that a `SessionStart` originated from
/// the user running `/clear`. Claude Code's native `SessionStart` hook
/// carries a `source` field with one of `"startup"`/`"resume"`/`"compact"`/
/// `"clear"`; `crate::hook::build_event_typed` forwards only the `"clear"`
/// case, under this key, mirroring the existing narrow-forwarding pattern
/// [`SESSION_START_ORIGIN_METADATA_KEY`] already uses — one specific key,
/// one specific value, only on `SessionStart`, not a general `metadata`
/// passthrough (issue #243's forged-`SessionStart` audit is why that
/// distinction matters).
///
/// Deliberately distinct from [`SESSION_START_ORIGIN_METADATA_KEY`], which is
/// an unrelated concern (wrapper-fork boot provenance) — the two must never be
/// conflated.
///
/// Additive on the wire in both directions, same as
/// [`SESSION_START_ORIGIN_METADATA_KEY`]: an old Claude Code build (or a hook
/// payload with no `source` field) omits the key and a new daemon reads
/// `None`; the key rides the existing free-form `metadata` map, so no
/// [`crate::daemon_protocol::PROTOCOL_VERSION`] bump is needed.
pub const CLEAR_SESSION_START_METADATA_KEY: &str = "session_start_source";

/// The [`CLEAR_SESSION_START_METADATA_KEY`] value meaning "this `SessionStart`
/// was caused by the user running `/clear`".
pub const CLEAR_SESSION_START_METADATA_VALUE: &str = "clear";

/// PRD #1790 PR C: `AgentEvent.metadata` key marking a Claude Code
/// `SessionEnd` that ended a conversation the same process goes on from —
/// Claude Code's `reason: "clear"` — so the daemon does not read it as the
/// agent's exit ([`crate::launch_mark::LaunchBoundary`]). Carries
/// [`CLEAR_SESSION_START_METADATA_VALUE`] and nothing else, on `SessionEnd`
/// only; every other `reason` stays dropped. Additive, like
/// [`CLEAR_SESSION_START_METADATA_KEY`]: an older hook CLI omits it and the
/// daemon reads the end as an exit.
pub const CLEAR_SESSION_END_METADATA_KEY: &str = "session_end_reason";

/// PRD #1666 part 3, round 5-wake (plan rev 2 §6): on the wrapper's final
/// event, its Idle or Error at its child's exit, how the wrapped command
/// ended: its exit code (`"0"`, `"2"`), `"signal:<n>"` for a signal, or
/// `"unknown"` when the wait failed. Additive metadata, ignored by a daemon
/// that does not read it.
pub const WRAPPER_CHILD_EXIT_METADATA_KEY: &str = "wrapper_child_exit";

/// Issue #714: `AgentEvent.metadata` key `dot-agent-deck wrap` stamps on every
/// event its stdout line classifier emits (value
/// [`WRAPPER_OUTPUT_CLASSIFIED_METADATA_VALUE`]).
///
/// That classifier reads EVERY non-blank line as `Working` (→ `Thinking`),
/// including Codex's own rendering of a provider's quota error and its idle
/// redraws, so an event it emits proves the child printed something, not that it
/// did any work. A `Blocked` card must not be cleared by it: without the mark,
/// [`crate::quota_block::is_work_evidence`] would count those events and lift a
/// rollout-reported Codex block the moment Codex drew the error. Marked rather
/// than inferred so nothing else about those events changes. Forging the key can
/// only make an event count for LESS as work evidence — it can keep a `Blocked`
/// card blocked until the agent's next genuine work hook — so it is not, and
/// must not be treated as, an authentication marker.
pub const WRAPPER_OUTPUT_CLASSIFIED_METADATA_KEY: &str = "wrapper_output_classified";

/// The [`WRAPPER_OUTPUT_CLASSIFIED_METADATA_KEY`] value.
pub const WRAPPER_OUTPUT_CLASSIFIED_METADATA_VALUE: &str = "1";

/// Issue #559: `AgentEvent.metadata` key `dot-agent-deck wrap` stamps on EVERY
/// event it emits — the fork-time and interface `SessionStart`s, each classified
/// line, the exit-time `Idle`/`Error` — when it knows the wrapped agent's own
/// submitted-prompt channel is not wired (value
/// [`WRAPPER_PROMPT_REPORTS_UNAVAILABLE_METADATA_VALUE`]).
///
/// The wrapper never reports a submitted prompt itself: its emitter hardcodes
/// `user_prompt: None`. A wrapped Codex pane's prompt reports come from Codex's
/// NATIVE `UserPromptSubmit` hook, which runs only once the wrapper has recorded
/// trust for it and while the user has not switched it off in Codex's `/hooks`
/// browser (`crate::wrap`'s `codex_spawn_prep`). That step is best-effort,
/// and it fails on an ordinary launcher configuration — `codex` reachable only
/// inside `devbox run codex-big`, so the wrapper's own `codex app-server` is
/// `NotFound`. Nothing will then announce a turn, so the deck reads the
/// wrapper's classified output as the pane's status (issue #1493). The wrapper
/// also declares it when the wrapped command can set its own `CODEX_HOME` or
/// working directory (issue #1703), since the trust it recorded is then for a
/// home or directory Codex may not use.
///
/// Read by [`AgentEvent::declares_prompt_reports_unavailable`]. Any value
/// counts. It is not, and must not be treated as, an authentication marker: its
/// ABSENCE proves nothing.
pub const WRAPPER_PROMPT_REPORTS_UNAVAILABLE_METADATA_KEY: &str =
    "wrapper_prompt_reports_unavailable";

/// The [`WRAPPER_PROMPT_REPORTS_UNAVAILABLE_METADATA_KEY`] value the wrapper
/// writes. Readers accept any value; see the key's docs.
pub const WRAPPER_PROMPT_REPORTS_UNAVAILABLE_METADATA_VALUE: &str = "1";

/// Issue #1354: the [`AgentEvent::metadata`] key naming the SUBAGENT an event
/// came from, when the agent's hook payload says it came from one.
///
/// Claude Code stamps an `agent_id` on its hook input "only when the hook
/// fires from within a subagent … Absent for the main thread, even in --agent
/// sessions" (the schema description in 2.1.283), and Codex does the same for
/// a thread-spawned subagent (`thread_spawn_subagent_hook_context` in
/// `codex-rs/core/src/hook_runtime.rs`). Both keep the PARENT's `session_id`
/// on those hooks, so without this key a subagent's tool call is
/// indistinguishable from the main thread's and drives the one card both
/// share — which is how a background agent's `PreToolUse` after the turn's
/// `Stop` left a card on Working for fifteen hours. See the `ToolStart` arm of
/// `crate::state::AppState::apply_event` for what the key changes.
///
/// A distinct name, not `agent_id`, because [`AgentEvent::agent_id`] already
/// means something else entirely: the deck's own id for the spawned agent
/// process (`DOT_AGENT_DECK_AGENT_ID`).
///
/// Additive on the wire in both directions, like
/// [`CLEAR_SESSION_START_METADATA_KEY`]: it rides the free-form `metadata`
/// map, an older daemon ignores it (and keeps today's behaviour), and an older
/// hook CLI never sets it, so no
/// [`crate::daemon_protocol::PROTOCOL_VERSION`] bump is needed. Nor is it a
/// privilege: an event carrying it is kept from moving a card's status, with
/// two exceptions that grant nothing a plain event lacks — a `SubagentStop`
/// ends a `WaitingForInput` that only subagents of the same id raised (issue
/// #1364, [`crate::state::SubagentWait`]), which a plain `Idle` would end too,
/// and so does that subagent's answered permission prompt (issue #1678,
/// [`AgentEvent::is_subagent_permission_reply`]), which a plain `Thinking`
/// would end too.
pub const SUBAGENT_ID_METADATA_KEY: &str = "subagent_id";

/// Issue #2542: `AgentEvent.metadata` key marking a `Thinking` that opens a
/// turn the agent's harness started by itself — OpenCode 2.x starting a turn
/// to report a background command that finished — when the turn carries no
/// prompt that says so. Claude Code's own such turns are recognised by their
/// `<task-notification>` prompt instead
/// ([`crate::injected_prompt::opens_harness_turn`] reads both).
///
/// Set by the hook CLI from the deck's OpenCode plugin's `turn_origin`
/// (`crate::opencode_manage`): the plugin marks the busy report of a turn every
/// inbox item of which OpenCode queued as `synthetic`. Additive like
/// [`SUBAGENT_ID_METADATA_KEY`]: an older daemon ignores it and reads the turn
/// as a new one, today's behaviour, and an older hook CLI never sets it, so no
/// [`crate::daemon_protocol::PROTOCOL_VERSION`] bump is needed. Nor is it a
/// privilege: its one effect is that the turn continues the chain of turns
/// before it, which a producer can already claim with a `<task-notification>`
/// prompt.
pub const HARNESS_TURN_METADATA_KEY: &str = "harness_turn";

/// The one [`HARNESS_TURN_METADATA_KEY`] value the hook CLI sets: OpenCode's
/// `synthetic` inbox items.
pub const HARNESS_TURN_OPENCODE_SYNTHETIC: &str = "opencode_synthetic";

/// Issue #2888: `AgentEvent.metadata` key marking a `Thinking` that opens a
/// turn the agent took a deck message into, on an agent whose turn can open
/// with an event that carries no prompt for the daemon to label: OpenCode
/// 2.x's busy status (its prompt, which comes first, is labelled since issue
/// #2893). Claude Code's such turns open with a prompt the daemon labels itself
/// ([`crate::inbox_prompt::is_deck_message`];
/// [`crate::injected_prompt::opens_deck_message_turn`] reads both).
///
/// Set by the hook CLI from the deck's OpenCode plugin's `turn_origin: "deck"`
/// (`crate::opencode_manage`): the plugin marks a prompt that carries a deck
/// message's framed block, which OpenCode 2.x reports before the turn's busy
/// status, and the busy status of a turn whose queue holds a deck message and
/// otherwise only OpenCode's own `synthetic` items. Additive, and no
/// privilege, for the reasons [`HARNESS_TURN_METADATA_KEY`] gives: an older
/// daemon ignores it and reads the turn as a new one, and its one effect is
/// that the turn continues the chain of turns before it. It labels nothing:
/// a card's `✉` label comes from the daemon, never from this mark.
pub const DECK_TURN_METADATA_KEY: &str = "deck_turn";

/// The one [`DECK_TURN_METADATA_KEY`] value the hook CLI sets: a deck message
/// OpenCode queued.
pub const DECK_TURN_OPENCODE_QUEUED: &str = "opencode_deck_message";

/// Issue #2846: `AgentEvent.metadata` key on a Claude Code `Stop`: the prompts
/// the agent has scheduled for itself (`ScheduleWakeup`, `CronCreate`), as
/// comma-separated [`crate::injected_prompt::scheduled_prompt_key`]s. Claude
/// Code opens a turn with such a prompt through the same hook a typed one uses,
/// with nothing saying so, and the keys are how the daemon recognises it.
///
/// Set by the hook CLI and read by the daemon's background record. Additive
/// like [`HARNESS_TURN_METADATA_KEY`], and no privilege for the same reason: an
/// older daemon ignores it and an older hook CLI never sets it, and both read
/// the turn as a new one, the behaviour before this key.
pub const SCHEDULED_PROMPTS_METADATA_KEY: &str = "scheduled_prompts";

/// Issue #2846: `AgentEvent.metadata` key on a Claude Code `UserPromptSubmit`:
/// the [`crate::injected_prompt::submitted_prompt_key`] of the whole prompt, to
/// compare with [`SCHEDULED_PROMPTS_METADATA_KEY`]'s. `user_prompt` cannot
/// serve, because it holds only the prompt's start. Additive in the same way.
pub const PROMPT_KEY_METADATA_KEY: &str = "prompt_key";

/// PRD #1631: the question an event raises, as a JSON-encoded
/// [`crate::question::PendingQuestion`] riding the free-form `metadata` map.
///
/// A metadata key rather than a new [`AgentEvent`] field, deliberately: the
/// map is already on every producer's wire and every reader's decode, so the
/// question moves no wire at all — an older daemon or TUI ignores an unknown
/// key — and the dozens of places that build an `AgentEvent` stay as they are.
/// Every reader decodes it through [`AgentEvent::question`], which sanitizes
/// it ([`crate::question::PendingQuestion::sanitized`]); the daemon also
/// rewrites it sanitized, or drops it, on arrival.
pub const QUESTION_METADATA_KEY: &str = "pending_question";

/// PRD #1631 (PR #1698 review): a fingerprint of a tool call's `tool_input`
/// ([`tool_input_digest`]), stamped by the Claude-shaped hook on a `PreToolUse`
/// (`ToolStart`) and a `PermissionRequest`. Claude Code's and Codex's
/// `PermissionRequest` payloads carry no `tool_use_id`, but the call's own
/// `PreToolUse` does, and carries the same input, so the state ties a question
/// to the one call in flight whose input it was raised for
/// ([`crate::state`]'s `question_call`). Additive like
/// [`SUBAGENT_ID_METADATA_KEY`]: an older daemon ignores it, an older hook
/// never sets it, and a question left untied clears by tool name as before.
pub const TOOL_INPUT_DIGEST_METADATA_KEY: &str = "tool_input_digest";

/// PRD #1631 (PR #1698 review): the [`TOOL_INPUT_DIGEST_METADATA_KEY`] value
/// for `input` — SHA-256, in hex, of its JSON. `serde_json` keeps an object's
/// keys sorted in this build (no `preserve_order`), so the same input digests
/// alike whatever order the producer wrote its keys in.
pub fn tool_input_digest(input: &serde_json::Value) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(input.to_string().as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// PRD #1631: the id of a question the AGENT reports answered — OpenCode's
/// `permission.replied` / `question.replied` / `question.rejected` name their
/// request id here. An event carrying it clears that question if it is the
/// pending one. It can only take a question away, never raise one, so a forged
/// value costs nothing a plain `Idle` would not.
pub const QUESTION_RESOLVED_METADATA_KEY: &str = "question_resolved_id";

/// The value of [`QUESTION_RELEASED_BY_DECK_METADATA_KEY`] — only the key is
/// read.
pub const QUESTION_RELEASED_BY_DECK_METADATA_VALUE: &str = "1";

/// PRD #1631: the daemon's marker on the event it ingests when a held
/// question's producer stopped waiting without an answer (Claude Code kills its
/// hook on a keyboard No or Esc [observed]). The event is an
/// [`EventType::Unknown`] carrying [`QUESTION_RESOLVED_METADATA_KEY`], so a
/// reader that knows the key drops the question and every reader leaves the
/// status alone — an older client decodes `unknown` as the no-op it has always
/// been. The daemon's alone: stripped from every producer frame, and
/// [`AgentEvent::is_daemon_synthetic`] counts it.
pub const QUESTION_RELEASED_BY_DECK_METADATA_KEY: &str = "question_released_by_deck";

/// Issue #1981 M8 (PR #2010 review): when the daemon received a producer's
/// event, in Unix nanoseconds, set on every event admitted from a producer
/// (`crate::daemon::admit_producer_event`) over any copy the producer sent.
/// The daemon's alone: an event the daemon builds itself never carries it,
/// which is how telemetry tells an agent's hook from the daemon's own events
/// when it counts hook latency. Nothing outside telemetry reads it.
pub const RECEIVED_BY_DECK_AT_METADATA_KEY: &str = "received_by_deck_at_ns";

/// Issue #2347: on the `Thinking` Claude Code's prompt hook reports in a deck
/// pane, a nonce naming that one prompt. Claude can still drop the prompt
/// after the hook reported it (another `UserPromptSubmit` hook blocks it),
/// and then runs no turn and fires no `Stop`; the transcript witness
/// ([`crate::inbox_witness`]) reports that with
/// [`PROMPT_NOT_TAKEN_METADATA_KEY`] and the same nonce.
pub const PROMPT_TURN_METADATA_KEY: &str = "prompt_turn";

/// Issue #2347: on an `Idle` the transcript witness sends, the nonce of the
/// prompt Claude Code dropped ([`PROMPT_TURN_METADATA_KEY`]). The daemon
/// applies it only while the turn that prompt's `Thinking` started is still
/// the pane's latest news, and drops it otherwise
/// (`crate::state::AppState::admit_prompt_not_taken`).
pub const PROMPT_NOT_TAKEN_METADATA_KEY: &str = "prompt_not_taken";

/// Issue #2347: the version of the guarded [`PROMPT_NOT_TAKEN_METADATA_KEY`]
/// report a daemon advertises in [`InboxWaitReply::prompt_not_taken`].
pub const PROMPT_NOT_TAKEN_REPORTS: u32 = 1;

/// Issue #2944: on an `Idle`, that the turn ended because the person
/// interrupted it rather than by itself. Sent by the hook CLI where the agent
/// says so (Codex's `Interrupt` hook, OpenCode's aborted message, Pi's aborted
/// reply), and by the daemon where it read the interrupt in the agent's
/// session log. The deck then holds the agent's waiting messages back for a
/// while (`crate::inbox_hub::InboxHub::note_interrupt`).
pub const TURN_INTERRUPTED_METADATA_KEY: &str = "turn_interrupted";

/// The value of [`TURN_INTERRUPTED_METADATA_KEY`]; only the key is read.
pub const TURN_INTERRUPTED_METADATA_VALUE: &str = "1";

/// Where a permission prompt stands, on the events the OpenCode hook builds
/// from one: `pending` on the ask, [`PERMISSION_STATE_REPLIED`] on the answer.
/// PRD #1631: a question form's answer or dismissal is marked replied too.
pub const PERMISSION_STATE_METADATA_KEY: &str = "permission_state";

/// [`PERMISSION_STATE_METADATA_KEY`]'s value on an answered permission prompt
/// or question form.
pub const PERMISSION_STATE_REPLIED: &str = "replied";

/// PRD #20 M1: current schema version of the [`AgentEvent`] JSON wire shape.
///
/// This versions the **payload shape of a single `AgentEvent` record** — the
/// stable public JSON schema documented on [`AgentEvent`] below. It is
/// DISTINCT from [`crate::daemon_protocol::PROTOCOL_VERSION`], which versions
/// the **attach-socket handshake/framing** between a TUI and the daemon. The
/// two move independently: adding an optional, serde-skipped field to
/// `AgentEvent` (as M1 does) bumps neither, because old and new peers stay
/// wire-compatible; a breaking change to the *attach handshake* bumps only
/// `PROTOCOL_VERSION`; a breaking change to the *event record shape* would
/// bump only this constant. Do not conflate them.
///
/// Producers MAY stamp [`AgentEvent::schema_version`] with this value to
/// advertise which schema they wrote. It stays at `1` for the current shape;
/// a future, non-additive change to the record's fields bumps it. Because the
/// field is optional and skipped when `None`, existing producers that leave it
/// unset emit byte-identical JSON to before, and a consumer treats a missing
/// `schema_version` as the baseline (v1) schema.
pub const AGENT_EVENT_SCHEMA_VERSION: u32 = 1;

/// Stable public JSON schema for a single agent event.
///
/// `AgentEvent` is the wire record every agent integration (Claude Code hooks,
/// the OpenCode plugin, Pi's `agent-event` CLI, and future wrapper adapters)
/// serializes to the daemon's hook socket, and that the daemon re-broadcasts to
/// attached TUIs over `KIND_EVENT` (wrapped in [`BroadcastMsg::Event`]). Third
/// parties author events against this schema, so it is a **stable public API**:
/// fields are added additively (optional + serde-skipped so old and new
/// payloads round-trip unchanged), never repurposed. The record's schema
/// version is [`AGENT_EVENT_SCHEMA_VERSION`] (distinct from the attach-wire
/// [`crate::daemon_protocol::PROTOCOL_VERSION`] — see that constant's docs).
///
/// ## JSON schema (field · type · optionality · meaning · producers)
///
/// - **`session_id`** · string · **required** · stable id that groups events
///   into a single dashboard card. Set by every producer.
/// - **`agent_type`** · enum ([`AgentType`], snake_case) · **required** · which
///   agent produced the event. Claude hooks set `claude_code`, the OpenCode
///   plugin sets `open_code`, Pi's `agent-event` CLI sets `pi`, the
///   live-surface path derives it from the spawn command via
///   [`AgentType::from_command`]. Unrecognized values decode to `none` (the
///   `#[serde(other)]` catch-all), never failing the whole-record decode.
/// - **`event_type`** · enum ([`EventType`], snake_case) · **required** · the
///   lifecycle/tool event that drives the card's status. Set by every producer.
/// - **`tool_name`** · string · optional (omitted/`null` ⇒ `None`) · the tool
///   for `tool_start` / `tool_end` events. Set by the Claude/OpenCode hook
///   builders; `None` for pure lifecycle events.
/// - **`tool_detail`** · string · optional · short human-readable detail for a
///   tool event (e.g. the file path or command). Set by the hook builders.
/// - **`cwd`** · string · optional · working directory of the session. Set by
///   hooks and the live-surface path; used for orchestration bucketing.
/// - **`timestamp`** · string (RFC 3339 / ISO 8601 UTC) · **required** · when
///   the event was produced. Set by every producer.
/// - **`user_prompt`** · string · optional · truncated text of the user prompt
///   that triggered the turn. Set by hooks when a prompt is present.
/// - **`metadata`** · object (string→string) · optional (defaults to empty) ·
///   free-form extra keys, e.g. [`DISPLAY_NAME_METADATA_KEY`], `bash_command`,
///   `permission_state`. Consumers treat unknown keys as ignorable.
/// - **`pane_id`** · string · optional · the `DOT_AGENT_DECK_PANE_ID` the event
///   routes to. Populated from the env var the daemon injects at spawn; `None`
///   for events not scoped to a known pane.
/// - **`agent_id`** · string · optional · daemon-side registry id of the
///   producing agent (from `DOT_AGENT_DECK_AGENT_ID`). Lets agent-id-scoped
///   filters (e.g. post-respawn `SessionStart` waits) target the right agent;
///   `None` payloads simply don't match those filters.
/// - **`agent_version`** · string · optional (**PRD #20 M1**, added additively)
///   · self-reported version of the agent binary/integration that produced the
///   event (e.g. a Codex/Claude CLI version), for diagnostics and
///   version-aware rendering. No current producer sets it; `None` (the default,
///   omitted from the wire) means "version not reported".
/// - **`schema_version`** · integer · optional (**PRD #20 M1**, added
///   additively) · the [`AGENT_EVENT_SCHEMA_VERSION`] the producer wrote, for
///   forward compatibility. The wrapper adapter ([`crate::wrap`]) stamps it on
///   every event it emits; native hooks currently omit it. `None` (the default,
///   omitted from the wire) is read as the baseline (v1) schema. This is the
///   **event-record** schema version, NOT the attach-wire
///   [`crate::daemon_protocol::PROTOCOL_VERSION`].
/// - **`live_target`** · object (`{ "kind": <TargetKind>, "writable":
///   <Writable> }`, both kebab-case) · optional (**PRD #20 M3**, added
///   additively; omitted/`null` ⇒ `None`) · declares whether/how the session
///   can receive dashboard input (see [`LiveTarget`]). Producers: the wrapper
///   adapter ([`crate::wrap`]) stamps it on every event — `pty`/`live` when it
///   runs inside a daemon-managed pane (its child is reachable through that
///   live PTY), else `process`/`history-only` for a standalone wrap. Native
///   PTY panes (Claude/OpenCode/Pi) omit it, which the UI reads as the
///   historical `live`/writable default. Absence never fails the decode.
/// - **`background`** · object (`{ "commands": u32, "subagents": u32,
///   "since_ms": i64 | null }`) · optional (**issue #1678**, added additively) ·
///   the DAEMON's post-transition [`BackgroundWork`] for the card this event
///   changed. Daemon-authored only: a producer's copy is stripped on arrival.
///   `Some` with both counts zero is an explicit clear; absent means the event
///   supplies no aggregate (a legacy event), not a clear.
/// - **`background_revision`** · integer · optional (**issue #1678**) · the
///   per-spawn revision of `background`; a client ignores an aggregate older
///   than the one it holds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentEvent {
    pub session_id: String,
    pub agent_type: AgentType,
    pub event_type: EventType,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub tool_detail: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    pub timestamp: DateTime<Utc>,
    #[serde(default)]
    pub user_prompt: Option<String>,
    #[serde(default)]
    pub metadata: HashMap<String, String>,
    #[serde(default)]
    pub pane_id: Option<String>,
    /// PRD #92 F9 followup-7: daemon-side registry id of the agent
    /// that produced this hook event. Populated by the agent's hook
    /// script from the `DOT_AGENT_DECK_AGENT_ID` env var the daemon
    /// injects at spawn time (same pattern as
    /// [`crate::agent_pty::DOT_AGENT_DECK_PANE_ID`]). Lets the
    /// daemon attribute an event to one agent generation on a pane,
    /// so a late event from an agent a `clear = true` respawn
    /// replaced is not read as the replacement's
    /// ([`Self::pane_generation_verdict`]). Optional because hook
    /// payloads from external agents (or test forgers) may omit it;
    /// events with `None` simply won't match agent-id-scoped filters.
    #[serde(default)]
    pub agent_id: Option<String>,
    /// PRD #20 M1: self-reported version of the agent binary/integration that
    /// produced this event (e.g. a wrapped Codex or Claude CLI version), for
    /// diagnostics and version-aware rendering. Optional and additive:
    /// `#[serde(default)]` lets older payloads that lack the field deserialize
    /// to `None`, and `skip_serializing_if` omits it from the wire when unset —
    /// so existing producers emit byte-identical JSON and old/new peers stay
    /// compatible. No current producer sets it; `None` means "version not
    /// reported".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
    /// PRD #20 M1: the [`AGENT_EVENT_SCHEMA_VERSION`] the producer wrote, for
    /// forward compatibility of this record's JSON shape. This is the
    /// **event-record** schema version and is DISTINCT from the attach-socket
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`] (see those docs). Optional
    /// and additive for the same reasons as `agent_version`: a missing value
    /// deserializes to `None` and is read as the baseline (v1) schema, and it
    /// is omitted from the wire when unset. The wrapper adapter
    /// ([`crate::wrap`]) stamps it on every event it emits; native hooks
    /// currently leave it unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u32>,
    /// PRD #20 M3: per-session live-target descriptor declaring whether/how the
    /// session can receive input (see [`LiveTarget`]). Optional and additive:
    /// `#[serde(default)]` lets legacy payloads that predate the field
    /// deserialize to `None`, and `skip_serializing_if` omits it from the wire
    /// when unset — so existing producers emit byte-identical JSON and old/new
    /// peers stay compatible. The wrapper adapter ([`crate::wrap`]) stamps
    /// `pty`/`live` when it runs inside a daemon-managed pane and
    /// `process`/`history-only` for a standalone wrap; native PTY panes leave
    /// it `None`, which the UI reads as the historical live/writable default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_target: Option<LiveTarget>,
    /// Issue #1678: the daemon's post-transition background-work aggregate for
    /// the card this event changed — see [`BackgroundWork`]. Additive optional
    /// (`#[serde(default)]` + `skip_serializing_if`), so no `PROTOCOL_VERSION`
    /// bump: an older reader ignores the key and a newer one reads its absence
    /// as "no aggregate supplied". Daemon-authored only; a producer's copy is
    /// stripped before admission (`crate::daemon::admit_producer_event`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<BackgroundWork>,
    /// Issue #1678: the revision of [`Self::background`] — a checked monotonic
    /// per-spawn counter the daemon advances on every aggregate change, so a
    /// client can refuse a replayed older aggregate. Same additive optional
    /// shape as `background`, and stripped from producer frames the same way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_revision: Option<u64>,
}

/// Issue #1678: background work an agent left running after its turn ended —
/// detached commands the shell-activity scan still sees, and subagents that
/// started and have not stopped — as the DAEMON counts it. Clients copy it from
/// snapshots and events and never reconstruct it from raw hook frames.
///
/// Counts are reported only while the agent's turn is over and the agent
/// reports its own turn boundaries; while a turn is live both are zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BackgroundWork {
    /// Distinct qualifying POSIX sessions below the pane's agent.
    pub commands: u32,
    /// Subagents started and not yet stopped.
    pub subagents: u32,
    /// When the oldest item still counted started, in epoch milliseconds on
    /// the daemon's clock. `None` when the daemon has no start for any of them.
    #[serde(default)]
    pub since_ms: Option<i64>,
    /// Issue #1757: how many of [`Self::commands`] the agent started in the
    /// turn that just ended — first sampled at or after that turn's start (and
    /// no later than shortly after its end, the sampling grace) — plus, since
    /// issue #2690, how many of [`Self::subagents`] it started in that turn. A
    /// client folds an `Idle` card with `awaited > 0` into
    /// [`crate::state::SessionStatus::Waiting`], so a client of either release
    /// reads the daemon's count the same way; only the count, never this field,
    /// says what is shown on the Background line.
    ///
    /// The additive rung of CLAUDE.md rule 18, so no `PROTOCOL_VERSION` bump:
    /// `#[serde(default)]` reads an older daemon's aggregate as 0 (the card
    /// stays Idle with its Background line, today's behaviour), and zero is
    /// omitted on the wire, so an aggregate with nothing awaited is
    /// byte-for-byte the pre-#1757 shape an older reader already decodes.
    /// Pinned by `status_waiting_003_wire_stays_compatible_both_ways`.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub awaited: u32,
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

impl BackgroundWork {
    /// Whether there is anything to show: at least one counted item.
    pub fn is_empty(&self) -> bool {
        self.commands == 0 && self.subagents == 0
    }
}

impl AgentEvent {
    /// PRD #225 M3: does this event carry the wrapper's fork-time,
    /// card-surfacing origin marker (see
    /// [`WRAPPER_FORK_SESSION_START_ORIGIN`])? `false` for every event without
    /// the marker — including everything an older wrapper or a native hook
    /// emits — so the absent-key default is "a genuine, session-derived event".
    pub fn is_wrapper_fork_session_start(&self) -> bool {
        self.metadata
            .get(SESSION_START_ORIGIN_METADATA_KEY)
            .is_some_and(|origin| origin == WRAPPER_FORK_SESSION_START_ORIGIN)
    }

    /// Issue #1354: did the agent's hook say this event came from a subagent
    /// (see [`SUBAGENT_ID_METADATA_KEY`])? `false` for every event without the
    /// key — the main thread, an older hook CLI, and every agent whose hook
    /// payload has no such field — so the absent-key default is today's
    /// behaviour.
    pub fn is_from_subagent(&self) -> bool {
        self.metadata.contains_key(SUBAGENT_ID_METADATA_KEY)
    }

    /// Issue #2944: whether this is the agent's own turn ending because the
    /// person interrupted it ([`TURN_INTERRUPTED_METADATA_KEY`]).
    pub fn is_turn_interrupted(&self) -> bool {
        self.event_type == EventType::Idle
            && !self.is_from_subagent()
            && self.metadata.contains_key(TURN_INTERRUPTED_METADATA_KEY)
    }

    /// Issue #2944: whether this is a prompt the person sent: not a deck
    /// message, nor one the agent's own harness submitted. The event alone
    /// cannot tell a prompt the agent scheduled for itself:
    /// [`crate::state::AppState::is_person_prompt`] does.
    pub fn is_person_prompt(&self) -> bool {
        self.event_type == EventType::Thinking
            && self.user_prompt.is_some()
            && !self.is_from_subagent()
            && !self.is_daemon_synthetic()
            && !self.is_wrapper_output_classified()
            && !crate::injected_prompt::opens_deck_message_turn(self)
            && !crate::injected_prompt::opens_harness_turn(self)
    }

    /// Issue #2347: the nonce of the Claude Code prompt this witness `Idle`
    /// reports dropped ([`PROMPT_NOT_TAKEN_METADATA_KEY`]), if it is one.
    pub fn prompt_not_taken(&self) -> Option<&str> {
        self.metadata
            .get(PROMPT_NOT_TAKEN_METADATA_KEY)
            .map(String::as_str)
    }

    /// Issue #1678: is this a subagent's answered permission prompt — a
    /// `Thinking` carrying both [`SUBAGENT_ID_METADATA_KEY`] and
    /// [`PERMISSION_STATE_METADATA_KEY`] = [`PERMISSION_STATE_REPLIED`], which
    /// the OpenCode hook builds from a child session's `permission.replied`
    /// (and, PRD #1631, its `question.replied` or `question.rejected`)?
    /// It ends that subagent's share of a wait and says nothing about the main
    /// thread. `false` for every event an older hook CLI builds.
    pub fn is_subagent_permission_reply(&self) -> bool {
        self.event_type == EventType::Thinking
            && self.is_from_subagent()
            && self
                .metadata
                .get(PERMISSION_STATE_METADATA_KEY)
                .is_some_and(|state| state == PERMISSION_STATE_REPLIED)
    }

    /// Issue #684: was this `SessionStart` authored by the DAEMON to draw a
    /// spawned pane's card (see [`CARD_SURFACE_SESSION_START_ORIGIN`])?
    ///
    /// `false` for every event without the marker, which includes every event an
    /// OLDER daemon relays — an old daemon's unmarked surface event therefore
    /// behaves exactly as it does today rather than being silently reclassified,
    /// and the fix this predicate gates needs both sides updated to take effect.
    pub fn is_card_surface_session_start(&self) -> bool {
        self.metadata
            .get(SESSION_START_ORIGIN_METADATA_KEY)
            .is_some_and(|origin| origin == CARD_SURFACE_SESSION_START_ORIGIN)
    }

    /// PRD #1223: is this the daemon's pane-closed `SessionEnd` (see
    /// [`DAEMON_PANE_CLOSED_METADATA_KEY`])? Requires the event type and a pane
    /// id as well as the marker, so a malformed frame is never read as a
    /// removal of nothing in particular.
    pub fn is_daemon_pane_closed(&self) -> bool {
        self.event_type == EventType::SessionEnd
            && self.pane_id.is_some()
            && self
                .metadata
                .get(DAEMON_PANE_CLOSED_METADATA_KEY)
                .is_some_and(|v| v == DAEMON_PANE_CLOSED_METADATA_VALUE)
    }

    /// PRD #1401: the pull request an [`EventType::PullRequest`] reports —
    /// `Some(None)` when it reports none, `None` when this is not such an
    /// event. A value that does not decode reads as "none": the badge is
    /// dropped rather than left showing something the daemon no longer says.
    pub fn pull_request_report(&self) -> Option<Option<crate::pull_request_info::PullRequestInfo>> {
        if self.event_type != EventType::PullRequest {
            return None;
        }
        Some(
            self.metadata
                .get(PULL_REQUEST_METADATA_KEY)
                .and_then(|json| serde_json::from_str(json).ok()),
        )
    }

    /// PRD #1401: the revision an [`EventType::PullRequest`] carries under
    /// [`PULL_REQUEST_REVISION_METADATA_KEY`], or `None` when it carries none
    /// that decodes — a daemon that sends none, or a different event.
    pub fn pull_request_revision(&self) -> Option<u64> {
        if self.event_type != EventType::PullRequest {
            return None;
        }
        self.metadata
            .get(PULL_REQUEST_REVISION_METADATA_KEY)
            .and_then(|revision| revision.parse().ok())
    }

    /// Issue #1678: is this the daemon's report that the named spawn's
    /// background work is over (see [`BACKGROUND_RETIRED_METADATA_KEY`])?
    /// Requires the shell event type and both identities, so a malformed frame
    /// is never read as a statement about no card in particular.
    pub fn is_background_retirement(&self) -> bool {
        self.event_type == EventType::ShellIdle
            && self.pane_id.is_some()
            && self.agent_id.is_some()
            && self
                .metadata
                .get(BACKGROUND_RETIRED_METADATA_KEY)
                .is_some_and(|v| v == BACKGROUND_RETIRED_METADATA_VALUE)
    }

    /// Issue #601: does this event carry the daemon's UNPROVEN marker (see
    /// [`UNPROVEN_METADATA_KEY`])? `false` for every event without it, which
    /// includes every event an older daemon relays.
    pub fn is_unproven(&self) -> bool {
        self.metadata
            .get(UNPROVEN_METADATA_KEY)
            .is_some_and(|v| v == UNPROVEN_METADATA_VALUE)
    }

    /// Issue #318: does this unproven event carry the daemon's verdict that it
    /// holds no live agent on the event's pane (see
    /// [`DAEMON_NO_LIVE_AGENT_METADATA_KEY`])? `false` for every event without
    /// it, which includes every event an older daemon relays.
    pub fn is_daemon_no_live_agent(&self) -> bool {
        self.metadata
            .get(DAEMON_NO_LIVE_AGENT_METADATA_KEY)
            .is_some_and(|v| v == UNPROVEN_METADATA_VALUE)
    }

    /// Issue #318: the agent the daemon's hook provenance gate attested this
    /// frame to (see [`ATTESTED_OWNER_METADATA_KEY`]), or `None` for a frame
    /// without the marker, which includes every frame an older daemon relays.
    pub fn attested_owner(&self) -> Option<&str> {
        self.metadata
            .get(ATTESTED_OWNER_METADATA_KEY)
            .map(String::as_str)
    }

    /// Issue #697: is this the daemon's announcement that it evicted an
    /// unproven card (see [`UNPROVEN_EVICTED_METADATA_KEY`])?
    pub fn is_unproven_eviction(&self) -> bool {
        self.event_type == EventType::SessionEnd
            && self
                .metadata
                .get(UNPROVEN_EVICTED_METADATA_KEY)
                .is_some_and(|v| v == UNPROVEN_METADATA_VALUE)
    }

    /// Issue #770: does this event carry the daemon's ORPHANED-ROLE marker (see
    /// [`ORCHESTRATION_ORPHANED_METADATA_KEY`])? `false` for every event
    /// without it, which is every event an older daemon relays and every event
    /// from a pane whose orchestration role the daemon still holds.
    pub fn is_orchestration_orphaned(&self) -> bool {
        self.metadata
            .get(ORCHESTRATION_ORPHANED_METADATA_KEY)
            .is_some_and(|v| v == ORCHESTRATION_ORPHANED_METADATA_VALUE)
    }

    /// Issue #320: the daemon's generation verdict for this frame (see
    /// [`PANE_GENERATION_METADATA_KEY`]). `None` for every frame without one,
    /// which includes every frame an older daemon relays; an unrecognised value
    /// is also `None`, never a guess.
    pub fn pane_generation_verdict(&self) -> Option<GenerationVerdict> {
        match self.metadata.get(PANE_GENERATION_METADATA_KEY)?.as_str() {
            PANE_GENERATION_CURRENT => Some(GenerationVerdict::Current),
            PANE_GENERATION_DISPLACED => Some(GenerationVerdict::Displaced),
            _ => None,
        }
    }

    /// Issue #243: does this event carry the wrapper's INTERFACE-READY origin
    /// marker (see [`WRAPPER_INTERFACE_READY_SESSION_START_ORIGIN`])?
    ///
    /// The stronger of the wrapper's two interface facts: the wrapper watched
    /// this child clear `ICANON`/`ECHO` on the inner PTY, as opposed to "a
    /// session object exists". The marker is producer-writable (see the
    /// constant), so nothing may be granted on it without establishing that
    /// this daemon spawned the agent as a wrapper.
    ///
    /// Narrower than the question the daemon asks today. "Did the wrapper
    /// observe the interface at all" — either fact — is
    /// [`Self::is_wrapper_interface_session_start`].
    pub fn is_wrapper_interface_ready_session_start(&self) -> bool {
        self.metadata
            .get(SESSION_START_ORIGIN_METADATA_KEY)
            .is_some_and(|origin| origin == WRAPPER_INTERFACE_READY_SESSION_START_ORIGIN)
    }

    /// Issue #243 (review): does this event carry the wrapper's OUTPUT-SETTLED
    /// origin marker (see [`WRAPPER_INTERFACE_SETTLED_SESSION_START_ORIGIN`])?
    ///
    /// The weaker interface fact — the child wrote something and then went
    /// quiet — because a stalled launcher settles exactly like a REPL waiting
    /// at its prompt.
    pub fn is_wrapper_interface_settled_session_start(&self) -> bool {
        self.metadata
            .get(SESSION_START_ORIGIN_METADATA_KEY)
            .is_some_and(|origin| origin == WRAPPER_INTERFACE_SETTLED_SESSION_START_ORIGIN)
    }

    /// Issue #243: did the wrapper observe this child's interface AT ALL —
    /// either fact?
    ///
    /// Both facts mean the wrapper saw something happen to the child that a
    /// bare fork-time event does not. What they do not share is how much they
    /// prove, which is why anything that needs the stronger fact must ask the
    /// narrower [`Self::is_wrapper_interface_ready_session_start`] instead.
    pub fn is_wrapper_interface_session_start(&self) -> bool {
        self.is_wrapper_interface_ready_session_start()
            || self.is_wrapper_interface_settled_session_start()
    }

    /// Issue #243: was this `SessionStart` authored by `dot-agent-deck wrap`
    /// ABOUT ITS OWN CHILD — any of its origins — rather than by an initialized
    /// agent session announcing itself?
    ///
    /// This is the "is it a conversation" question. Every wrapper event carries
    /// the wrapper's own session id, so none may bind a pane's generation or
    /// move a pane's hook session, and none counts as the agent's own hooks
    /// having reported. The sites that genuinely mean "fork-time boot
    /// provenance" — the doorbell refusing to treat a fork-time `Idle` as the
    /// agent's — keep asking the narrower
    /// [`Self::is_wrapper_fork_session_start`].
    ///
    /// `false` for every event without the key — including everything an older
    /// wrapper, a native hook or a future producer emits — so the absent-key
    /// default stays "a genuine, session-derived event".
    pub fn is_wrapper_session_start(&self) -> bool {
        self.is_wrapper_fork_session_start() || self.is_wrapper_interface_session_start()
    }

    /// Issue #714: is this the daemon's `Idle` that lifts a `Blocked` card whose
    /// agent a pane restart replaced
    /// ([`crate::quota_block::QUOTA_BLOCKED_LIFTED_METADATA_KEY`])? The hook loop
    /// strips the key from every producer frame, so only the daemon sends it.
    /// PRD #1666 long-turn delivery: is this the daemon's "delivered after
    /// all" event ([`DELIVERY_NOTICE_CLEARED_METADATA_KEY`])?
    pub fn is_delivery_notice_cleared(&self) -> bool {
        self.event_type == EventType::Thinking
            && self
                .metadata
                .get(DELIVERY_NOTICE_CLEARED_METADATA_KEY)
                .is_some_and(|v| v == DELIVERY_NOTICE_CLEARED_METADATA_VALUE)
    }

    /// PRD #211: whether the daemon built this event from the agent's OSC 7501
    /// terminal status ([`STATUS_SIGNAL_METADATA_KEY`]).
    pub fn is_status_signal(&self) -> bool {
        self.metadata
            .get(STATUS_SIGNAL_METADATA_KEY)
            .is_some_and(|v| v == STATUS_SIGNAL_METADATA_VALUE)
    }

    /// PRD #2905: whether this is the agent's terminal reporting the question
    /// it asks before its session starts, or that question's end
    /// ([`crate::agent_registry::StatusOsc7501::startup_only`]). It moves the
    /// card and says nothing of a session: not that the agent's hooks
    /// report, nor that it is ready for input, nor that a turn started or
    /// ended.
    pub fn is_startup_question(&self) -> bool {
        self.is_status_signal()
            && crate::agent_registry::spec(&self.agent_type)
                .status_osc7501
                .is_some_and(|osc| osc.startup_only)
    }

    /// Issue #2937: is this the daemon's `Idle` for a compaction that ended
    /// without a report ([`COMPACTION_ENDED_METADATA_KEY`])?
    pub fn is_compaction_end(&self) -> bool {
        self.event_type == EventType::Idle
            && self
                .metadata
                .get(COMPACTION_ENDED_METADATA_KEY)
                .is_some_and(|v| v == COMPACTION_ENDED_METADATA_VALUE)
    }

    pub fn is_quota_block_lift(&self) -> bool {
        self.event_type == EventType::Idle
            && self
                .metadata
                .get(crate::quota_block::QUOTA_BLOCKED_LIFTED_METADATA_KEY)
                .is_some_and(|v| v == crate::quota_block::QUOTA_BLOCKED_LIFTED_BY_PANE_RESTART)
    }

    /// Issue #714: was this event emitted by `dot-agent-deck wrap`'s stdout line
    /// classifier (see [`WRAPPER_OUTPUT_CLASSIFIED_METADATA_KEY`])?
    pub fn is_wrapper_output_classified(&self) -> bool {
        self.metadata
            .get(WRAPPER_OUTPUT_CLASSIFIED_METADATA_KEY)
            .is_some_and(|v| v == WRAPPER_OUTPUT_CLASSIFIED_METADATA_VALUE)
    }

    /// PRD #2905: did `dot-agent-deck wrap` author this from what it saw of its
    /// child's terminal, its boot starts and its classified output, rather than
    /// the agent's own hooks? It can be sent at any moment, so it is no newer
    /// word on a question the agent itself reported. The wrapper's report of its
    /// child's exit is not one of these: that ends everything said before it.
    pub fn is_wrapper_observation(&self) -> bool {
        self.is_wrapper_session_start() || self.is_wrapper_output_classified()
    }

    /// Issue #559: did this event's producer declare that no submitted-prompt
    /// report will come from it (see
    /// [`WRAPPER_PROMPT_REPORTS_UNAVAILABLE_METADATA_KEY`])? Presence of the
    /// key, whatever its value.
    pub fn declares_prompt_reports_unavailable(&self) -> bool {
        self.metadata
            .contains_key(WRAPPER_PROMPT_REPORTS_UNAVAILABLE_METADATA_KEY)
    }

    /// Issue #424 D4: was this event SYNTHESIZED BY THE DAEMON rather than
    /// produced by the pane's agent?
    ///
    /// The daemon emits events of its own through the same pipeline real hook
    /// events take: [`EventType::ShellBusy`]/[`EventType::ShellIdle`] from the
    /// shell-activity monitor (PRD #370/#386), the delivery-notice
    /// [`EventType::Error`] (issue #424), the card-surfacing `SessionStart`
    /// (issue #684, [`CARD_SURFACE_SESSION_START_ORIGIN`]), and the Codex
    /// rollout tailer's [`EventType::QuotaBlocked`] (issue #714), marked with
    /// [`crate::quota_block::QUOTA_BLOCKED_SOURCE_METADATA_KEY`], which the hook
    /// loop strips from every producer frame, and the `Idle` that lifts a
    /// replaced agent's block after a pane restart
    /// ([`Self::is_quota_block_lift`]). A producer's own `QuotaBlocked` (Claude
    /// Code, OpenCode) is the agent reporting, and is not synthetic.
    ///
    /// The first two carry the pane's registry `agent_id` because that is how
    /// they land on the right card — the card-surfacing start is the exception and
    /// carries none, since it RUNS BEFORE any producer has identified itself, so
    /// it is recognized by its origin marker instead. Carrying that identity is
    /// exactly what made the first two indistinguishable from producer evidence to
    /// `crate::ui::evidence_channel_is_unidentified`: one of them arriving was
    /// enough to conclude the pane has a tagged reporting channel, when it proves
    /// only that the DAEMON can tag its own events. A pane behind a legacy
    /// untagged hook then resumed retyping through a channel that still could not
    /// confirm anything.
    ///
    /// The delivery-notice half is recognized by its metadata key, and that is
    /// safe in the only direction it can be abused: a forged event claiming the
    /// key is EXCLUDED from the evidence channel, i.e. it loses standing rather
    /// than gaining any. The key is not, and must not be treated as, an
    /// authentication marker (auditor) — a forged raw `Error` without it marks a
    /// card exactly as it did before.
    pub fn is_daemon_synthetic(&self) -> bool {
        matches!(
            self.event_type,
            EventType::ShellBusy
                | EventType::ShellIdle
                | EventType::PullRequest
                | EventType::AgentCard
        ) || self.metadata.contains_key(DELIVERY_NOTICE_METADATA_KEY)
            || self
                .metadata
                .contains_key(DELIVERY_NOTICE_CLEARED_METADATA_KEY)
            || self
                .metadata
                .contains_key(crate::quota_block::QUOTA_BLOCKED_SOURCE_METADATA_KEY)
            || self
                .metadata
                .contains_key(crate::quota_block::QUOTA_BLOCKED_LIFTED_METADATA_KEY)
            || self.metadata.contains_key(COMPACTION_ENDED_METADATA_KEY)
            || self.is_card_surface_session_start()
            || self.is_daemon_pane_closed()
            || self.is_unproven_eviction()
            // PRD #1666: a card's inbox state, held in its journal by the
            // client itself and never sent by anyone.
            || self
                .metadata
                .contains_key(crate::inbox_display::CARD_INBOX_METADATA_KEY)
            // PRD #1790 PR C: likewise its restore warning.
            || self
                .metadata
                .contains_key(crate::launch_mark::RESTORE_WARNING_METADATA_KEY)
            || self
                .metadata
                .contains_key(QUESTION_RELEASED_BY_DECK_METADATA_KEY)
    }

    /// PRD #1631: the question this event raises, sanitized — `None` when it
    /// carries none, or one that does not decode or does not survive
    /// [`crate::question::PendingQuestion::sanitized`].
    pub fn question(&self) -> Option<crate::question::PendingQuestion> {
        let raw = self.metadata.get(QUESTION_METADATA_KEY)?;
        serde_json::from_str::<crate::question::PendingQuestion>(raw)
            .ok()?
            .sanitized()
    }

    /// PRD #1631: put `question` on this event.
    pub fn set_question(&mut self, question: &crate::question::PendingQuestion) {
        if let Ok(json) = serde_json::to_string(question) {
            self.metadata
                .insert(QUESTION_METADATA_KEY.to_string(), json);
        }
    }

    /// PRD #1631: the question id this event reports the agent answered, if
    /// any ([`QUESTION_RESOLVED_METADATA_KEY`]).
    pub fn resolved_question_id(&self) -> Option<&str> {
        self.metadata
            .get(QUESTION_RESOLVED_METADATA_KEY)
            .map(String::as_str)
    }
}

/// Issue #318: the hook capability token a raw [`AgentEvent`] line presents.
///
/// The token rides the same JSON object as the event under the key `token`, the
/// name every [`DaemonMessage`] verb uses, but it is deliberately NOT a field of
/// [`AgentEvent`]: the daemon reads it off the line with this struct and the
/// event it keeps, journals and broadcasts never carries it, so no fan-out path
/// has to remember to strip a capability. Every other key is ignored.
#[derive(Debug, Default, Deserialize)]
pub struct PresentedToken {
    #[serde(default)]
    pub token: Option<String>,
}

/// Issue #318: serialize `event` as the one-line JSON a producer writes to the
/// hook socket, with `token` added when there is one.
///
/// The token is added beside the event's own keys; an older daemon ignores it
/// because [`AgentEvent`] does not deny unknown fields. Issue #1637 adds the
/// sender's stamp the same way, on every line
/// ([`crate::hook_binary::stamp_hook_line`]): `deck_build` and `deck_exe`, which
/// an older daemon ignores for the same reason.
pub fn agent_event_line(event: &AgentEvent, token: Option<&str>) -> serde_json::Result<String> {
    serde_json::to_string(&agent_event_value(event, token)?)
}

/// [`agent_event_line`] for a line the agent's own hook sends, from inside the
/// agent's process tree: it also says whether that agent's launch came
/// through the deck's launch shim ([`crate::launch_mark::stamp_hook_line`],
/// PRD #1790 PR C), and names the nested run the shim gave that agent, if any
/// ([`crate::telemetry::nested::stamp_hook_line`], PRD #1858). Not for a line
/// the deck's own wrapper sends, which runs outside the agent the shim
/// started.
pub fn agent_hook_event_line(
    event: &AgentEvent,
    token: Option<&str>,
) -> serde_json::Result<String> {
    let mut value = agent_event_value(event, token)?;
    // A test standing in for an older hook binary sends no stamp of either
    // kind, as that binary would not.
    if let serde_json::Value::Object(map) = &mut value
        && !crate::inbox_oneshot::stands_in_for_pre_inbox_hooks()
    {
        crate::launch_mark::stamp_hook_line(map, &event.agent_type);
        // PRD #1858: an agent started inside another agent's terminal
        // reports the run of its own the deck's launch shim gave it.
        crate::telemetry::nested::stamp_hook_line(map);
    }
    serde_json::to_string(&value)
}

fn agent_event_value(
    event: &AgentEvent,
    token: Option<&str>,
) -> serde_json::Result<serde_json::Value> {
    let mut value = serde_json::to_value(event)?;
    if let serde_json::Value::Object(map) = &mut value {
        if let Some(token) = token {
            map.insert(
                "token".to_string(),
                serde_json::Value::String(token.to_string()),
            );
        }
        // Issue #1637: which deck sent this, so the daemon can tell when an
        // agent's hooks run an older copy than itself.
        if !crate::inbox_oneshot::stands_in_for_pre_inbox_hooks() {
            crate::hook_binary::stamp_hook_line(map);
        }
    }
    Ok(value)
}

/// Envelope for messages sent to the daemon over the Unix socket.
///
/// Existing hook senders transmit raw `AgentEvent` JSON (no `message_type` field).
/// New message types (e.g. `WorkDone`) include `"message_type": "work_done"` so the
/// daemon can distinguish them.  The daemon tries `DaemonMessage` first, then falls
/// back to `AgentEvent`.
// One is parsed from its line and handed on, never kept in bulk, so boxing the
// large variant would buy nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "message_type")]
pub enum DaemonMessage {
    /// Orchestrator delegates work to one or more worker roles.
    #[serde(rename = "delegate")]
    Delegate(DelegateSignal),
    /// Issue #1784: the orchestrator adds to a worker's open task without
    /// restarting the worker (`delegate --addendum`). Sent only on a
    /// connection whose [`HookCapabilitiesReply`] named [`DELEGATE_ADDENDUM`].
    #[serde(rename = "delegate_addendum")]
    DelegateAddendum(DelegateAddendumSignal),
    /// Worker (or orchestrator with `done`) reports task completion.
    #[serde(rename = "work_done")]
    WorkDone(WorkDoneSignal),
    /// PRD #1666 part 3, round 5 (plan D1): which hook verbs this daemon
    /// serves, answered with a [`HookCapabilitiesReply`] on the same
    /// connection, which then carries the mutation.
    #[serde(rename = "hook_capabilities")]
    HookCapabilities(HookCapabilitiesRequest),
    /// PRD #1666 part 3, round 5-wake (plan §1.3): a wrapper's sample of its
    /// agent's line discipline, sent only on a connection to a daemon identity
    /// (pid and start time) that answered `input_mode_report`, on that
    /// connection or an earlier one to the same identity. The daemon
    /// stores it in the generation's input-mode evidence and nothing else, and
    /// answers one [`SignalAck`].
    #[serde(rename = "input_mode")]
    InputMode(InputModeReport),
    /// PRD #1666 part 3, round 5 (plan D1): a task-scoped `work-done`,
    /// answered with a [`WorkDoneTaskReply`] once the deck kept the report.
    #[serde(rename = "work_done_task")]
    WorkDoneTask(WorkDoneTaskRequest),
    /// PRD #201 native prompt delivery: a READ-ONLY request for the seed the
    /// daemon prepared for a pane, so the pane's extension can deliver it
    /// NATIVELY (`pi.sendUserMessage`) instead of the daemon typing it into the
    /// PTY. The daemon writes a [`GetSeedResponse`] JSON line back on the
    /// same connection, then the seed is cleared (delivered exactly once).
    /// (Every verb on this socket now answers something — `work_done` and
    /// `dispatch` got a [`SignalAck`] in issue #1129 — so this is no longer the
    /// distinguishing property it was when this was written; what still sets
    /// those two apart is that their answer comes from the provenance gate
    /// rather than from a handler.) An
    /// older daemon that doesn't know this variant fails to parse it and sends
    /// no reply — the `get-seed` CLI then reports an empty seed, the extension
    /// no-sends, and the daemon's PTY-injection safety net still delivers. So
    /// this variant degrades gracefully across versions (see the rule-12 note
    /// in `docs/develop/versioning.md`): it rides the unversioned hook socket
    /// and does NOT move the attach `PROTOCOL_VERSION`.
    #[serde(rename = "get_seed")]
    GetSeed(GetSeedRequest),
    /// PRD #220: agent-callable dispatch — creates a git worktree and spawns a
    /// fully-isolated orchestration inside it. One-step parallel line of work:
    /// the agent calls `dispatch <name>` and the daemon handles worktree
    /// lifecycle (create, spawn, cleanup on tab close).
    #[serde(rename = "dispatch")]
    Dispatch(DispatchSignal),
    /// PRD #220: read-only request for the spawn targets available to a pane's
    /// repo. Like [`Self::GetSeed`], the daemon writes a
    /// [`ListTargetsResponse`] JSON line back on the same connection once the
    /// handler has run. (The raw `AgentEvent` traffic this socket also accepts
    /// is answered by nothing at all; since issue #1129 every
    /// [`DaemonMessage`] gets a line back, though `work_done`'s and
    /// `dispatch`'s comes from the provenance gate rather than from a handler —
    /// see [`SignalAck`].)
    ///
    /// Answered by the DAEMON rather than computed in the CLI so the menu comes
    /// from the same cwd and the same config the dispatch will use — a listing
    /// that can disagree with the spawn is worse than no listing. Additive on the
    /// hook socket, so it does NOT move the attach `PROTOCOL_VERSION`; an older
    /// daemon simply never replies, which the CLI degrades on.
    #[serde(rename = "list_targets")]
    ListTargets(ListTargetsRequest),
    /// Issue #868: an orchestrator asks the daemon to restart one of its own
    /// worker roles on demand — recovery for a role marked `crashed`
    /// without requiring a human to reach for the TUI, and (with `force`) a
    /// deliberate restart of a healthy role too. Answered on the same
    /// connection, like [`Self::GetSeed`]/[`Self::ListTargets`]/[`Self::Delegate`].
    #[serde(rename = "restart_role")]
    RestartRole(RestartRoleSignal),
    /// Issue #868: an orchestrator asks the daemon to spawn a role that is
    /// declared in `.dot-agent-deck.toml` but was never spawned into this
    /// running orchestration instance. Answered on the same connection, like
    /// [`Self::RestartRole`].
    #[serde(rename = "spawn_role")]
    SpawnRole(SpawnRoleSignal),
    /// Issue #1383: a worker acknowledges that its delegated task reached it
    /// (`dot-agent-deck ack <delivery-id>`), so the daemon stops re-sending the
    /// task pointer. Fire-and-forget like [`Self::WorkDone`]: the gate answers a
    /// [`SignalAck`] and the handler produces nothing further.
    ///
    /// Additive on the unversioned hook socket, so it does NOT move the attach
    /// `PROTOCOL_VERSION`. An older daemon decodes it as neither a
    /// `DaemonMessage` nor an [`AgentEvent`] (it carries none of an event's
    /// required fields), logs it as malformed and answers nothing, which the CLI
    /// reports as harmless.
    #[serde(rename = "ack")]
    Ack(AckSignal),
    /// PRD #1666: an agent-side inbox component (Claude's `asyncRewake`
    /// waiter, the OpenCode plugin, the Pi extension) arms itself for the
    /// pane's inbox. **Holds the connection**: the daemon moves it out of the
    /// hook-ingest pool into the waiter pool, answers keepalives, and writes
    /// the messages it hands over as [`InboxWaitReply`] lines. See
    /// `crate::inbox_hub`.
    #[serde(rename = "inbox_wait")]
    InboxWait(InboxWaitRequest),
    /// PRD #1666: a one-shot "this agent has an inbox component" from a hook
    /// that does not hold a connection (Claude's `SessionStart`, Codex).
    /// Answered with a [`SignalAck`].
    #[serde(rename = "inbox_announce")]
    InboxAnnounce(InboxAnnounceRequest),
    /// PRD #1666: take the caller's queued messages, rendered, and (with
    /// `ack`) acknowledge them in the same step. Answered with an
    /// [`InboxWaitReply`] carrying `messages`.
    #[serde(rename = "inbox_fetch")]
    InboxFetch(InboxFetchRequest),
    /// PRD #1666 part 2 §1.3: Claude's prompt hook commits the exact
    /// attempts whose blocks a submitted prompt carried, after publishing
    /// each one's `committed` receipt. Answered with an [`InboxWaitReply`].
    #[serde(rename = "inbox_committed")]
    InboxCommitted(InboxCommittedRequest),
    /// PRD #1666 part 2 (wire audit W03–W05): a one-shot receiver asks whether
    /// this daemon serves one-shot receipts, before it sends anything that
    /// could take mail or commit it. Answered with an [`InboxWaitReply`]
    /// carrying [`InboxWaitReply::one_shot_receipts`], on the same connection,
    /// which then carries the receiver's request. An older daemon decodes it
    /// as neither a `DaemonMessage` nor an [`AgentEvent`] and answers nothing,
    /// so the receiver takes no mail ([`crate::inbox_oneshot::Connection::open_receipts`]).
    #[serde(rename = "inbox_receipts")]
    InboxReceipts(InboxReceiptsRequest),
    /// PRD #1666 part 2: Claude's once-waiter on receipts. The request is an
    /// `inbox_wait`'s, on a verb of its own that a 0.47.0 daemon cannot
    /// decode, so no daemon that does not serve receipts can hand it mail on
    /// legacy terms.
    #[serde(rename = "inbox_receipt_wait")]
    InboxReceiptWait(InboxWaitRequest),
    /// PRD #1666 part 2: a hook's fetch as a one-shot receiver on receipts,
    /// on a verb of its own for [`Self::InboxReceiptWait`]'s reason.
    #[serde(rename = "inbox_receipt_fetch")]
    InboxReceiptFetch(InboxFetchRequest),
    /// PRD #1666: list the caller's inbox (and with `all`, an orchestrator's
    /// scope). Answered with an [`InboxListReply`].
    #[serde(rename = "inbox_list")]
    InboxList(InboxListRequest),
    /// PRD #1666 S11: announce something to every subscriber of a topic in the
    /// sender's scope. Answered with an [`InboxPostReply`].
    #[serde(rename = "inbox_publish")]
    InboxPublish(InboxPublishRequest),
    /// PRD #1666 S11: offer a job to the first free taker of a pool in the
    /// orchestrator's scope. Answered with an [`InboxPostReply`].
    #[serde(rename = "inbox_offer")]
    InboxOffer(InboxOfferRequest),
    /// PRD #1666 S11: the claimant of an offered job finished it. Answered
    /// with an [`InboxClaimReply`].
    #[serde(rename = "inbox_complete")]
    InboxComplete(InboxClaimRequest),
    /// PRD #1666 S11: the claimant of an offered job hands it back to its
    /// pool. Answered with an [`InboxClaimReply`].
    #[serde(rename = "inbox_release")]
    InboxRelease(InboxClaimRequest),
    /// PRD #1631: a producer reports a question and, with `hold`, keeps this
    /// connection open for the daemon's answer — the Claude Code
    /// `PermissionRequest` hook, and the `await-answer` child the OpenCode
    /// plugin and the Pi extension start. The daemon applies the event exactly
    /// as a bare one and, for a held question it accepted, writes one
    /// [`crate::question::QuestionReply`] line when the question is answered
    /// or let go; otherwise it answers a `released` reply at once.
    ///
    /// Additive on the unversioned hook socket, so it does NOT move the attach
    /// `PROTOCOL_VERSION`. An older daemon decodes it as neither a
    /// `DaemonMessage` nor an [`AgentEvent`], logs it as malformed and answers
    /// nothing; the producer then exits with no decision and the agent shows
    /// its own prompt, as it did before.
    #[serde(rename = "question")]
    Question(Box<QuestionSignal>),
    /// PRD #1666 part 3 (Q35): the deck's editor helper reports what it
    /// decided for one editor invocation in an agent's pane, and asks whose
    /// invocation the daemon finds it to be. Answered with one
    /// [`ComposerInvocationReply`].
    ///
    /// **Withheld unless the daemon answered the same connection's
    /// [`HookCapabilitiesRequest`] with [`COMPOSER_PROBE`]**
    /// ([`crate::hook::send_composer_invocation`] holds the check), and no
    /// daemon does yet: past the provenance gate, this build answers it
    /// refused [`COMPOSER_INVOCATION_UNSUPPORTED`]. Additive on the unversioned hook
    /// socket, so it does NOT move the attach `PROTOCOL_VERSION`. An older
    /// daemon decodes it as neither a `DaemonMessage` nor an [`AgentEvent`]
    /// (it carries none of an event's required fields), logs it as malformed
    /// and answers nothing.
    #[serde(rename = "composer_invocation")]
    ComposerInvocation(ComposerInvocationRequest),
    /// An agent tells the deck whether it waits for the user. **Withheld unless
    /// the daemon answered the same connection's [`HookCapabilitiesRequest`]
    /// with [`AGENT_CARD`]** ([`crate::hook::confirms_agent_card`]). Answered
    /// with one [`CardPublishReply`]. Additive on the unversioned hook socket,
    /// so it does NOT move the attach `PROTOCOL_VERSION`; an older daemon is
    /// never sent it.
    #[serde(rename = "card_publish")]
    CardPublish(CardPublishRequest),
    /// PRD #2557: a dispatcher sends its fleet view — `dot-agent-deck fleet
    /// send`. **Withheld unless the daemon answered the same connection's
    /// [`HookCapabilitiesRequest`] with [`FLEET_VIEW`]**
    /// ([`crate::hook::confirms_fleet_view`]). Answered with one
    /// [`FleetViewSendReply`]. Additive on the unversioned hook socket, so it
    /// does NOT move the attach `PROTOCOL_VERSION`; an older daemon is never
    /// sent it.
    #[serde(rename = "fleet_view_send")]
    FleetViewSend(FleetViewSendRequest),
    /// Issue #929: an on-demand orchestration's orchestrator lists or closes
    /// the instances its delegates started — `dot-agent-deck instance list`
    /// and `instance close`. **Withheld unless the daemon answered the same
    /// connection's [`HookCapabilitiesRequest`] with [`ON_DEMAND_INSTANCES`]**
    /// ([`crate::hook::confirms_on_demand_instances`]). Answered with one
    /// [`InstanceReply`]. Additive on the unversioned hook socket, so it does
    /// NOT move the attach `PROTOCOL_VERSION`; an older daemon is never sent
    /// it.
    #[serde(rename = "instance")]
    Instance(InstanceRequest),
}

impl DaemonMessage {
    /// The pane this message claims to come from.
    ///
    /// Every variant carries one — that is what makes the provenance gate in
    /// `crate::daemon::run_hook_loop` a single check rather than a per-arm one,
    /// and the exhaustive `match` here is what keeps it true: a new variant
    /// without a pane id will not compile until someone decides what it claims.
    pub fn claimed_pane(&self) -> &str {
        match self {
            DaemonMessage::Delegate(s) => &s.pane_id,
            DaemonMessage::DelegateAddendum(s) => &s.pane_id,
            DaemonMessage::WorkDone(s) => &s.pane_id,
            DaemonMessage::HookCapabilities(r) => &r.pane_id,
            DaemonMessage::InputMode(r) => &r.pane_id,
            DaemonMessage::WorkDoneTask(r) => &r.pane_id,
            DaemonMessage::GetSeed(r) => &r.pane_id,
            DaemonMessage::Dispatch(s) => &s.pane_id,
            DaemonMessage::ListTargets(r) => &r.pane_id,
            DaemonMessage::RestartRole(s) => &s.pane_id,
            DaemonMessage::SpawnRole(s) => &s.pane_id,
            DaemonMessage::Ack(s) => &s.pane_id,
            DaemonMessage::InboxWait(r) => &r.pane_id,
            DaemonMessage::InboxAnnounce(r) => &r.pane_id,
            DaemonMessage::InboxFetch(r) => &r.pane_id,
            DaemonMessage::InboxCommitted(r) => &r.pane_id,
            DaemonMessage::InboxReceipts(r) => &r.pane_id,
            DaemonMessage::InboxReceiptWait(r) => &r.pane_id,
            DaemonMessage::InboxReceiptFetch(r) => &r.pane_id,
            DaemonMessage::InboxList(r) => &r.pane_id,
            DaemonMessage::InboxPublish(r) => &r.pane_id,
            DaemonMessage::InboxOffer(r) => &r.pane_id,
            DaemonMessage::InboxComplete(r) | DaemonMessage::InboxRelease(r) => &r.pane_id,
            DaemonMessage::Question(s) => &s.pane_id,
            DaemonMessage::ComposerInvocation(r) => &r.pane_id,
            DaemonMessage::CardPublish(r) => &r.pane_id,
            DaemonMessage::FleetViewSend(r) => &r.pane_id,
            DaemonMessage::Instance(r) => &r.pane_id,
        }
    }

    /// The hook capability token this message presented, if any. See
    /// [`crate::hook_provenance`].
    pub fn presented_token(&self) -> Option<&str> {
        match self {
            DaemonMessage::Delegate(s) => s.token.as_deref(),
            DaemonMessage::DelegateAddendum(s) => s.token.as_deref(),
            DaemonMessage::WorkDone(s) => s.token.as_deref(),
            DaemonMessage::HookCapabilities(r) => r.token.as_deref(),
            DaemonMessage::InputMode(r) => r.token.as_deref(),
            DaemonMessage::WorkDoneTask(r) => r.token.as_deref(),
            DaemonMessage::GetSeed(r) => r.token.as_deref(),
            DaemonMessage::Dispatch(s) => s.token.as_deref(),
            DaemonMessage::ListTargets(r) => r.token.as_deref(),
            DaemonMessage::RestartRole(s) => s.token.as_deref(),
            DaemonMessage::SpawnRole(s) => s.token.as_deref(),
            DaemonMessage::Ack(s) => s.token.as_deref(),
            DaemonMessage::InboxWait(r) => r.token.as_deref(),
            DaemonMessage::InboxAnnounce(r) => r.token.as_deref(),
            DaemonMessage::InboxFetch(r) => r.token.as_deref(),
            DaemonMessage::InboxCommitted(r) => r.token.as_deref(),
            DaemonMessage::InboxReceipts(r) => r.token.as_deref(),
            DaemonMessage::InboxReceiptWait(r) => r.token.as_deref(),
            DaemonMessage::InboxReceiptFetch(r) => r.token.as_deref(),
            DaemonMessage::InboxList(r) => r.token.as_deref(),
            DaemonMessage::InboxPublish(r) => r.token.as_deref(),
            DaemonMessage::InboxOffer(r) => r.token.as_deref(),
            DaemonMessage::InboxComplete(r) | DaemonMessage::InboxRelease(r) => r.token.as_deref(),
            DaemonMessage::Question(s) => s.token.as_deref(),
            DaemonMessage::ComposerInvocation(r) => r.token.as_deref(),
            DaemonMessage::CardPublish(r) => r.token.as_deref(),
            DaemonMessage::FleetViewSend(r) => r.token.as_deref(),
            DaemonMessage::Instance(r) => r.token.as_deref(),
        }
    }

    /// PRD #1666: whether this message may be acted on only for an agent its
    /// token ATTESTS — every inbox verb, and an `ack` of an inbox message id.
    /// A pane never issued a token is admitted by the provenance gate for its
    /// status events, but has no agent an inbox message could be bound to.
    pub fn requires_attested_agent(&self) -> bool {
        match self {
            DaemonMessage::InboxWait(_)
            | DaemonMessage::InboxAnnounce(_)
            | DaemonMessage::InboxFetch(_)
            | DaemonMessage::InboxCommitted(_)
            | DaemonMessage::InboxReceipts(_)
            | DaemonMessage::InboxReceiptWait(_)
            | DaemonMessage::InboxReceiptFetch(_)
            | DaemonMessage::InboxList(_)
            | DaemonMessage::InboxPublish(_)
            | DaemonMessage::InboxOffer(_)
            | DaemonMessage::InboxComplete(_)
            | DaemonMessage::InboxRelease(_)
            | DaemonMessage::InputMode(_)
            // An invocation speaks for one agent generation's pane, so it
            // needs a token that attests an agent, as the inbox verbs do.
            | DaemonMessage::ComposerInvocation(_)
            // Issue #1784 (PR #2761 review): an addendum goes into a worker's
            // task as Trusted text from its orchestrator, so it names that
            // orchestrator only by an attested generation. Every CLI that can
            // send it forwards its token, so warn mode has nothing to admit.
            | DaemonMessage::DelegateAddendum(_)
            | DaemonMessage::Ack(_) => true,
            // PRD #2374: checked in its own arm against the agent it names
            // (`hook_provenance::classify_event`), so a refusal carries the
            // provenance gate's own codes.
            DaemonMessage::CardPublish(_) => false,
            // PRD #2557: checked in its own arm, as `CardPublish` is.
            DaemonMessage::FleetViewSend(_) => false,
            DaemonMessage::Delegate(_)
            | DaemonMessage::WorkDone(_)
            | DaemonMessage::HookCapabilities(_)
            | DaemonMessage::WorkDoneTask(_)
            | DaemonMessage::GetSeed(_)
            | DaemonMessage::Dispatch(_)
            | DaemonMessage::ListTargets(_)
            | DaemonMessage::RestartRole(_)
            | DaemonMessage::SpawnRole(_)
            // Issue #929: judged like `pane spawn`, by the pane's token at
            // the gate and then by the orchestrator check in its handler.
            | DaemonMessage::Instance(_)
            | DaemonMessage::Question(_) => false,
        }
    }

    /// PRD #1666: the agent an inbox verb says it speaks for, when it says. The
    /// daemon refuses one that differs from the agent its token attests.
    pub fn claimed_agent(&self) -> Option<&str> {
        let claimed = match self {
            DaemonMessage::InboxWait(r) => r.agent_id.as_deref(),
            DaemonMessage::InboxAnnounce(r) => r.agent_id.as_deref(),
            DaemonMessage::InboxFetch(r) => r.agent_id.as_deref(),
            DaemonMessage::InboxCommitted(r) => r.agent_id.as_deref(),
            DaemonMessage::InboxReceipts(r) => r.agent_id.as_deref(),
            DaemonMessage::InboxReceiptWait(r) => r.agent_id.as_deref(),
            DaemonMessage::InboxReceiptFetch(r) => r.agent_id.as_deref(),
            DaemonMessage::InboxList(r) => r.agent_id.as_deref(),
            DaemonMessage::InboxPublish(r) => r.agent_id.as_deref(),
            DaemonMessage::InboxOffer(r) => r.agent_id.as_deref(),
            DaemonMessage::InboxComplete(r) | DaemonMessage::InboxRelease(r) => {
                r.agent_id.as_deref()
            }
            DaemonMessage::Delegate(_)
            | DaemonMessage::DelegateAddendum(_)
            | DaemonMessage::WorkDone(_)
            | DaemonMessage::HookCapabilities(_)
            | DaemonMessage::WorkDoneTask(_)
            | DaemonMessage::GetSeed(_)
            | DaemonMessage::Dispatch(_)
            | DaemonMessage::ListTargets(_)
            | DaemonMessage::RestartRole(_)
            | DaemonMessage::SpawnRole(_)
            | DaemonMessage::Ack(_)
            | DaemonMessage::InputMode(_)
            | DaemonMessage::ComposerInvocation(_)
            | DaemonMessage::CardPublish(_)
            | DaemonMessage::FleetViewSend(_)
            | DaemonMessage::Instance(_)
            | DaemonMessage::Question(_) => None,
        };
        claimed.filter(|id| !id.is_empty())
    }

    /// The wire name of this verb, for logs. Matches the `#[serde(rename)]`
    /// discriminator so a log line and a captured payload use one vocabulary.
    pub fn verb(&self) -> &'static str {
        match self {
            DaemonMessage::Delegate(_) => "delegate",
            DaemonMessage::DelegateAddendum(_) => "delegate_addendum",
            DaemonMessage::WorkDone(_) => "work_done",
            DaemonMessage::HookCapabilities(_) => "hook_capabilities",
            DaemonMessage::InputMode(_) => "input_mode",
            DaemonMessage::WorkDoneTask(_) => "work_done_task",
            DaemonMessage::GetSeed(_) => "get_seed",
            DaemonMessage::Dispatch(_) => "dispatch",
            DaemonMessage::ListTargets(_) => "list_targets",
            DaemonMessage::RestartRole(_) => "restart_role",
            DaemonMessage::SpawnRole(_) => "spawn_role",
            DaemonMessage::Ack(_) => "ack",
            DaemonMessage::InboxWait(_) => "inbox_wait",
            DaemonMessage::InboxAnnounce(_) => "inbox_announce",
            DaemonMessage::InboxFetch(_) => "inbox_fetch",
            DaemonMessage::InboxCommitted(_) => "inbox_committed",
            DaemonMessage::InboxReceipts(_) => "inbox_receipts",
            DaemonMessage::InboxReceiptWait(_) => "inbox_receipt_wait",
            DaemonMessage::InboxReceiptFetch(_) => "inbox_receipt_fetch",
            DaemonMessage::InboxList(_) => "inbox_list",
            DaemonMessage::InboxPublish(_) => "inbox_publish",
            DaemonMessage::InboxOffer(_) => "inbox_offer",
            DaemonMessage::InboxComplete(_) => "inbox_complete",
            DaemonMessage::InboxRelease(_) => "inbox_release",
            DaemonMessage::Question(_) => "question",
            DaemonMessage::ComposerInvocation(_) => "composer_invocation",
            DaemonMessage::CardPublish(_) => "card_publish",
            DaemonMessage::FleetViewSend(_) => "fleet_view_send",
            DaemonMessage::Instance(_) => "instance",
        }
    }

    /// The JSON line to write back when this message is refused for want of
    /// provenance. Every variant answers one, and the exhaustive `match` is what
    /// keeps that true.
    ///
    /// The verbs that already answer on the same connection answer a refusal in
    /// their own response type: `delegate`'s whole point since PRD #466 is that a
    /// delegation which routed nowhere is no longer invisible to the orchestrator
    /// that issued it, and a refusal is exactly such a case.
    ///
    /// `work_done` and `dispatch` have nothing of their own to answer in — they
    /// are fire-and-forget verbs whose handlers produce no response — so they
    /// answer a [`SignalAck`]. That is issue #1129's half of #1077: before it,
    /// their refusal was a `warn!` in the daemon log and nothing else, so the
    /// legitimate sender most likely to trip the gate (a `dot-agent-deck` binary
    /// in the pane older than the daemon, which forwards no token and is refused
    /// as `missing_token`) saw a clean exit 0 on a report that was dropped. See
    /// [`SignalAck`] for what the acknowledgement does and does not claim.
    pub fn provenance_refusal_reply(&self, reason: &str, message: &str) -> Option<String> {
        let json = match self {
            DaemonMessage::Delegate(_) => serde_json::to_string(&DelegateResponse {
                error: Some(message.to_string()),
                ..Default::default()
            }),
            DaemonMessage::DelegateAddendum(_) => serde_json::to_string(&DelegateAddendumReply {
                error: Some(message.to_string()),
                ..Default::default()
            }),
            DaemonMessage::RestartRole(_) => serde_json::to_string(&RestartRoleResponse {
                error: Some(message.to_string()),
                ..Default::default()
            }),
            DaemonMessage::SpawnRole(_) => serde_json::to_string(&SpawnRoleResponse {
                error: Some(message.to_string()),
                ..Default::default()
            }),
            DaemonMessage::ListTargets(_) => serde_json::to_string(&ListTargetsResponse {
                rendered: String::new(),
                orchestrations: Vec::new(),
                error: Some(message.to_string()),
            }),
            // A refused `get-seed` answers exactly as an admitted one does:
            // since PRD #1666 part 3 (H5) the verb takes nothing for anyone
            // ([`GetSeedResponse::withdrawn`]), so the answer tells a caller
            // that guessed a pane id nothing about the pane.
            DaemonMessage::GetSeed(_) => serde_json::to_string(&GetSeedResponse::withdrawn()),
            // A refused question names the refusal and confirms no verb, so
            // the sender withholds its mutation and says why.
            DaemonMessage::HookCapabilities(_) => serde_json::to_string(&HookCapabilitiesReply {
                code: Some(reason.to_string()),
                message: Some(message.to_string()),
                ..Default::default()
            }),
            DaemonMessage::ComposerInvocation(_) => {
                serde_json::to_string(&ComposerInvocationReply::refused(reason, message))
            }
            DaemonMessage::WorkDoneTask(_) => {
                serde_json::to_string(&WorkDoneTaskReply::refused(reason, message))
            }
            DaemonMessage::CardPublish(_) => {
                serde_json::to_string(&CardPublishReply::refused(reason, message))
            }
            DaemonMessage::FleetViewSend(_) => {
                serde_json::to_string(&FleetViewSendReply::refused(reason, message, Vec::new()))
            }
            DaemonMessage::Instance(_) => {
                serde_json::to_string(&InstanceReply::refused(reason, message))
            }
            DaemonMessage::WorkDone(_)
            | DaemonMessage::Dispatch(_)
            | DaemonMessage::Ack(_)
            | DaemonMessage::InputMode(_)
            | DaemonMessage::InboxAnnounce(_) => {
                serde_json::to_string(&SignalAck::refused(reason, message))
            }
            // An inbox refusal carries no `messages`, so a refused caller
            // learns nothing about what the pane holds.
            DaemonMessage::InboxWait(_)
            | DaemonMessage::InboxFetch(_)
            | DaemonMessage::InboxCommitted(_)
            | DaemonMessage::InboxReceipts(_)
            | DaemonMessage::InboxReceiptWait(_)
            | DaemonMessage::InboxReceiptFetch(_)
            | DaemonMessage::InboxList(_) => {
                serde_json::to_string(&InboxWaitReply::refused(reason, message))
            }
            DaemonMessage::InboxPublish(_) | DaemonMessage::InboxOffer(_) => {
                serde_json::to_string(&InboxPostReply::refused(reason, message))
            }
            DaemonMessage::InboxComplete(_) | DaemonMessage::InboxRelease(_) => {
                serde_json::to_string(&InboxClaimReply::refused(reason, message))
            }
            // A refused question is released as `refused`: the producer prints
            // no decision, the agent's own prompt stays on screen, and the
            // producer re-sends the event as a plain one so it is not lost.
            DaemonMessage::Question(s) => {
                serde_json::to_string(&crate::question::QuestionReply::released(
                    &s.question_id().unwrap_or_default(),
                    crate::question::ReleaseReason::Refused,
                ))
            }
        };
        json.ok()
    }

    /// The JSON line to write back when this message is **admitted** past the
    /// provenance gate, or `None` for a verb whose own handler answers on the
    /// connection.
    ///
    /// Only `dispatch` is `Some`, and the exhaustive `match` is what enforces
    /// the invariant the hook loop depends on: **exactly one line per
    /// message**. `work_done`, `delegate`, `restart_role`, `spawn_role`,
    /// `list_targets`, `get_seed` and `ack` all write their own response after
    /// their handler runs, so an admission line
    /// here would be a second one and the caller — which reads exactly one line
    /// — would take the ack for the answer. `ack` answers after its handler
    /// (PR #1414 review) because admission is not what its caller needs to know:
    /// [`SignalAck::acknowledged`] says whether the id matched a delivery, and the
    /// handler is a map lookup, so answering after it parks nobody.
    ///
    /// It is written at the gate, **before** the handler runs, and that is
    /// deliberate rather than incidental. `dispatch`'s handler is awaited inline
    /// in the hook loop and does the whole worktree-create-and-spawn, so an
    /// acknowledgement written after it would park the calling agent for as long
    /// as the dispatch takes. The price is stated in [`SignalAck::accepted`]: an
    /// admitted message is one the gate let through, not one whose work
    /// succeeded.
    ///
    /// `work_done` was acknowledged here too until PRD #1631, and that ordered
    /// nothing: a worker whose first report was acked here could send its
    /// second before the first was queued for delivery, and the two could reach
    /// the recipient reversed (`orchestration/work-done/010`). Its handler
    /// acknowledges once the report is queued — a state change under the
    /// `state` read lock and a queue push, not the delivery, which may wait for
    /// the recipient's draft — so a sender that waits for its ack is ordered.
    pub fn provenance_ack_reply(&self) -> Option<String> {
        match self {
            DaemonMessage::Dispatch(_) => serde_json::to_string(&SignalAck::accepted()).ok(),
            DaemonMessage::WorkDone(_)
            | DaemonMessage::HookCapabilities(_)
            | DaemonMessage::InputMode(_)
            | DaemonMessage::WorkDoneTask(_)
            | DaemonMessage::Delegate(_)
            | DaemonMessage::DelegateAddendum(_)
            | DaemonMessage::RestartRole(_)
            | DaemonMessage::SpawnRole(_)
            | DaemonMessage::ListTargets(_)
            | DaemonMessage::GetSeed(_)
            | DaemonMessage::Ack(_)
            | DaemonMessage::Question(_)
            | DaemonMessage::ComposerInvocation(_)
            | DaemonMessage::CardPublish(_)
            | DaemonMessage::FleetViewSend(_)
            | DaemonMessage::Instance(_)
            | DaemonMessage::InboxWait(_)
            | DaemonMessage::InboxAnnounce(_)
            | DaemonMessage::InboxFetch(_)
            | DaemonMessage::InboxCommitted(_)
            | DaemonMessage::InboxReceipts(_)
            | DaemonMessage::InboxReceiptWait(_)
            | DaemonMessage::InboxReceiptFetch(_)
            | DaemonMessage::InboxList(_)
            | DaemonMessage::InboxPublish(_)
            | DaemonMessage::InboxOffer(_)
            | DaemonMessage::InboxComplete(_)
            | DaemonMessage::InboxRelease(_) => None,
        }
    }
}

/// The daemon's acknowledgement of a **fire-and-forget** hook-socket signal —
/// `work_done` and `dispatch`, the two [`DaemonMessage`] variants whose handlers
/// produce no response of their own.
///
/// Issue #1129. Until this existed, those two verbs were written to the socket
/// and the CLI exited 0 whatever the daemon then did with them, so a message the
/// provenance gate (issue #1077, [`crate::hook_provenance`]) refused was
/// indistinguishable from one it acted on. The refusal was a `warn!` in
/// `deck.log` and nothing else. The sender that matters here is not the
/// adversary — who is not owed a diagnostic — but the **legitimate** one: a
/// `dot-agent-deck` binary invoked inside a pane that is older than the daemon
/// which spawned it forwards no token, is refused as `missing_token`, and
/// reported success on a completion report that went nowhere. Issue #1182 is
/// that failure mode observed in the wild, where it also masked an unrelated bug
/// underneath by sending readers to the daemon log's refusals instead.
///
/// # What it claims, and what it does not
///
/// It claims exactly one thing: **this daemon admitted the message past the
/// provenance gate**. It is not a receipt for the work: `dispatch`'s is written
/// before its handler runs, and `work_done`'s once the handler has made its
/// state changes and queued the report for delivery (PRD #1631), before the
/// report is written into any pane. In particular these remain invisible to the sender, as
/// they were before:
///
/// - a `dispatch` from a pane the registry holds no record for, which the hook
///   loop logs as `dispatch from unknown pane` and drops;
/// - a `work_done` from a pane in no role map and with no retained dispatch
///   return, logged as `work-done from unknown pane` and dropped;
/// - every later outcome of either handler — a worktree that could not be
///   created, an orchestrator pane that has gone away.
///
/// Reporting those would mean answering after the handler, which for `dispatch`
/// means holding the calling agent for the whole spawn. They are a separate
/// question from this one and are deliberately left where they were.
///
/// # Why telling the caller is not a new disclosure
///
/// A refusal names why, and `missing_token`'s message says the claimed pane was
/// issued a token — which tells a caller that guessed a pane id that the pane is
/// real. That is not new information: pane ids are already published by
/// `list-agents`, by `daemon status` and in the TUI, and `delegate`,
/// `restart_role`, `spawn_role` and `list_targets` have answered their refusals
/// on this same socket since #1077, so any caller able to send one of those
/// already had the same oracle. [`crate::hook_provenance::Refusal::caller_message`]
/// is what keeps it no wider than that: it never echoes the presented token and
/// never names the pane a token actually belongs to.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalAck {
    /// Affirmative discriminator, always [`SIGNAL_ACK_KIND`] on a line this
    /// daemon wrote.
    ///
    /// Same reasoning as [`DelegateResponse::kind`], and it matters more here
    /// because this type's other two fields are `#[serde(default)]` over a
    /// `bool`: without the marker, `from_str::<SignalAck>` succeeds on any JSON
    /// object — `{}`, or another verb's reply — and yields `accepted: false`,
    /// i.e. a *refusal* manufactured out of a line that is not an ack at all.
    /// That is the dangerous direction: it would turn a daemon we do not
    /// understand into a reported failure on a signal that was delivered. A line
    /// without this marker is therefore treated exactly like
    /// [`crate::hook::SocketReply::NoReply`] — unverifiable, and reported as
    /// success.
    #[serde(default)]
    pub kind: Option<String>,
    /// Whether the message was admitted past the provenance gate. **Not** whether
    /// the work it asked for happened — see this type's docs.
    #[serde(default)]
    pub accepted: bool,
    /// On a refusal, the stable greppable code from
    /// [`crate::hook_provenance::Refusal::code`] — `missing_token`,
    /// `unknown_token`, `token_names_another_pane`, `malformed_token`.
    ///
    /// Carried as well as `message` so the CLI's stderr and the daemon's own
    /// `warn!` line share one word an operator can grep for across both, rather
    /// than leaving them to match a sentence against a log field.
    #[serde(default)]
    pub reason: Option<String>,
    /// On a refusal, the one-sentence explanation from
    /// [`crate::hook_provenance::Refusal::caller_message`], which names the
    /// remedy where there is one. `None` on an admission.
    #[serde(default)]
    pub error: Option<String>,
    /// Issue #1383 / PR #1414 review: on an admitted `ack`, what the daemon did
    /// with the message it names. `None` on every other verb, on a
    /// refusal, and from a daemon that wrote the admission before looking the id
    /// up. Additive and optional, so a CLI that predates it still parses the
    /// line (see `an_ack_with_unknown_fields_still_reads_as_an_acceptance`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<AckDelivery>,
}

/// What an admitted `ack` did with its message id. The wire form of
/// [`crate::inbox::AckOutcome`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AckDelivery {
    /// The message was already acknowledged.
    AlreadyAcknowledged,
    /// No such message — mistyped, or an id the deck does not hold (a `d-…`
    /// delivery id from before PRD #1666 included).
    Unknown,
    /// PRD #1666: the inbox message is now acknowledged — delivered.
    Acknowledged,
    /// PRD #1666: the message is an offer, and the caller now holds its claim.
    Claimed,
    /// PRD #1666: the message exists but is addressed to another agent; its
    /// state is unchanged.
    WrongAgent,
    /// PRD #1666: too late — the message is already undeliverable.
    Undeliverable,
    /// A value this build does not know — one a later daemon added, or one an
    /// earlier daemon wrote for its delivery ids (`stopped`, `not_pending`).
    /// Never written by this build; read so the ack still parses.
    #[serde(other)]
    Unrecognised,
}

impl AckDelivery {
    /// Whether the worker may be told its acknowledgement was recorded.
    pub fn recorded(self) -> bool {
        match self {
            AckDelivery::AlreadyAcknowledged | AckDelivery::Acknowledged | AckDelivery::Claimed => {
                true
            }
            AckDelivery::Unknown
            | AckDelivery::WrongAgent
            | AckDelivery::Undeliverable
            | AckDelivery::Unrecognised => false,
        }
    }
}

impl From<crate::inbox::AckOutcome> for AckDelivery {
    fn from(outcome: crate::inbox::AckOutcome) -> Self {
        use crate::inbox::AckOutcome;
        match outcome {
            AckOutcome::Acknowledged => AckDelivery::Acknowledged,
            AckOutcome::Claimed { .. } => AckDelivery::Claimed,
            AckOutcome::AlreadyAcknowledged => AckDelivery::AlreadyAcknowledged,
            AckOutcome::WrongAgent => AckDelivery::WrongAgent,
            AckOutcome::Undeliverable => AckDelivery::Undeliverable,
            AckOutcome::Unknown => AckDelivery::Unknown,
        }
    }
}

/// The value [`SignalAck::kind`] carries on every ack this daemon writes.
///
/// One value for both verbs rather than one each: the CLI reads this line to
/// answer a single question — was my signal admitted — and it already knows
/// which verb it sent. See [`DELEGATE_RESPONSE_KIND`] for why renaming it would
/// make every older CLI fall back to "delivered, unverifiable".
pub const SIGNAL_ACK_KIND: &str = "signal_ack";

impl SignalAck {
    /// The ack for a message the gate admitted.
    pub fn accepted() -> Self {
        Self {
            kind: Some(SIGNAL_ACK_KIND.to_string()),
            accepted: true,
            reason: None,
            error: None,
            delivery: None,
        }
    }

    /// The answer to an admitted `ack`, written after its id was looked up.
    pub fn acknowledged(delivery: AckDelivery) -> Self {
        Self {
            delivery: Some(delivery),
            ..Self::accepted()
        }
    }

    /// The ack for a message the gate refused, carrying the refusal's code and
    /// its caller-facing sentence.
    pub fn refused(reason: &str, message: &str) -> Self {
        Self {
            kind: Some(SIGNAL_ACK_KIND.to_string()),
            accepted: false,
            reason: Some(reason.to_string()),
            error: Some(message.to_string()),
            delivery: None,
        }
    }

    /// Whether this parsed line positively identifies itself as an ack this
    /// daemon wrote. See [`Self::kind`].
    pub fn is_signal_ack(&self) -> bool {
        self.kind.as_deref() == Some(SIGNAL_ACK_KIND)
    }
}

/// PRD #201: payload of [`DaemonMessage::GetSeed`] — the pane whose pending
/// seed the caller wants. Sourced from `DOT_AGENT_DECK_PANE_ID` by the
/// `get-seed` CLI (same pane-scoping the delegate / work-done / agent-event
/// verbs use).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GetSeedRequest {
    pub pane_id: String,
    /// Issue #916: the registry agent id of the caller, from the
    /// `DOT_AGENT_DECK_AGENT_ID` the daemon injects at spawn — the same
    /// provenance [`AgentEvent::agent_id`] carries and the same pattern the
    /// `agent-event` verb already uses.
    ///
    /// The daemon receives only a caller-supplied pane id on this socket and has
    /// no other route to attribute the connection to an agent: the hook socket
    /// is a plain JSON-lines Unix socket with no handshake, and the `get-seed`
    /// process is a CHILD of the agent, so even peer credentials would name the
    /// CLI rather than the agent. So the caller has to say who it is, which is
    /// the same "make the invariant a required argument" move issue #617 applied
    /// to the write side.
    ///
    /// **Additive on the hook socket, so it does NOT move
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`]** — that constant versions
    /// the ATTACH socket's framed wire, which this message never travels, and
    /// its own bump policy exempts `#[serde(default,
    /// skip_serializing_if = "Option::is_none")]` fields regardless. An older
    /// daemon ignores the unknown field (no `deny_unknown_fields` here) and an
    /// older CLI omits it, which deserializes to `None`.
    ///
    /// `None` therefore means "the caller could not say", not "the caller is
    /// nobody". Since PRD #1666 part 3 (H5) the daemon hands over nothing for
    /// any agent, named or not (`get_seed_withdrawn` in `crate::daemon`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Issue #1077: the per-spawn hook capability token from the sender's
    /// `DOT_AGENT_DECK_PANE_CAPABILITY`, which is what ties this message to the pane
    /// `pane_id` names. The daemon resolves **token → record → pane** and
    /// refuses a message whose claimed pane is not the one the token was minted
    /// for, so a caller holding a valid token of its own still cannot name a
    /// sibling's pane. See [`crate::hook_provenance`] for the mechanism, and for
    /// the plain statement of what it does not defend against.
    ///
    /// **Additive on the hook socket, so it does NOT move
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`]** — that constant versions
    /// the ATTACH socket's framed wire, which this message never travels. An
    /// older daemon ignores the unknown key (no `deny_unknown_fields` here) and
    /// an older CLI omits it, which deserializes to `None`. The *meaning* of
    /// `None` is what changed across versions, not the shape: see
    /// `changelog.d/1077.breaking.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

/// PRD #201: the daemon's reply to a [`DaemonMessage::GetSeed`], written as a
/// single JSON line back on the hook-socket connection. `seed` is `None`
/// (serialized as `null`) when no seed is pending for the pane — the pane is
/// unknown, or the seed was already delivered (pulled or injected).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GetSeedResponse {
    #[serde(default)]
    pub seed: Option<String>,
    /// PRD #1666 part 3 (H5): why no seed was handed over. Additive: an
    /// older reader ignores it and reads `seed: null` as nothing pending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// PRD #1666 part 3 (H5): [`GetSeedResponse::withdrawn`]'s code.
pub const GET_SEED_REMOVED: &str = "get_seed_removed";

impl GetSeedResponse {
    /// The answer to every `get-seed` since PRD #1666 part 3 (H5): the verb
    /// takes no message any more. A pane's seed is its first inbox message,
    /// which the agent's own receiver takes.
    pub fn withdrawn() -> Self {
        Self {
            seed: None,
            refused: Some(GET_SEED_REMOVED.to_string()),
            error: Some(
                "get-seed no longer takes messages: the deck hands the agent its seed as its first message".to_string(),
            ),
        }
    }
}

/// PRD #220: payload of [`DaemonMessage::ListTargets`] — the pane whose repo's
/// spawn targets the caller wants listed.
///
/// Pane-scoped rather than carrying a directory, deliberately: the daemon
/// resolves the caller's cwd from the PTY registry's `AgentRecord.cwd`, which is
/// the SAME source `dispatch` itself uses. An earlier cut read the CLI process's
/// own `current_dir()` locally, which diverged from the dispatch whenever the
/// agent had `cd`'d — the listing then advertised targets the dispatch could not
/// start, or reported none where the repo defined them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListTargetsRequest {
    pub pane_id: String,
    /// Issue #1077: the per-spawn hook capability token from the sender's
    /// `DOT_AGENT_DECK_PANE_CAPABILITY`, which is what ties this message to the pane
    /// `pane_id` names. The daemon resolves **token → record → pane** and
    /// refuses a message whose claimed pane is not the one the token was minted
    /// for, so a caller holding a valid token of its own still cannot name a
    /// sibling's pane. See [`crate::hook_provenance`] for the mechanism, and for
    /// the plain statement of what it does not defend against.
    ///
    /// **Additive on the hook socket, so it does NOT move
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`]** — that constant versions
    /// the ATTACH socket's framed wire, which this message never travels. An
    /// older daemon ignores the unknown key (no `deny_unknown_fields` here) and
    /// an older CLI omits it, which deserializes to `None`. The *meaning* of
    /// `None` is what changed across versions, not the shape: see
    /// `changelog.d/1077.breaking.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// PRD #468: `dispatch --list-targets --dir <path>` — list the targets of
    /// that directory's config, the one a `dispatch --dir <path>` resolves
    /// from, instead of the pane's. Additive optional, same as
    /// [`DispatchSignal::dir`]: an older daemon ignores it and lists the pane's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// PRD #2662 M9g: list what a deck in a cluster can start from this
    /// repository. Reading it takes longer than a caller waits here, so the
    /// listing arrives in the caller's inbox. Same gate as
    /// [`DispatchSignal::repository`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<crate::substrate::repository::RepositorySource>,
}

/// PRD #220: the daemon's reply to a [`DaemonMessage::ListTargets`], one JSON
/// line back on the hook-socket connection (the [`GetSeedResponse`] pattern).
///
/// `rendered` is the human-readable listing the dispatcher agent relays to the
/// user; `orchestrations` carries the same data structurally so a caller can act
/// on it without parsing prose. `error` is set when the repo's
/// `.dot-agent-deck.toml` exists but could not be parsed — distinguishing "no
/// orchestrations" from "your config is broken", which a bare empty list cannot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListTargetsResponse {
    pub rendered: String,
    #[serde(default)]
    pub orchestrations: Vec<ListedOrchestration>,
    #[serde(default)]
    pub error: Option<String>,
}

/// One spawnable orchestration in a [`ListTargetsResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedOrchestration {
    pub name: String,
    pub roles: usize,
    /// Issue #704: is this the one a dispatch with no `--orchestration <name>`
    /// (and a scheduled task rooted here) would open?
    ///
    /// Additive and `#[serde(default)]`, so an older daemon's reply — which omits
    /// the key entirely — still parses, with `false` for every entry. That reads
    /// as "this build cannot tell you which is the default", which is exactly
    /// true of it, so no `PROTOCOL_VERSION` bump: the wire SHAPE is unchanged for
    /// every peer that does not know the field.
    #[serde(default)]
    pub default: bool,
}

// ---------------------------------------------------------------------------
// PRD #819: the project projection carried by the attach socket's three
// project verbs.
// ---------------------------------------------------------------------------

/// PRD #819 M2: the daemon's reply to [`crate::daemon_protocol::AttachRequest::ListProjects`].
///
/// Owned and purpose-built rather than a serialization of
/// [`crate::project_config::ProjectConfig`], for the same reason
/// [`ListTargetsResponse`] is: none of the config types derives `Serialize`,
/// `ProjectConfig` deserializes through `#[serde(try_from = "RawProjectConfig")]`
/// so a derive would emit a shape that does not round-trip (`extends` flattened,
/// defaults materialised), and `DefaultOrchestration<'a>` carries a lifetime and
/// cannot be serialized at all. That asymmetry is deliberate; this is the
/// projection PRD #220 already established as the way across it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectListing {
    #[serde(default)]
    pub projects: Vec<KnownProject>,
    /// The project most recently active on this daemon, if any.
    ///
    /// A FACT derived from live state — an agent cwd, an orchestration cwd —
    /// and not a configured preference. Nothing persists it and no client sets
    /// it, so it changes as the daemon's own world changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary: Option<String>,
}

/// One project in a [`ProjectListing`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownProject {
    /// Daemon-canonical absolute path. **This is the identity.** A client sends
    /// this string back verbatim; it never derives a path from its own
    /// environment, because a desktop client's filesystem need not be the
    /// daemon's.
    pub path: String,
    /// Display name. The directory basename today — which is why the canonical
    /// spelling has to be the one that propagates: canonicalising a symlinked
    /// path changes its basename, and an empty orchestration name is derived
    /// from that basename (PRD #220's bug, `crate::dispatch`).
    pub name: String,
}

/// PRD #819 M2: the daemon's reply to [`crate::daemon_protocol::AttachRequest::ResolveProject`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedProject {
    /// The daemon-canonical path this resolved to, which may differ from the
    /// spelling the caller sent (an alias or a symlink resolves elsewhere).
    /// This is the string a later `PrepareOrchestration` and `StartAgent` must use.
    pub path: String,
    #[serde(default)]
    pub orchestrations: Vec<ProjectOrchestration>,
    /// PRD #819 M4: an opaque identifier for the exact config bytes this
    /// resolution was computed from.
    ///
    /// The client echoes it back on
    /// [`crate::daemon_protocol::AttachRequest::PrepareOrchestration`], and a
    /// mismatch is refused — which is what closes the window between the
    /// picker's resolve and the launch's write. Derived from the config
    /// **content** as read (see
    /// [`crate::project_resolve::config_revision`]), never from mtime or size:
    /// those collide, and a `git checkout` or a `cp -p` perturbs them without a
    /// real change.
    ///
    /// Additive on a response type: `#[serde(default)]` plus
    /// `skip_serializing_if`, so an older daemon's reply omits the key and
    /// decodes to `None`, and an older client ignores it. No further
    /// `PROTOCOL_VERSION` move — that is the exemption
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`]'s own policy grants
    /// response fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_revision: Option<String>,
}

/// One orchestration in a [`ResolvedProject`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectOrchestration {
    pub name: String,
    /// Carried for picker pre-selection, not because a current call site reads
    /// it. Same shape and same `#[serde(default)]` treatment as
    /// [`ListedOrchestration::default`].
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub roles: Vec<ProjectRole>,
}

/// One role of a [`ProjectOrchestration`].
///
/// `name` and `start` are the complete set the desktop reads
/// (`order_orchestration_roles` in `desktop/src-tauri/src/lib.rs`). The rest of
/// `OrchestrationRoleConfig` — `command`, `description`, `prompt_template`,
/// `agent`, `clear` — is consumed only inside
/// [`crate::orchestrator_context::prepare_orchestrator_prompt`], which moves
/// daemon-side in PRD #819 M4, so none of it ever crosses the wire. That is a
/// security property as well as a size one: command strings and prompt
/// templates stay daemon-side. Do not widen this struct to carry them back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRole {
    pub name: String,
    #[serde(default)]
    pub start: bool,
}

/// PRD #819 M2: the daemon's reply to
/// [`crate::daemon_protocol::AttachRequest::PrepareOrchestration`] (and to its
/// legacy spelling, `PrepareWorkflow` — the struct is the same for both; only
/// the response field it rides on differs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedOrchestration {
    /// Where the orchestrator context was published, daemon-side. Since issue
    /// #1233 a file of this preparation's own, never rewritten by a later one.
    pub context_path: String,
    /// PRD #819 M6: the daemon-**canonical** project directory this preparation
    /// resolved to — the same string [`ResolvedProject::path`] carries, restated
    /// here so a spawn does not have to trust that the caller sent the canonical
    /// spelling in the first place.
    ///
    /// This is the string every following `StartAgent.cwd` and
    /// `orchestration_cwd` must use. Canonicalising a symlinked path changes its
    /// basename and an empty orchestration name is derived from that basename,
    /// so a launch that prepares under one spelling and spawns under another
    /// reproduces PRD #220's bug verbatim (`crate::dispatch`). Answering with the
    /// canonical path makes "the listing and the spawn agree" a property of the
    /// reply rather than of the caller's discipline.
    ///
    /// Additive with `#[serde(default)]`, like [`Self::prompt`]: an older
    /// daemon's reply decodes it as the empty string, which a caller must read as
    /// "not reported" rather than as a working directory.
    #[serde(default)]
    pub path: String,
    /// Short-lived preparation token. Spawning stays a later sequence of
    /// per-role calls (PRD #819 Open Question 5, settled in favour of the
    /// smaller change), so the atomicity the launch verb promises has to be
    /// policed across that gap: the sequence presents this token and stale use
    /// is refused.
    ///
    /// M4 landed issuance ([`crate::prep_token::issue`]) and checking. The audit
    /// follow-up moved the presentation onto its own verb,
    /// [`crate::daemon_protocol::AttachRequest::StartPreparedAgent`], where the
    /// token is a **required** field — an older daemon then refuses the whole
    /// request as an unknown variant instead of ignoring an additive key and
    /// spawning unenforced. **Read [`crate::prep_token`]'s module doc before
    /// treating it as anything more than a staleness check** — it is not an
    /// authorization token, and the attach socket is not a privilege boundary.
    pub token: String,
    #[serde(default)]
    pub roles: Vec<ProjectRole>,
    /// PRD #819 M6: the one-liner to inject into the orchestrator's PTY, as
    /// composed by
    /// [`crate::orchestrator_context::prepare_orchestrator_context`].
    ///
    /// It is here because the client that spawns the roles has to deliver it and
    /// **may not compose it itself**: the line names the context file this
    /// preparation published, which is project-state knowledge this PRD moves
    /// daemon-side, and it varies with whether the preparation carried a task.
    /// Since issue #1233 that file is unique to the preparation
    /// (`.dot-agent-deck/orchestrator-context-<32 hex>.md`, the file
    /// [`Self::context_path`] names); an older daemon names the fixed
    /// `.dot-agent-deck/orchestrator-context.md`. A client that built its own
    /// copy would be holding a second, driftable spelling of a file only the
    /// daemon wrote — and, against a current daemon, would point the coordinator
    /// at that fixed path, which no current deck writes (issue #1395), rather
    /// than at its own brief.
    ///
    /// Additive on a response type, exactly like
    /// [`ResolvedProject::config_revision`]: `#[serde(default)]`, so an older
    /// daemon's reply decodes it as the empty string and a caller that finds it
    /// empty has nothing to deliver. That is the exemption
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`]'s own policy grants response
    /// fields, so it moves no version.
    #[serde(default)]
    pub prompt: String,
    /// Issue #929: the orchestration sets `on_demand = true`, so a client
    /// starts only its start role and the daemon starts each worker on
    /// delegate. Additive on a response type, like [`Self::prompt`], and
    /// written only when true, so an ordinary preparation's reply is
    /// byte-for-byte what it was. An older daemon never sends it, and a client
    /// asks [`crate::daemon_protocol::CAP_ON_DEMAND_ORCHESTRATION`] of the
    /// daemon before it starts an on-demand orchestration at all.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_demand: bool,
}

/// The daemon's reply to a [`DaemonMessage::Delegate`], one JSON line back on
/// the hook-socket connection (the [`GetSeedResponse`] / [`ListTargetsResponse`]
/// pattern).
///
/// `delegate` used to be fire-and-forget, and that is half of a reported bug: an
/// orchestration started by `dispatch --orchestration` could not delegate at all,
/// yet every `dot-agent-deck delegate` it ran printed nothing and exited 0. The
/// orchestrator therefore announced that its worker was working and waited
/// forever for a `work-done` that could not arrive. A delegation that reached
/// nobody has to be distinguishable from one that reached somebody, and the only
/// place that distinction exists is the daemon.
///
/// `error` is a routing failure that stopped the delegate outright (the sender is
/// not a pane the daemon holds a role for, or is not an orchestrator).
/// `unresolved_roles` is the partial case: the sender was fine, but one or more
/// `--to` roles matched no worker pane. They are kept separate so the message can
/// say which happened, and because they carry different verdicts: `error` means
/// nothing landed, while `unresolved_roles` alongside a non-empty `delivered` is
/// a delegate that HALF landed — see the `Delegate` arm of `main.rs`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DelegateResponse {
    /// Affirmative discriminator, always [`DELEGATE_RESPONSE_KIND`] on a reply
    /// this daemon wrote.
    ///
    /// PR #466 review: without it, success was *residual* rather than
    /// affirmative. Every other field is `#[serde(default)]`, so
    /// `from_str::<DelegateResponse>` succeeds on ANY JSON object — `{}`, or
    /// another verb's reply such as `{"seed":null}` — and yields empty
    /// `delivered`, empty `unresolved_roles`, no `error`: indistinguishable
    /// from a clean success. The one verb whose whole purpose is answering
    /// "did this land?" answered yes whenever it could not tell. A reply that
    /// does not carry this marker is now treated exactly like
    /// [`crate::hook::SocketReply::NoReply`] — a daemon we do not understand,
    /// which is not proof of failure but is not evidence of success either.
    ///
    /// `Option<String>` and `#[serde(default)]` on purpose: the field must
    /// deserialize to `None` when absent (that is the whole point), while the
    /// hand-written [`Default`] impl below stamps it on every response the
    /// daemon builds, including the `..Default::default()` early returns.
    #[serde(default)]
    pub kind: Option<String>,
    /// Roles whose dispatch was queued to a worker pane.
    ///
    /// "Queued to a pane that resolved at delegate time" is the exact claim —
    /// the fan-out is detached (see [`crate::state::AppState::handle_delegate`]),
    /// so no synchronous reply can promise the worker read it. Issue #524: a
    /// role whose worker exited without a close is still in the daemon's role
    /// maps, and is listed here only when it is `clear = true` — the dispatch
    /// respawns it and the fresh worker receives the task. Any other role whose
    /// workers have all exited is reported in [`Self::unresolved_roles`].
    #[serde(default)]
    pub delivered: Vec<String>,
    /// Roles named by `--to` that resolved to no worker pane in this
    /// orchestration, or (issue #524) only to panes whose worker has exited and
    /// is not respawned on delegate.
    #[serde(default)]
    pub unresolved_roles: Vec<String>,
    /// Set when the delegate could not be routed at all.
    ///
    /// Issue #580: also set when EVERY resolved role was refused as
    /// [`Self::busy`] and nothing was dispatched, carrying the same explanation
    /// the CLI prints. That is what makes the refusal loud on a CLI that predates
    /// `busy`: it reads `error`, and without it would see an empty `delivered`,
    /// an empty `unresolved_roles` and no error — a clean success.
    #[serde(default)]
    pub error: Option<String>,
    /// Issue #580: roles NOT dispatched because their worker still owes a
    /// `work-done` for an earlier delegation, and the caller did not pass
    /// `--supersede`. The daemon reads that from its commission ledger, not from
    /// the worker's status. A role listed here is absent from `delivered`.
    ///
    /// Additive on the hook socket, like every field of this reply: an older
    /// daemon never writes it, and an older CLI ignores it. The behaviour behind
    /// it is not additive — a delegate that used to be dispatched is now refused —
    /// which is `changelog.d/580.breaking.md`.
    #[serde(default)]
    pub busy: Vec<BusyWorker>,
    /// Issue #580: roles that WERE dispatched while their worker still owed a
    /// `work-done` — the supersession, reported instead of silent. Either the
    /// caller passed `--supersede`, or what was owed had been delegated by an
    /// orchestrator agent since replaced in its pane, which the successor is
    /// not refused over. A role listed here is also in `delivered`.
    #[serde(default)]
    pub superseded: Vec<BusyWorker>,
    /// Issue #714: resolved roles whose worker's card reads `Blocked` — its
    /// agent reported a provider usage-limit or credit error — whether the role
    /// was delivered or refused as [`Self::busy`]. A warning, never a refusal:
    /// the status is reported by the agent's own hooks or session log, which —
    /// like every hook-reported status — is not an input this daemon may
    /// authorize on (#601, #696), and a windowed limit may already have reset.
    ///
    /// Carries fixed data only — role, kind, age, reset — and never the text,
    /// which is agent-controlled and would land in the orchestrator's tool
    /// output. Additive on the hook socket like every field of this reply.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked: Vec<BlockedWorker>,
    /// PRD #1666 S5: the inbox id of each task message this delegate posted,
    /// one per worker pane it reached, so the orchestrator can follow each with
    /// `dot-agent-deck inbox list`. Additive on the hook socket.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub message_ids: Vec<String>,
    /// PRD #2662 M9g: what each worker started with a size got, in words.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sizes: Vec<String>,
    /// Issue #545: the worker pane each dispatched role resolved to, one entry
    /// per pane in fan-out order, so `delegate` can tell the orchestrator which
    /// worker the task was queued for. The same claim as [`Self::delivered`]:
    /// queued to a pane that resolved at delegate time, not yet read by it. Without it a delegate that reached the wrong
    /// worker was as silent as one that reached the right one, and the
    /// orchestrator found out only if the eventual report looked wrong.
    ///
    /// Additive on the hook socket like every field of this reply (that socket
    /// is not versioned by [`crate::daemon_protocol::PROTOCOL_VERSION`]): an
    /// older daemon never writes it, so the CLI prints no pane for it, and an
    /// older CLI ignores the key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delivered_panes: Vec<DeliveredPane>,
    /// Issue #929 (review R7): from an on-demand orchestration, the roles
    /// whose new instance did not start while another role's did, with why.
    /// Such a role is also in [`Self::unresolved_roles`], so a CLI that
    /// predates this field still reports it as reaching no worker; this one
    /// prints the reason instead. Additive on the hook socket like every
    /// field of this reply.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instance_start_failures: Vec<InstanceStartFailure>,
}

/// Issue #929: one role whose on-demand instance a delegate could not start.
/// See [`DelegateResponse::instance_start_failures`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceStartFailure {
    /// The `--to` role the instance was to be of.
    pub role: String,
    /// Why it did not start.
    pub error: String,
}

/// Issue #545: one worker pane a delegate was dispatched to. See
/// [`DelegateResponse::delivered_panes`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveredPane {
    /// The `--to` role the pane is registered for.
    pub role: String,
    /// The pane's `DOT_AGENT_DECK_PANE_ID` — the id `daemon status` prints in
    /// its PANE column and a worker's report names.
    pub pane_id: String,
    /// The inbox id of the task message queued for this pane, the same id
    /// [`DelegateResponse::message_ids`] carries for it.
    #[serde(default)]
    pub message_id: String,
}

/// Issue #714: one delegate target whose worker appears blocked by a provider
/// usage limit. See [`DelegateResponse::blocked`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedWorker {
    /// The `--to` role the worker pane is registered for.
    pub role: String,
    /// Which limit the agent reported.
    pub kind: crate::quota_block::BlockedKind,
    /// Whole seconds since the agent reported the block.
    #[serde(default)]
    pub blocked_for_secs: u64,
    /// Whole seconds until the provider said the limit resets, when it said
    /// and that moment is still ahead. Additive optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_in_secs: Option<u64>,
}

/// Issue #580: one worker that still owed a `work-done` when a delegate named
/// it. See [`DelegateResponse::busy`] and [`DelegateResponse::superseded`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusyWorker {
    /// The `--to` role the worker pane is registered for.
    pub role: String,
    /// Delegations to this worker that no `work-done` had been credited to,
    /// before this delegate.
    #[serde(default)]
    pub outstanding: u32,
    /// Age, in whole seconds, of the oldest of those delegations the daemon
    /// still tracks individually. Each expires on its own a fixed time after it
    /// was issued (issue #590), so this also says how long the refusal can last.
    #[serde(default)]
    pub oldest_age_secs: u64,
}

/// The value [`DelegateResponse::kind`] carries on every reply this daemon
/// writes. Bumping or renaming it would make every older CLI stop trusting the
/// reply and fall back to "delivered, unverifiable" — a safe degradation, but a
/// deliberate one.
pub const DELEGATE_RESPONSE_KIND: &str = "delegate";

impl Default for DelegateResponse {
    fn default() -> Self {
        Self {
            kind: Some(DELEGATE_RESPONSE_KIND.to_string()),
            delivered: Vec::new(),
            unresolved_roles: Vec::new(),
            error: None,
            busy: Vec::new(),
            superseded: Vec::new(),
            blocked: Vec::new(),
            message_ids: Vec::new(),
            sizes: Vec::new(),
            delivered_panes: Vec::new(),
            instance_start_failures: Vec::new(),
        }
    }
}

impl DelegateResponse {
    /// Whether this parsed reply positively identifies itself as a delegate
    /// response. See [`Self::kind`].
    pub fn is_delegate_reply(&self) -> bool {
        self.kind.as_deref() == Some(DELEGATE_RESPONSE_KIND)
    }
}

/// Signal sent by the orchestrator via `dot-agent-deck delegate`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DelegateSignal {
    pub pane_id: String,
    pub task: String,
    /// Role names to delegate to (one or more).
    pub to: Vec<String>,
    /// Issue #1077: the per-spawn hook capability token from the sender's
    /// `DOT_AGENT_DECK_PANE_CAPABILITY`, which is what ties this message to the pane
    /// `pane_id` names. The daemon resolves **token → record → pane** and
    /// refuses a message whose claimed pane is not the one the token was minted
    /// for, so a caller holding a valid token of its own still cannot name a
    /// sibling's pane. See [`crate::hook_provenance`] for the mechanism, and for
    /// the plain statement of what it does not defend against.
    ///
    /// **Additive on the hook socket, so it does NOT move
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`]** — that constant versions
    /// the ATTACH socket's framed wire, which this message never travels. An
    /// older daemon ignores the unknown key (no `deny_unknown_fields` here) and
    /// an older CLI omits it, which deserializes to `None`. The *meaning* of
    /// `None` is what changed across versions, not the shape: see
    /// `changelog.d/1077.breaking.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// Issue #580: dispatch even to a worker that still owes a `work-done` for
    /// an earlier delegation (`delegate --supersede`). Without it the daemon
    /// refuses that worker and reports it in [`DelegateResponse::busy`].
    ///
    /// Skipped when false, so a plain delegate serializes exactly as it did
    /// before this field existed. An older daemon ignores the key — and delivers
    /// regardless, which is what `--supersede` asks for anyway.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supersede: bool,
    /// PRD #2662 M9g: the size of the sandbox of a worker this delegate
    /// starts. Same gate as [`DispatchSignal::repository`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<crate::substrate::settings::SizeSettings>,
    pub timestamp: DateTime<Utc>,
}

/// Issue #1784: the version of [`DaemonMessage::DelegateAddendum`] this build
/// speaks. A sender requires equality
/// ([`HookCapabilitiesReply::delegate_addendum`]), never `>=`.
pub const DELEGATE_ADDENDUM: u32 = 1;

/// Issue #1784: an orchestrator adds to the task a worker is working on —
/// `dot-agent-deck delegate --addendum`. Sent only on a connection whose
/// [`HookCapabilitiesReply`] named [`DELEGATE_ADDENDUM`], and answered with one
/// [`DelegateAddendumReply`].
///
/// A message of its own, not a field on [`DelegateSignal`]: a daemon that
/// predates it ignores an unknown field, so it would read the addendum as a
/// fresh task and, on a `clear = true` worker, restart the worker for it — the
/// failure this verb exists to avoid. Additive on the unversioned hook socket,
/// so it does NOT move the attach `PROTOCOL_VERSION`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DelegateAddendumSignal {
    pub pane_id: String,
    /// The addendum's text, as `--task` or `--task-file` gave it.
    pub task: String,
    /// Role names whose worker's open task the addendum is for.
    pub to: Vec<String>,
    /// The sender's hook capability token, as on [`DelegateSignal::token`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub timestamp: DateTime<Utc>,
}

/// Issue #1784: one worker an addendum was posted to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddendumDelivery {
    /// The `--to` role the worker pane is registered for.
    pub role: String,
    /// The worker pane's `DOT_AGENT_DECK_PANE_ID`.
    pub pane_id: String,
    /// The id of the delegated task the addendum adds to, which the worker
    /// still reports with `work-done --task-id`.
    pub task_id: String,
    /// The addendum's own inbox message id.
    pub message_id: String,
}

/// Issue #1784: one role an addendum was not posted to, and why, in a sentence
/// the CLI prints.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddendumRefusal {
    pub role: String,
    pub reason: String,
}

/// The value [`DelegateAddendumReply::kind`] carries on every reply this
/// daemon writes. See [`DELEGATE_RESPONSE_KIND`] for why it is checked.
pub const DELEGATE_ADDENDUM_REPLY_KIND: &str = "delegate_addendum";

/// Issue #1784: the daemon's answer to a [`DaemonMessage::DelegateAddendum`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegateAddendumReply {
    /// Always [`DELEGATE_ADDENDUM_REPLY_KIND`] on a reply this daemon wrote.
    #[serde(default)]
    pub kind: Option<String>,
    /// The workers the addendum was posted to.
    #[serde(default)]
    pub delivered: Vec<AddendumDelivery>,
    /// Roles that resolved to a worker but were not sent the addendum.
    #[serde(default)]
    pub refused: Vec<AddendumRefusal>,
    /// Roles named by `--to` that resolved to no worker pane.
    #[serde(default)]
    pub unresolved_roles: Vec<String>,
    /// Set when the addendum could not be routed at all (the sender is not an
    /// orchestrator, or the provenance gate refused it).
    #[serde(default)]
    pub error: Option<String>,
}

impl Default for DelegateAddendumReply {
    fn default() -> Self {
        Self {
            kind: Some(DELEGATE_ADDENDUM_REPLY_KIND.to_string()),
            delivered: Vec::new(),
            refused: Vec::new(),
            unresolved_roles: Vec::new(),
            error: None,
        }
    }
}

impl DelegateAddendumReply {
    /// Whether this parsed reply positively identifies itself.
    pub fn is_addendum_reply(&self) -> bool {
        self.kind.as_deref() == Some(DELEGATE_ADDENDUM_REPLY_KIND)
    }
}

/// Signal sent by the orchestrator via `dot-agent-deck pane restart <role>`
/// (issue #868).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestartRoleSignal {
    pub pane_id: String,
    pub role: String,
    /// Restart even when the target pane's current agent hasn't crashed
    /// (`AgentRecord::crashed != Some(true)`). Without this, restarting a
    /// healthy pane is refused — the ordinary case is recovering a crashed
    /// worker, not interrupting a live one.
    pub force: bool,
    /// Issue #1077: the per-spawn hook capability token from the sender's
    /// `DOT_AGENT_DECK_PANE_CAPABILITY`, which is what ties this message to the pane
    /// `pane_id` names. The daemon resolves **token → record → pane** and
    /// refuses a message whose claimed pane is not the one the token was minted
    /// for, so a caller holding a valid token of its own still cannot name a
    /// sibling's pane. See [`crate::hook_provenance`] for the mechanism, and for
    /// the plain statement of what it does not defend against.
    ///
    /// **Additive on the hook socket, so it does NOT move
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`]** — that constant versions
    /// the ATTACH socket's framed wire, which this message never travels. An
    /// older daemon ignores the unknown key (no `deny_unknown_fields` here) and
    /// an older CLI omits it, which deserializes to `None`. The *meaning* of
    /// `None` is what changed across versions, not the shape: see
    /// `changelog.d/1077.breaking.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub timestamp: DateTime<Utc>,
}

/// The daemon's reply to a [`DaemonMessage::RestartRole`], one JSON line back
/// on the hook-socket connection (the [`GetSeedResponse`]/[`DelegateResponse`]
/// pattern).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestartRoleResponse {
    /// Affirmative discriminator, always [`RESTART_ROLE_RESPONSE_KIND`] on a
    /// reply this daemon wrote — see [`DelegateResponse::kind`] for why this
    /// must be checked rather than trusting an all-`#[serde(default)]`
    /// struct's ability to parse ANY JSON object, including another verb's
    /// reply or `{}` from an older daemon that doesn't know this verb.
    #[serde(default)]
    pub kind: Option<String>,
    pub restarted: bool,
    #[serde(default)]
    pub error: Option<String>,
}

/// The value [`RestartRoleResponse::kind`] carries on every reply this daemon
/// writes. See [`DELEGATE_RESPONSE_KIND`] for why this is a distinct value
/// checked on every parse rather than inferred from a plausible-looking body.
pub const RESTART_ROLE_RESPONSE_KIND: &str = "restart_role";

impl Default for RestartRoleResponse {
    fn default() -> Self {
        Self {
            kind: Some(RESTART_ROLE_RESPONSE_KIND.to_string()),
            restarted: false,
            error: None,
        }
    }
}

impl RestartRoleResponse {
    /// Whether this parsed reply positively identifies itself as a
    /// restart-role response. See [`Self::kind`].
    pub fn is_restart_role_reply(&self) -> bool {
        self.kind.as_deref() == Some(RESTART_ROLE_RESPONSE_KIND)
    }

    /// What `pane restart` prints when the restart of `role` failed. The
    /// reader is an agent, so what the error quotes from outside the deck
    /// keeps its frame.
    pub fn failure_line(&self, role: &str) -> String {
        format!(
            "Error: restart of role {role} failed: {}",
            self.error.as_deref().unwrap_or("unknown error")
        )
    }
}

/// Signal sent by the orchestrator via `dot-agent-deck pane spawn <role>`
/// (issue #868).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpawnRoleSignal {
    pub pane_id: String,
    pub role: String,
    /// Issue #1077: the per-spawn hook capability token from the sender's
    /// `DOT_AGENT_DECK_PANE_CAPABILITY`, which is what ties this message to the pane
    /// `pane_id` names. The daemon resolves **token → record → pane** and
    /// refuses a message whose claimed pane is not the one the token was minted
    /// for, so a caller holding a valid token of its own still cannot name a
    /// sibling's pane. See [`crate::hook_provenance`] for the mechanism, and for
    /// the plain statement of what it does not defend against.
    ///
    /// **Additive on the hook socket, so it does NOT move
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`]** — that constant versions
    /// the ATTACH socket's framed wire, which this message never travels. An
    /// older daemon ignores the unknown key (no `deny_unknown_fields` here) and
    /// an older CLI omits it, which deserializes to `None`. The *meaning* of
    /// `None` is what changed across versions, not the shape: see
    /// `changelog.d/1077.breaking.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub timestamp: DateTime<Utc>,
}

/// The daemon's reply to a [`DaemonMessage::SpawnRole`], one JSON line back on
/// the hook-socket connection (the [`RestartRoleResponse`] pattern).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpawnRoleResponse {
    /// Affirmative discriminator, always [`SPAWN_ROLE_RESPONSE_KIND`] on a
    /// reply this daemon wrote — see [`DelegateResponse::kind`] for why this
    /// must be checked rather than trusting an all-`#[serde(default)]`
    /// struct's ability to parse ANY JSON object.
    #[serde(default)]
    pub kind: Option<String>,
    pub spawned: bool,
    #[serde(default)]
    pub error: Option<String>,
}

/// The value [`SpawnRoleResponse::kind`] carries on every reply this daemon
/// writes. See [`DELEGATE_RESPONSE_KIND`] for why this is a distinct value
/// checked on every parse rather than inferred from a plausible-looking body.
pub const SPAWN_ROLE_RESPONSE_KIND: &str = "spawn_role";

impl Default for SpawnRoleResponse {
    fn default() -> Self {
        Self {
            kind: Some(SPAWN_ROLE_RESPONSE_KIND.to_string()),
            spawned: false,
            error: None,
        }
    }
}

impl SpawnRoleResponse {
    /// Whether this parsed reply positively identifies itself as a
    /// spawn-role response. See [`Self::kind`].
    pub fn is_spawn_role_reply(&self) -> bool {
        self.kind.as_deref() == Some(SPAWN_ROLE_RESPONSE_KIND)
    }
}

/// Daemon → attached-TUI broadcast (PRD #76 M2.17). The daemon publishes
/// one of these per ingested hook event; subscribers receive them as
/// `KIND_EVENT` frames on the attach socket.
///
/// PRD #93 round-5: the `Delegate` / `WorkDone` variants used to ride this
/// channel too, because the daemon couldn't validate or dispatch them
/// locally in external-daemon mode (the role map lived on the TUI side).
/// The daemon now owns the role map and the PTY registry, so it dispatches
/// those signals directly into the target pane's PTY — no broadcast hop,
/// no replay buffer, no salvage. Only hook events keep using this channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum BroadcastMsg {
    /// A hook event (existing M2.17 wire shape, now wrapped).
    #[serde(rename = "event")]
    Event(AgentEvent),
    /// A daemon-spawned ORCHESTRATION (`dispatch --orchestration`, a scheduled
    /// fire),
    /// pushed to already-attached TUIs so they can build the orchestration tab
    /// LIVE — mid-session, with no reconnect. The single-agent live-surface
    /// path (a synthetic [`EventType::SessionStart`] painted as a flat
    /// dashboard card by [`crate::state::AppState::apply_event`]) cannot
    /// reconstruct a multi-role tab, and orchestration tabs were previously
    /// rebuilt ONLY at TUI hydration (startup / reconnect). This variant
    /// carries the structural membership the TUI's
    /// `open_orchestration_tab_with_existing_role_panes` machinery needs to
    /// build the tab on the fly.
    ///
    /// Adding this variant changes the `KIND_EVENT` payload schema (an older
    /// peer would mis-parse the new `kind` tag), so it bumps
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`].
    #[serde(rename = "orchestration_surface")]
    OrchestrationSurface(OrchestrationSurface),
    /// Issue #717: a dispatched worktree that a tab close LEFT ON DISK, pushed
    /// to attached TUIs so the user is told their uncommitted work was saved
    /// and where.
    ///
    /// This is the authoritative half of the report, and it has to travel as a
    /// broadcast because of WHEN it is decided: the cleanup runs detached, after
    /// `close_agent` reaped the agent and after the pane and its card were
    /// destroyed. There is no card left to put it on — which is exactly why
    /// issue #424's `DeliveryNotice` cannot carry it (its pane-ownership guard
    /// drops a report for an agent that no longer owns the pane) — and no
    /// request left to answer, since the close was acknowledged long before the
    /// `git status` finished.
    ///
    /// Adding this variant changes the `KIND_EVENT` payload schema, the same
    /// class of change as `OrchestrationSurface` above, so it rides the same
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`] bump as the request variant
    /// it ships with.
    #[serde(rename = "worktree_kept")]
    WorktreeKept(crate::worktree::KeptWorktree),
    /// PRD #1666 S3: a message in an agent's inbox changed state — posted
    /// (`queued`), taken (`fetched`), handed back (`queued` again),
    /// acknowledged, or found undeliverable (its agent exited, or it was taken
    /// too many times without an acknowledgement). Sent for every change, so a
    /// client can follow one message from post to delivery.
    ///
    /// A new `kind`, which is one of the reasons PRD #1666 moved
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`] to 11; a client from before
    /// it reads the tag as [`Self::Unknown`].
    #[serde(rename = "inbox")]
    Inbox(InboxNotice),
    /// PRD #1666 §2.8 (auditor R9S-A01): a new agent generation took a pane —
    /// a first start, a `clear = true` respawn, a `pane restart`, a re-created
    /// pane — with its inbox as it stood then. Sent under the lock every
    /// [`Self::Inbox`] notice is sent under, so the account it carries covers
    /// each notice for the pane before it and none after, as a card-surfacing
    /// start's does ([`SURFACED_INBOX_METADATA_KEY`]). A client that keeps an
    /// account of the pane takes this as its new one, and notices naming the
    /// generation it replaced change nothing from here on.
    ///
    /// No [`crate::daemon_protocol::PROTOCOL_VERSION`] bump, for
    /// [`Self::HookBinaryNotice`]'s reason: a client that can attach to a v11
    /// daemon reads an unknown kind as [`Self::Unknown`].
    #[serde(rename = "inbox_handover")]
    InboxHandover(InboxHandover),
    /// Issue #1637: the daemon's hook-binary notices changed — an agent's
    /// hooks were seen running an older `dot-agent-deck`, or stopped doing so.
    /// Carries the whole current list, which replaces what a client holds.
    ///
    /// No [`crate::daemon_protocol::PROTOCOL_VERSION`] bump: every client that
    /// can attach to a v10 daemon carries [`Self::Unknown`] (it first shipped in
    /// v0.40.0, before v10 in v0.41.0), so an older client decodes this as
    /// `Unknown` and the stream survives.
    ///
    /// The list rides in a struct, not as the variant's own payload: this enum
    /// is internally tagged, and serde cannot serialize a tagged newtype
    /// variant whose payload is a sequence — the frame failed to encode and no
    /// client ever received it.
    #[serde(rename = "hook_binary_notice")]
    HookBinaryNotice(crate::hook_binary::HookBinaryNotices),
    /// PRD #1666 part 3 (Q35-20e): what a pane's card says of the typing the
    /// deck holds for its current agent generation changed — a hold began
    /// showing (300 ms after it began), its cause changed (5 s after it
    /// began, or as the check moved), it ended, or the generation took the pane
    /// from one whose held typing was discarded. Carries the whole state,
    /// which replaces what a client holds for that generation. Sent on a
    /// change of what the card shows, and once more for every pane, changed
    /// or not, 30 s after a pass a display notice woke the watcher
    /// ([`crate::agent_pty::watch_input_held`], R-E-U3-03); not otherwise
    /// while it stays the same. So a lost or stale one is corrected by the
    /// pane's next display change, by a resubscription's snapshot, or by
    /// that repeat.
    ///
    /// No [`crate::daemon_protocol::PROTOCOL_VERSION`] bump, for
    /// [`Self::HookBinaryNotice`]'s and [`Self::InboxHandover`]'s reason: every
    /// client that can attach to this protocol version reads an unknown kind
    /// as [`Self::Unknown`]. A TUI that predates it ignores it; a desktop that
    /// predates it re-reads its agent list, which carries
    /// [`crate::agent_pty::AgentRecord::input_held`] it does not read either.
    #[serde(rename = "input_held")]
    InputHeld(InputHeldUpdate),
    /// Issue #2330: the daemon's pending in-deck approval requests changed —
    /// one was raised by a refused start, answered in a client, or settled
    /// because the orchestration was approved or its text changed. Carries the
    /// whole list, which replaces what a client holds when its revision is
    /// newer.
    ///
    /// No [`crate::daemon_protocol::PROTOCOL_VERSION`] bump, for
    /// [`Self::HookBinaryNotice`]'s reason: every client that can attach to
    /// this protocol version reads an unknown kind as [`Self::Unknown`]. A
    /// client acts on it only from a daemon that advertises
    /// [`crate::daemon_protocol::CAP_TRUST_REQUESTS`].
    #[serde(rename = "trust_requests")]
    TrustRequests(crate::daemon_protocol::TrustRequestList),
    /// PRD #1886 (design 7.6): the one-time "Let agents stop the deck?"
    /// question changed: raised by an agent's stop, or answered in a client.
    /// Carries the whole state, which replaces what a client holds when its
    /// revision is newer. Sent only to an event subscription that asked for
    /// it (`agent_permissions`), which a client does only of a daemon that
    /// advertises [`crate::daemon_protocol::CAP_AGENT_PERMISSIONS`]; an older
    /// client reads the tag as [`Self::Unknown`] in any case.
    #[serde(rename = "agent_permissions")]
    AgentPermissions(crate::agent_permissions::AgentPermissionState),
    /// Issue #1965: an orchestration role's agent exited on its own, and this
    /// is how its pane ended and what it last showed. Sent once per exited
    /// generation, when its pane's reader has settled it, so a client can
    /// show which role died and why without waiting for its next listing.
    /// `ListAgents`' `ended_roles` carries the same record for a client that
    /// connects later.
    ///
    /// Additive, so no `PROTOCOL_VERSION` bump: a client predating it reads the
    /// tag as [`Self::Unknown`] and the stream survives.
    #[serde(rename = "role_ended")]
    RoleEnded(crate::ended_role::EndedRole),
    /// PRD #1790 PR C: the daemon decided, from an agent's first report,
    /// whether its launch came through the deck's launcher — so whether it
    /// will come back after a restart ([`crate::launch_mark`]). The same value
    /// rides that agent's record ([`crate::agent_pty::AgentRecord::restore_warning`])
    /// for a client that lists it later.
    ///
    /// Additive, so no `PROTOCOL_VERSION` bump: a client predating it reads the
    /// tag as [`Self::Unknown`] and the stream survives.
    #[serde(rename = "restore_warning")]
    RestoreWarning(crate::launch_mark::RestoreWarningNotice),
    /// PRD #2662 M2: an agent running in Substrate changed link state
    /// (starting, connected, reconnecting, link lost). Sent once when the
    /// agent is published and on each change, so a client can badge the
    /// pane without listing again; the same value rides the agent's record
    /// ([`crate::agent_pty::AgentRecord::placement`]).
    ///
    /// Additive, so no `PROTOCOL_VERSION` bump: a client predating it reads
    /// the tag as [`Self::Unknown`] and the stream survives.
    #[serde(rename = "placement")]
    Placement(crate::agent_pty::PlacementNotice),
    /// PR #2660 fix24: an agent's display name was set through the daemon
    /// ([`crate::daemon_protocol::AttachRequest::SetAgentLabel`]), by any
    /// client: the desktop app's Rename, or a TUI's. Sent only on a
    /// subscription that asked for it (`agent_labels`), which a client asks
    /// for only when the daemon's `Hello` advertised
    /// [`crate::daemon_protocol::CAP_AGENT_LABEL_EVENTS`], so no older reader
    /// is sent one and no `PROTOCOL_VERSION` bump. A reader of a build with
    /// [`Self::Unknown`] that were sent one anyway would ignore it.
    #[serde(rename = "agent_label")]
    AgentLabel(AgentLabelUpdate),
    /// A `kind` tag this build has never heard of (issue #801 item 3, applied
    /// by PRD #741 M8).
    ///
    /// # Why a catch-all here is worth more than one anywhere else
    ///
    /// This is a **push**. The client never asked for the message, so no
    /// capability negotiation can help it: `AttachResponse::capabilities`
    /// answers "may I call this verb", and a broadcast is not a verb. And the
    /// failure is not confined to the message — `serde_json::from_slice` over a
    /// `KIND_EVENT` payload with an unknown tag fails the **whole frame**, which
    /// `EventSubscription::next_event` returns as an `io::Error`, which every
    /// caller treats as the stream ending. So one unrecognised broadcast took
    /// the entire event subscription down and left the client reconnecting in a
    /// loop, on a daemon that was working perfectly.
    ///
    /// That is the exact shape of the two bumps this project has already paid
    /// for — 4 → 5 for `AgentType::Pi` and 6 → 7 for `ShellBusy`/`ShellIdle`,
    /// both new-daemon/old-client, both a mid-session decode crash rather than a
    /// missing feature — and both were closed for their own enum by the same
    /// retrofit. [`AgentType`] and [`EventType`] carry it; the enum that WRAPS
    /// them did not, so a new *variant* of this type still had the old
    /// behaviour.
    ///
    /// # What a reader should do with one
    ///
    /// Nothing, except not die. The variant carries no payload — serde's
    /// `other` is only available on a unit variant — so there is nothing to act
    /// on, which is the honest answer: the message meant something this build
    /// cannot know. A reader that keeps derived state (the desktop's
    /// `AgentView`, the TUI's `AppState`) should treat it as "something changed
    /// that I could not interpret" and re-read whatever authoritative list it
    /// has, rather than assuming nothing happened.
    ///
    /// # It is deserialize-only in practice
    ///
    /// `#[serde(other)]` governs decoding; nothing in this repo ever constructs
    /// this variant, so it never reaches the wire. It is not a new message kind
    /// and `PROTOCOL_VERSION` does not move for it — the change makes this
    /// client *tolerant* of tags it does not know, which is the opposite of a
    /// wire change.
    ///
    /// # And what it does NOT buy
    ///
    /// Nothing for already-released binaries, which predate it — exactly as
    /// [`AgentType`]'s retrofit bought nothing for pre-Pi readers. It is what
    /// makes the NEXT `BroadcastMsg` variant additive.
    #[serde(other)]
    Unknown,
}

/// PR #2660 fix24: the payload of [`BroadcastMsg::AgentLabel`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentLabelUpdate {
    /// The agent the label is now on.
    pub agent_id: String,
    /// Its pane (`DOT_AGENT_DECK_PANE_ID`), when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<String>,
    /// The display name the daemon now holds for it; absent when it was
    /// cleared, so the agent goes back to its default name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

/// PRD #1666 part 3 (Q35-20e): the payload of [`BroadcastMsg::InputHeld`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InputHeldUpdate {
    /// The pane whose card it is.
    pub pane_id: String,
    /// The agent generation it is about: a client that has moved the pane's
    /// account past it ignores it.
    pub agent_id: String,
    /// The typing the deck holds for that generation, once it shows; absent
    /// when nothing is shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_held: Option<crate::inbox_display::InputHeld>,
    /// Typing one of the pane's earlier generations held was discarded when
    /// it retired; absent once a person's keystroke reached the pane after
    /// it. A retirement that held nothing leaves it (efix review U3-e).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_discarded: Option<crate::inbox_display::InputDiscarded>,
}

/// PRD #1666 §2.8: the payload of [`BroadcastMsg::InboxHandover`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InboxHandover {
    /// The pane the generation took.
    pub pane_id: String,
    /// The generation that took it.
    pub agent_id: String,
    /// That generation's inbox in the pane when it took it.
    pub summary: crate::inbox_hub::InboxSummary,
}

/// PRD #1666 S3: the payload of [`BroadcastMsg::Inbox`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxNotice {
    /// The pane the message is addressed to.
    pub pane_id: String,
    /// The agent generation the message is bound to, when it is bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub message_id: String,
    /// The one-line subject, for a card or a status line.
    pub subject: String,
    /// Who the message is from, as the agent sees it labelled.
    pub from_label: String,
    /// The state the message is in now.
    pub state: crate::inbox::StateName,
    /// Why, when `state` is `undeliverable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<crate::inbox::UndeliverableReason>,
    /// PRD #1666 S11: an offered job LEFT this pane — released, expired or
    /// never taken — and `state` is where the job went, not this pane's. A
    /// client stops counting it for the pane. Additive: a client that does not
    /// know it reads the job as still queued here, as before it existed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub returned: bool,
    /// PR #1735 fifth review (R5): with [`Self::wake_update`], whether
    /// nothing has woken this pane's agent for its waiting messages now; the
    /// card shows them as waiting to wake while it holds. Additive: a client
    /// that does not know it shows them as queued.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wake_stalled: bool,
    /// PR #1735 fifth review (B-03, B-04): this notice reports the agent's
    /// wake stall ([`Self::wake_stalled`]) and nothing else — the message it
    /// names (the one the stall, or the hold, was last recorded against) did
    /// not change state,
    /// and `state` repeats the state it is in. Every change of the stall is
    /// sent as one of these, its end included, so a client follows the stall
    /// from them and the summary alone. Additive, as `wake_stalled` is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wake_update: bool,
    /// PRD #1666 part 3, round 5-wake (plan §5.2): with [`Self::wake_update`],
    /// why the deck holds the doorbell for this pane's agent's waiting
    /// messages now, if it says. Every wake update a deck that knows this
    /// field sends carries both it and the current [`Self::wake_stalled`], so a
    /// client that reads only the stall keeps it right. Additive: a client
    /// that does not know it ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_hold: Option<crate::inbox_display::WakeHold>,
    /// PRD #1666 part 3 (Q35, OQ1): with [`Self::wake_hold`] `cannot_check`,
    /// or `cannot_type` for a Codex the deck can't safely type into (issue
    /// #2956), why; sent and cleared with it, so a later hold never inherits an
    /// earlier one's path. Additive: a client that does not know it ignores
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_detail: Option<crate::inbox_display::HoldDetail>,
    /// PRD #1666 §6.5: this notice carries the pane's whole card notices
    /// ([`Self::notices`]) and nothing else, as [`Self::wake_update`] carries
    /// the wake stall: a client replaces what it holds for the pane with
    /// them. Additive: a client that does not know it ignores them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub attention_update: bool,
    /// Reviewer R9Q-03: `state` is `queued` because the message went back to
    /// the queue from being taken — a hand-back, not a new post — so a client
    /// whose account of the pane counted it as taken, without having seen it
    /// yet, does not count it again. Additive: a client that does not know it
    /// reads every unseen queued message as new, as before it existed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub requeued: bool,
    /// PRD #1666 part 3, round 5 (plan D10): what the message is, when it is
    /// a report or a dispatch result, so a client moves the task or unit it
    /// names by id. Additive: a client that does not know it ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<crate::report_recovery::ReportProvenance>,
    /// PRD #1666 part 3, round 5-wake (plan rev 2 §6): with `reason`
    /// `agent_exited`, what the deck observed ending the generation's pane.
    /// Additive: absent from an older deck, ignored by an older client, and a
    /// kind this build does not know reads as
    /// [`crate::inbox_display::PaneTermination::Unknown`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termination: Option<crate::inbox_display::PaneTermination>,
    #[serde(flatten, default)]
    pub notices: crate::inbox_hub::InboxCardNotices,
}

/// The structural membership of a daemon-spawned orchestration,
/// pushed to attached TUIs (via [`BroadcastMsg::OrchestrationSurface`]) so they
/// can build the orchestration tab live. Mirrors what the hydration partition
/// (`OrchestrationHydrationBucket`) reconstructs from per-pane
/// [`crate::agent_pty::TabMembership`] records at reconnect — but for a spawn
/// that happens WHILE a TUI is attached.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OrchestrationSurface {
    /// Canonical orchestration name — the tab IDENTITY and (absent a
    /// `display_title`) the tab-strip LABEL.
    pub name: String,
    /// Absolute orchestration cwd shared by every role pane — the tab's cwd and
    /// the hydration partition's bucket key.
    pub cwd: String,
    /// Optional user-facing tab title; `None` falls back to `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_title: Option<String>,
    /// Issue #868: the PRD #140 per-tab orchestration id, when the producer
    /// has one — additive, so an older daemon's surface carries `None`. `TabManager::orchestration_tab_index_for` requires this
    /// to match a candidate tab's own stored id whenever BOTH sides carry one,
    /// rather than falling back to the bare `(cwd, name)` tuple, which cannot
    /// tell two same-named same-cwd orchestration instances apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestration_id: Option<String>,
    /// The spawned role panes, in role order.
    pub roles: Vec<OrchestrationSurfaceRole>,
    /// Issue #1395 item 1: the per-publish orchestrator context file this
    /// orchestration's start role was started with — the live-surface analogue
    /// of [`crate::agent_pty::AgentRecord::orchestrator_context_path`], filled
    /// by the daemon from what it recorded
    /// ([`crate::state::AppState::orchestration_context_paths`]), never from a
    /// value the request carried. Present only on a surface that carries the start
    /// role; the TUI sets it on the tab so compaction and `/clear` re-arm from
    /// the tab's own file, and a later surface without it leaves the tab's path
    /// alone. The TUI accepts it only when it names a per-publish file directly
    /// under this surface's own `cwd` (`agent_pty::is_own_context_path`) and
    /// otherwise treats it as `None`.
    ///
    /// `None` from a daemon predating the field, for a surface of non-start
    /// roles, and for a start the daemon holds no file for — the TUI then keeps
    /// the fixed-path mirror fallback. Additive optional, so an older TUI
    /// ignores it and no `PROTOCOL_VERSION` bump is needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_path: Option<String>,
}

/// One role pane of a live-surfaced orchestration (see [`OrchestrationSurface`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OrchestrationSurfaceRole {
    /// The `DOT_AGENT_DECK_PANE_ID` the daemon tagged the pane with — reused as
    /// the TUI-side local pane id so hook events keep routing correctly. The TUI
    /// attaches to the live PTY by resolving THIS pane id through `list_agents`
    /// (see `EmbeddedPaneController::hydrate_pane`), not by a registry agent id —
    /// so no `agent_id` rides on the wire.
    pub pane_id: String,
    /// Position of this role in the orchestration config's `roles`.
    pub role_index: usize,
    /// Role name (e.g. `orchestrator`, `worker`).
    pub role_name: String,
    /// Whether this is the start (orchestrator) role.
    pub is_start_role: bool,
    /// Issue #929 (review on PR #2778, F8): the pane holds an on-demand
    /// instance the daemon started (`reviewer-2` at `reviewer`'s index), so a
    /// client gives it a slot of its own without needing the project's config
    /// file to say the orchestration is on-demand. Additive optional: an older
    /// client ignores it and an older daemon sends none, so no
    /// `PROTOCOL_VERSION` bump.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_demand_instance: bool,
}

/// PRD #220: signal sent by an agent via `dot-agent-deck dispatch`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchSignal {
    pub pane_id: String,
    pub name: String,
    #[serde(default)]
    pub task: Option<String>,
    /// PRD #220: the shape the USER chose for this unit — `single` for one
    /// agent, `orchestration[:name]` for a team. Absent means "whatever the
    /// dispatched worktree's config implies", the pre-selector behaviour.
    ///
    /// `#[serde(default)]` keeps this additive: an older daemon that never knew
    /// the field is unaffected (it rejects the whole `dispatch` variant anyway),
    /// and an older CLI omitting it still deserializes against a newer daemon.
    /// So the hook-socket shape is unchanged and `PROTOCOL_VERSION` does not move.
    #[serde(default)]
    pub shape: Option<DispatchShape>,
    /// Issue #1077: the per-spawn hook capability token from the sender's
    /// `DOT_AGENT_DECK_PANE_CAPABILITY`, which is what ties this message to the pane
    /// `pane_id` names. The daemon resolves **token → record → pane** and
    /// refuses a message whose claimed pane is not the one the token was minted
    /// for, so a caller holding a valid token of its own still cannot name a
    /// sibling's pane. See [`crate::hook_provenance`] for the mechanism, and for
    /// the plain statement of what it does not defend against.
    ///
    /// **Additive on the hook socket, so it does NOT move
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`]** — that constant versions
    /// the ATTACH socket's framed wire, which this message never travels. An
    /// older daemon ignores the unknown key (no `deny_unknown_fields` here) and
    /// an older CLI omits it, which deserializes to `None`. The *meaning* of
    /// `None` is what changed across versions, not the shape: see
    /// `changelog.d/1077.breaking.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// Issue #2172: the command a single-agent unit runs (`dispatch
    /// --command`), ahead of the dispatcher's own and every fallback — see
    /// [`crate::dispatch::resolve_single_unit_launch`].
    ///
    /// **Additive optional on the hook socket, so it does NOT move
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`]**, but it is not safe to
    /// send to any daemon: one that predates it ignores the unknown key and
    /// starts the dispatcher's command instead, the opposite of what was asked.
    /// So a sender includes it (or [`Self::agent`]) only on a connection whose
    /// [`HookCapabilitiesReply::dispatch_launch`] named [`DISPATCH_LAUNCH`]
    /// ([`crate::hook::send_dispatch_with_launch`]). Absent, the dispatch is
    /// byte-for-byte the one an older CLI sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Issue #2172: the agent [`Self::command`] launches (`dispatch --agent`),
    /// by the names a role's `agent = "…"` takes. Alone, the unit runs that
    /// agent's default command. Same gate as [`Self::command`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// PRD #468: `dispatch --dir <path>` — the existing directory to start the
    /// unit in, as an absolute path the CLI resolved. Present, the daemon
    /// creates no worktree and registers nothing for removal
    /// ([`crate::dispatch::handle_dispatch_at`]); absent, it cuts a worktree
    /// from the caller's `HEAD` as every dispatch did before.
    ///
    /// **Additive optional on the hook socket, so it does NOT move
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`].** A daemon that predates it
    /// ignores the key and cuts a fresh worktree instead. The maintainer decided
    /// on 2026-11-04 not to gate on that (the CLI and the daemon are upgraded
    /// together), so unlike [`Self::command`] it is sent without asking the
    /// daemon first, and that case is no `.breaking.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// PRD #2662 M9g: the repository the unit starts from, on a deck in a
    /// cluster. A daemon that predates it ignores the key and would dispatch
    /// something else, so a sender includes it (or [`Self::size`]) only on a
    /// connection whose [`HookCapabilitiesReply::repository_dispatch`] named
    /// [`REPOSITORY_DISPATCH`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<crate::substrate::repository::RepositorySource>,
    /// The size of the sandbox of each of the unit's agents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<crate::substrate::settings::SizeSettings>,
    pub timestamp: DateTime<Utc>,
}

/// PRD #220: the wire form of the user's single-vs-orchestration choice.
///
/// Its own type rather than a bare string so an unrecognised value fails at
/// deserialization instead of being silently read as "use the default" — the
/// selector exists to remove exactly that class of surprise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DispatchShape {
    /// One agent, even where the dir defines `[[orchestrations]]`.
    SingleAgent,
    /// A full orchestration; `name` absent = the dir's first.
    Orchestration {
        #[serde(default)]
        name: Option<String>,
    },
}

/// Issue #1383: payload of [`DaemonMessage::Ack`], sent by a worker via
/// `dot-agent-deck ack <delivery-id>`.
///
/// Deliberately carries NO `session_id`, `agent_type`, `event_type` or
/// `timestamp`: an older daemon that does not know the `ack` tag falls back to
/// decoding the line as an [`AgentEvent`], and those are the fields that decode
/// requires. Without them the line is rejected as malformed instead of being
/// ingested as a status event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AckSignal {
    pub pane_id: String,
    /// The inbox message id (`m-…`, [`crate::inbox::is_valid_message_id`]).
    /// Validated by the daemon before any lookup or log line. Named
    /// `delivery_id` on the wire since issue #1383's delivery ids, which PRD
    /// #1666 retired.
    pub delivery_id: String,
    /// The sender's `DOT_AGENT_DECK_AGENT_ID`, so an older generation's ack cannot
    /// stop a newer generation's retry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// The hook capability token; see [`WorkDoneSignal::token`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

// ---------------------------------------------------------------------------
// PRD #1666: the inbox verbs on the hook socket
// ---------------------------------------------------------------------------
//
// Additive on the unversioned hook socket. Like [`AckSignal`], none of these
// payloads carries an [`AgentEvent`]'s required fields, so an older daemon that
// does not know the tag rejects the line as malformed and answers nothing —
// which every caller reads as "no inbox here".

/// The agent-side component speaking for an agent's inbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxComponent {
    /// `dot-agent-deck inbox wait --agent claude-code`, run by Claude Code's
    /// `asyncRewake` hook.
    ClaudeWaiter,
    /// The deck's synchronous Claude Code hook.
    ClaudeHooks,
    #[serde(rename = "opencode_plugin")]
    OpenCodePlugin,
    /// PRD #1666 S8: OpenCode's server plugin, armed only in `opencode
    /// --mini`, where no TUI plugin loads. Its stream may ask the daemon to
    /// nudge the pane into repainting ([`InboxStreamControl::repaint`]).
    #[serde(rename = "opencode_mini")]
    OpenCodeMini,
    PiExtension,
    CodexHooks,
    /// PRD #211: the deck's Antigravity CLI (`agy`) hook. Its `SessionStart`
    /// announces it with turn-end wake; its `PreInvocation` answers a doorbell
    /// line and its `Stop` hands over at a turn's end, both as one-shot
    /// receivers. Additive: a reader older than it decodes it to
    /// [`InboxComponent::Other`].
    AntigravityHooks,
    /// A value a later CLI added. Read so a new component does not make the
    /// whole request unparseable.
    #[serde(other)]
    Other,
}

impl InboxComponent {
    /// How much one hand-over to this component may carry, framing included.
    /// Claude caps hook output at 10,000 characters. Codex middle-truncates a
    /// hook's text at about 2,500 tokens and spills the whole of it to a
    /// group-readable file, so its budget is counted in UTF-8 bytes, which
    /// stay under that for prose and code (PRD #1666 S7). Antigravity's hooks
    /// print their hand-over inside JSON too: measured on `agy` 1.5.9, a `Stop`
    /// `reason` is cut from its end at about 48 KB, and the ceiling of a
    /// `PreInvocation` injection was not measured, so its budget is a third of
    /// that, in UTF-8 bytes of the whole JSON (PRD #211).
    pub fn inline_budget(self) -> InboxBudget {
        match self {
            InboxComponent::ClaudeWaiter | InboxComponent::ClaudeHooks => InboxBudget::Chars(9_000),
            InboxComponent::CodexHooks => InboxBudget::Bytes(6_000),
            InboxComponent::AntigravityHooks => InboxBudget::Bytes(16_000),
            InboxComponent::OpenCodePlugin
            | InboxComponent::OpenCodeMini
            | InboxComponent::PiExtension
            | InboxComponent::Other => InboxBudget::Chars(64 * 1024),
        }
    }
}

/// PRD #1666 S7: a hand-over's size limit, in the unit the receiving agent
/// counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxBudget {
    Chars(usize),
    /// UTF-8 bytes.
    Bytes(usize),
    /// PRD #1666 part 3 (H4): UTF-8 bytes once escaped as a JSON string's
    /// contents ([`json_escaped_len`]), for a hand-over printed inside a hook's
    /// JSON (Codex's): the whole output, its escaping included, has to fit.
    JsonBytes(usize),
}

/// The bytes `c` takes inside a JSON string as `serde_json` writes it: a
/// quote, a backslash and the short control escapes take two, another
/// control character six (`\u00XX`), anything else its UTF-8 length.
fn json_escaped_char_len(c: char) -> usize {
    match c {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        c if (c as u32) < 0x20 => 6,
        c => c.len_utf8(),
    }
}

/// The bytes `text` takes inside a JSON string as `serde_json` writes it,
/// without the quotes around it.
pub fn json_escaped_len(text: &str) -> usize {
    text.chars().map(json_escaped_char_len).sum()
}

impl InboxBudget {
    /// The size of `text` in this budget's unit.
    pub fn measure(self, text: &str) -> usize {
        match self {
            InboxBudget::Chars(_) => text.chars().count(),
            InboxBudget::Bytes(_) => text.len(),
            InboxBudget::JsonBytes(_) => json_escaped_len(text),
        }
    }

    pub fn limit(self) -> usize {
        match self {
            InboxBudget::Chars(n) | InboxBudget::Bytes(n) | InboxBudget::JsonBytes(n) => n,
        }
    }

    /// This budget less what `text` takes, in the same unit.
    pub fn less(self, text: &str) -> Self {
        let rest = self.limit().saturating_sub(self.measure(text));
        match self {
            InboxBudget::Chars(_) => InboxBudget::Chars(rest),
            InboxBudget::Bytes(_) => InboxBudget::Bytes(rest),
            InboxBudget::JsonBytes(_) => InboxBudget::JsonBytes(rest),
        }
    }

    /// The longest prefix of `text` within `max` of this budget's unit, cut at
    /// a character boundary.
    pub fn head(self, text: &str, max: usize) -> &str {
        let end = match self {
            InboxBudget::Chars(_) => text.char_indices().nth(max).map_or(text.len(), |(i, _)| i),
            InboxBudget::Bytes(_) => {
                let mut end = max.min(text.len());
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                end
            }
            InboxBudget::JsonBytes(_) => {
                let mut used = 0;
                text.char_indices()
                    .find(|(_, c)| {
                        used += json_escaped_char_len(*c);
                        used > max
                    })
                    .map_or(text.len(), |(i, _)| i)
            }
        };
        &text[..end]
    }
}

/// How an [`DaemonMessage::InboxWait`] connection consumes messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxWaitMode {
    /// Single use: one batch, then the connection ends (Claude's waiter).
    Once,
    /// Long-lived: a receipt receiver's hand-overs, with its controls
    /// ([`InboxStreamControl`]) written back on the same connection. Served
    /// only for a component the receipt policy covers.
    Stream,
}

/// What an [`DaemonMessage::InboxAnnounce`] says the agent can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxWake {
    /// A component that wakes the agent itself (a waiter or plugin will arm).
    Native,
    /// Content is handed over at the end of a turn (Codex `Stop`).
    TurnEnd,
    /// Only the doorbell reaches this agent.
    DoorbellOnly,
}

/// Who is fetching in an [`DaemonMessage::InboxFetch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxFetchConsumer {
    /// `dot-agent-deck inbox fetch`.
    Cli,
    /// A turn-end hook (Codex `Stop`).
    TurnEndHook,
    /// A hook injecting the content after the doorbell (Claude
    /// `UserPromptSubmit`).
    DoorbellHook,
}

/// The hook's own session details, passed through for the log and for the
/// daemon's `/clear` bookkeeping.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxWaitSession {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

/// Payload of [`DaemonMessage::InboxWait`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxWaitRequest {
    pub pane_id: String,
    /// The caller's `DOT_AGENT_DECK_AGENT_ID`. The daemon acts on the agent the
    /// token attests and refuses a request naming another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub component: InboxComponent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_version: Option<String>,
    pub mode: InboxWaitMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<InboxWaitSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// PRD #1666 §11: the integration the hand-over component declares
    /// (`--adapter-integration`), forwarded by the watcher apart from its own
    /// version. A component the receipt policy covers is refused below
    /// [`crate::inbox_hub::ADAPTER_INTEGRATION_FLOOR`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter_integration: Option<u32>,
    /// PRD #1666 §4: this stream only carries the component's doorbell
    /// substitutions (OpenCode's server plugin in the full TUI): it registers
    /// a receiver, but no message is handed to it unasked and it does not
    /// count as armed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub doorbell_only: bool,
    /// PRD #1666 §4: the component's callback queue survived since its
    /// previous registration (a watcher respawned for the same context), so
    /// its `not_handed` resume answers are believed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resumed: bool,
    /// PRD #1666 part 2 §2.7: the one-shot receipt integration this binary
    /// speaks ([`crate::inbox_hub::HOOK_INTEGRATION`]). A Claude once-waiter
    /// without it, or below it, is refused before anything is issued to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_integration: Option<u32>,
    /// Issue #2620: this watcher forwards a hand-out's `verbatim` mark to its
    /// component. Set by a watcher that knows the mark, for a stream whose
    /// component declared [`crate::inbox_hub::VERBATIM_INTEGRATION`] or
    /// above: an older watcher would drop the mark while re-sending the
    /// line, so the deck marks nothing for a stream without it. An older
    /// daemon ignores the unknown key (no `deny_unknown_fields` here).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forwards_verbatim: bool,
}

/// PRD #1666 §2, §4: one attempt, by its identity. Every control on the
/// receipt stream names one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxAttemptRef {
    pub id: String,
    pub a: u32,
    pub e: u32,
}

/// PRD #1666 §4: a resumed attempt rebound to the new incarnation, with the
/// delivery number it now carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxRebound {
    pub id: String,
    pub a: u32,
    pub e: u32,
    pub d: u64,
    /// The attempt's caps, for the new watcher to publish its receipts with
    /// (§5): the watcher strips them before the component sees the line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caps: Option<InboxAttemptCaps>,
}

/// PRD #1666 (r8k R8G-03): a final attempt of a retired incarnation of the
/// registering slot whose late commit can still correct the sender — a
/// `HandedInert` attempt after a Cancel, or a fenced one still verifying —
/// handed to the new watcher with its COMMIT cap only, so a commit its
/// predecessor took and died with can still be published. The watcher strips
/// the cap before the component sees the line; the component sees the ref.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxCorrectable {
    pub id: String,
    pub a: u32,
    pub e: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

impl std::fmt::Debug for InboxCorrectable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InboxCorrectable")
            .field("id", &self.id)
            .field("a", &self.a)
            .field("e", &self.e)
            .field("commit", &self.commit.as_ref().map(|_| ".."))
            .finish()
    }
}

/// PRD #1666 §5: an attempt's two capabilities, as the daemon hands them to
/// the watcher that publishes its receipts. Never written to the component's
/// JavaScript, to a hook's output or to `inbox fetch --json`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxAttemptCaps {
    pub handed: String,
    pub commit: String,
}

impl std::fmt::Debug for InboxAttemptCaps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InboxAttemptCaps(..)")
    }
}

/// PRD #1666 §2: one hand-out's attempt, beside the rendered block on a
/// receipt stream ([`InboxDelivery::attempt`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxDeliveryAttempt {
    pub a: u32,
    pub e: u32,
    /// The per-receiver delivery number `seen` counts (§4).
    pub d: u64,
    /// A marked repeat (§6.1): its frame carries the possible-repeat line.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub repeat: bool,
    /// For the watcher only; stripped before the component sees the line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caps: Option<InboxAttemptCaps>,
}

/// PRD #1666 §4: an incarnation's answer for one attempt it was asked to
/// resume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxResumeReply {
    pub id: String,
    pub a: u32,
    pub e: u32,
    /// `retained`, `not_handed` or `unknown`.
    pub answer: String,
}

/// PRD #1666 §4: a possession snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxPossess {
    /// Rises strictly per incarnation; a stale or replayed one is dropped.
    pub seq: u64,
    /// The contiguous observed prefix of delivery numbers.
    pub seen: u64,
    #[serde(default)]
    pub held: Vec<InboxAttemptRef>,
}

/// PRD #1666 §3: the final hand-over check's question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxMayHandOver {
    /// The component's question number; the grant names it.
    pub q: u64,
    pub id: String,
    pub a: u32,
    pub e: u32,
}

/// PRD #1666 §3: the answer to [`InboxMayHandOver`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxGrant {
    pub q: u64,
    pub ok: bool,
    /// Why not (`committed`, `revoked`, `wrong_receiver`, `unknown`, and from
    /// PRD #1666 Q57 `held_earlier`). The deck's receiver acts on `ok` alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
}

/// PRD #1666 §4: the first line on a receipt stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxRegistered {
    /// The daemon-minted incarnation.
    pub rx: u64,
    /// `opencode_server`, `opencode_tui`, …
    pub slot: String,
    /// The daemon's keepalive interval: a watcher that hears no snapshot from
    /// its component for three of them closes the stream (§4 "Dead adapter,
    /// live watcher").
    pub keepalive_ms: u64,
    /// PRD #1666 part 2 §2.5: for a one-shot receiver, how long a `may`
    /// approval stays usable, counted from when it asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_ttl_ms: Option<u64>,
}

/// PRD #1666 §5: caps for attempts a doorbell fetch issued to this
/// incarnation; their bodies went to the fetch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxIssued {
    pub id: String,
    pub a: u32,
    pub e: u32,
    pub d: u64,
    pub caps: InboxAttemptCaps,
}

/// Payload of [`DaemonMessage::InboxReceipts`]: who asks. Admitted like
/// every inbox verb, for the agent its token attests.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxReceiptsRequest {
    pub pane_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

/// Payload of [`DaemonMessage::InboxAnnounce`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxAnnounceRequest {
    pub pane_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub component: InboxComponent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_version: Option<String>,
    pub wake: InboxWake,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// PRD #1666 part 3, round 5-wake (plan §1.4): what a prompt carrying a ring's
/// doorbell line looked like.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptShape {
    /// The whole prompt, trimmed, is exactly the one token-led line.
    Exact,
    /// The prompt holds the token-led line among other text.
    WithOtherText,
    /// A shape this build does not know.
    #[serde(other)]
    Unknown,
}

/// Payload of [`DaemonMessage::InboxFetch`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxFetchRequest {
    pub pane_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub consumer: InboxFetchConsumer,
    /// The most characters of rendered messages the caller can take; `None`
    /// is unlimited (the CLI).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_chars: Option<usize>,
    /// PRD #1666 S7: the most UTF-8 bytes of rendered messages the caller can
    /// take, for an agent that counts bytes (Codex). Additive: a daemon that
    /// does not know it falls back on `max_chars`, which such a caller sets to
    /// the same number as an upper bound. When both are set this one governs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<usize>,
    /// Acknowledge what is handed over in the same step: the hand-over is
    /// itself the delivery.
    #[serde(default)]
    pub ack: bool,
    /// PR #1735 review: the message a doorbell named, for a fetch the doorbell
    /// started. Nothing is fetched unless that message is still queued for
    /// the caller, decided under the inbox's lock with the fetch itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doorbell: Option<String>,
    /// PRD #1666 part 3, round 5-wake (plan §1.4): the ring token at the head
    /// of the doorbell line the submitted prompt carried — evidence that this
    /// ring's line was submitted, reported whether or not the fetch grants
    /// anything. Additive: an older daemon ignores it, an older hook sends
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doorbell_ring: Option<String>,
    /// The shape of the prompt that carried [`Self::doorbell_ring`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doorbell_prompt: Option<PromptShape>,
    /// Issue #2971: the [`crate::injected_prompt::submitted_prompt_key`] of
    /// the prompt a Claude Code with no waiter fetches for, so the deck can
    /// tell one the agent scheduled for itself, which takes no messages, from
    /// the user's. Additive: an older daemon ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_key: Option<String>,
    /// PRD #1666 §11: the integration of the component that runs the fetch
    /// (OpenCode's doorbell substitution), as on [`InboxWaitRequest`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter_integration: Option<u32>,
    /// PRD #1666 §4: the incarnation the fetched attempts are bound to — the
    /// component's own receipt stream, which holds their caps and their
    /// possession.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rx: Option<u64>,
    /// PRD #1666 part 2 §2.4, §2.7: the one-shot receipt integration of a
    /// hook that fetches as a receiver of its own
    /// ([`crate::inbox_hub::HOOK_INTEGRATION`]): the connection stays open
    /// for its `may` and stage controls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_integration: Option<u32>,
    /// PRD #1666 part 3 (H4): the hook that fetches as a receiver of its own,
    /// on [`DaemonMessage::InboxReceiptFetch`] (`codex_hooks` for Codex's).
    /// Additive: a hook fetch without it is Claude Code's, as from part 2's
    /// hooks. The CLI sends none; the deck knows its agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<InboxComponent>,
    /// PRD #1666 part 3 (H4): the most UTF-8 bytes the hand-out's blocks may
    /// take once escaped inside a JSON string, separators included
    /// ([`InboxBudget::JsonBytes`]), for a hook that prints them inside its
    /// JSON. Additive; when set it governs over `max_bytes` and `max_chars`.
    /// Sent only to a deck that confirmed it serves the sender
    /// ([`InboxWaitReply::one_shot_senders`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_json_bytes: Option<usize>,
}

/// PRD #1666 part 3 (H4): a one-shot that takes mail on the receipt verbs, as
/// a deck's answer to [`DaemonMessage::InboxReceipts`] names the ones it
/// serves ([`InboxWaitReply::one_shot_senders`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxOneShotSender {
    /// Claude Code's `asyncRewake` waiter.
    ClaudeWaiter,
    /// Claude Code's prompt hook.
    ClaudeHooks,
    /// Codex's prompt and `Stop` hooks.
    CodexHooks,
    /// PRD #211: Antigravity's `PreInvocation` and `Stop` hooks. A daemon
    /// older than it reads [`InboxOneShotSender::Unknown`] and does not name
    /// it among the senders it serves, so the hook hands nothing over there.
    AntigravityHooks,
    /// `dot-agent-deck inbox fetch`, run by the agent's model.
    Cli,
    /// A sender a later deck names. Read so a new one does not make the whole
    /// answer unparseable.
    #[serde(other)]
    Unknown,
}

/// PRD #1666 part 2 §1.3: payload of [`DaemonMessage::InboxCommitted`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxCommittedRequest {
    pub pane_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// The exact attempts a submitted prompt carried whole.
    #[serde(default)]
    pub attempts: Vec<InboxAttemptRef>,
    /// Why a commit could not be recorded in the spool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub degraded: Option<String>,
}

/// Payload of [`DaemonMessage::InboxList`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxListRequest {
    pub pane_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// An orchestrator's whole scope rather than its own inbox.
    #[serde(default)]
    pub all: bool,
}

/// Payload of [`DaemonMessage::InboxPublish`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxPublishRequest {
    pub pane_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// The topic, a name [`crate::inbox::is_valid_label`] accepts.
    pub topic: String,
    pub body: String,
}

/// Payload of [`DaemonMessage::InboxOffer`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxOfferRequest {
    pub pane_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// The offer pool, a name [`crate::inbox::is_valid_label`] accepts.
    pub pool: String,
    pub body: String,
    /// How long a taker may hold the job before it is offered again; the
    /// deck's default when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_ttl_ms: Option<u64>,
}

/// Payload of [`DaemonMessage::InboxComplete`] and
/// [`DaemonMessage::InboxRelease`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxClaimRequest {
    pub pane_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// The offered job's message id.
    pub id: String,
}

/// The answer to [`DaemonMessage::InboxPublish`] and
/// [`DaemonMessage::InboxOffer`]: the new message's id, or a refusal.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxPostReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// A publish: how many subscribers it reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_to: Option<usize>,
    /// A publish: subscribers whose inbox was full, by pane.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused_full: Vec<String>,
    /// An offer: the pane it was handed to, absent while it waits in its pool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offered_to: Option<String>,
    /// A refusal's stable code (`rate_limited`, `not_orchestrator`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// A refusal's one-sentence explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl InboxPostReply {
    pub fn refused(reason: &str, message: &str) -> Self {
        Self {
            refused: Some(reason.to_string()),
            error: Some(message.to_string()),
            ..Self::default()
        }
    }
}

/// The answer to [`DaemonMessage::InboxComplete`] and
/// [`DaemonMessage::InboxRelease`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxClaimReply {
    /// `completed` or `released`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    /// A refusal's stable code (`not_claimant`, `unknown`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// A refusal's one-sentence explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl InboxClaimReply {
    pub fn refused(reason: &str, message: &str) -> Self {
        Self {
            refused: Some(reason.to_string()),
            error: Some(message.to_string()),
            ..Self::default()
        }
    }
}

/// One message as handed to an agent: the rendered block plus what a
/// component needs to acknowledge it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxDelivery {
    pub id: String,
    pub subject: String,
    /// The sender label the block names.
    pub from: String,
    /// `[dot-agent-deck message <id> from <from>]` … `[end of dot-agent-deck
    /// message <id>]`.
    pub text: String,
    /// PRD #1666 §2: on a receipt stream, the attempt this hand-out is.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<InboxDeliveryAttempt>,
    /// Issue #2620: a press on the native route, handed to a receiver that
    /// honours the mark ([`crate::inbox_hub::VERBATIM_INTEGRATION`]): `text`
    /// is the body alone, exactly what the user pressed, and the receiver
    /// hands it to the agent as an ordinary user message, without the inbox
    /// framing. Additive and optional: absent on every other hand-out, and
    /// never sent to a receiver that did not declare the integration.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub verbatim: bool,
}

/// The line written for [`DaemonMessage::InboxWait`] and
/// [`DaemonMessage::InboxFetch`]: exactly one of its fields is set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxWaitReply {
    /// A hand-over (possibly empty, for a fetch with nothing waiting).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages: Option<Vec<InboxDelivery>>,
    /// A newer waiter for the same agent replaced this one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub superseded: bool,
    /// The caller is not the live agent of a pane this deck manages.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub not_in_deck: bool,
    /// A refusal's stable code (`missing_token`, `unattested`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// A refusal's one-sentence explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Sent on an idle waiter so both ends notice a dead peer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keepalive: bool,
    /// PRD #1666 §4: a receipt registration's incarnation (first line).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registered: Option<InboxRegistered>,
    /// PRD #1666 §4: attempts the new incarnation is asked to resume.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resume: Vec<InboxAttemptRef>,
    /// PRD #1666 §4: resumed attempts now bound to this incarnation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rebound: Vec<InboxRebound>,
    /// PRD #1666 §3: the answer to a `may` question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<InboxGrant>,
    /// PRD #1666 §2: attempts to revoke.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revoke: Vec<InboxAttemptRef>,
    /// PRD #1666 §5: caps of attempts a doorbell fetch issued here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issued: Vec<InboxIssued>,
    /// PRD #1666 (r8k R8G-03): on a registration, final attempts of this
    /// slot's retired incarnations whose late commit can still correct the
    /// sender, with their commit authority. Additive inside the unreleased
    /// inbox stream protocol; not part of the TUI↔daemon attach contract.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub correctable: Vec<InboxCorrectable>,
    /// PRD #1666 part 2: the answer to [`DaemonMessage::InboxReceipts`], the
    /// one-shot receipt support this daemon serves
    /// ([`crate::inbox_hub::ONE_SHOT_RECEIPTS`]). Additive and optional. Its
    /// absence from the answer to that question does not establish support;
    /// other lines (refusals, keepalives, batches) omit it from any daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub one_shot_receipts: Option<u32>,
    /// PRD #1666 part 3 (H4): with [`Self::one_shot_receipts`], the one-shot
    /// senders this daemon serves on the receipt verbs. Additive. A sender
    /// other than Claude Code's goes on only when it is named here, in the
    /// answer on its own connection: `one_shot_receipts` 1 alone is Claude
    /// Code's support (part 2's daemon answers it and serves no other).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub one_shot_senders: Vec<InboxOneShotSender>,
    /// Issue #2347: with [`Self::one_shot_receipts`], the version of the
    /// guarded dropped-prompt report this daemon applies
    /// ([`PROMPT_NOT_TAKEN_REPORTS`]). Additive and optional: the transcript
    /// witness sends no such report to a daemon whose answer lacks it, since
    /// that daemon would apply it as a plain `Idle`, unguarded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_not_taken: Option<u32>,
}

impl InboxWaitReply {
    pub fn messages(messages: Vec<InboxDelivery>) -> Self {
        Self {
            messages: Some(messages),
            ..Self::default()
        }
    }

    pub fn superseded() -> Self {
        Self {
            superseded: true,
            ..Self::default()
        }
    }

    pub fn not_in_deck() -> Self {
        Self {
            not_in_deck: true,
            ..Self::default()
        }
    }

    pub fn keepalive() -> Self {
        Self {
            keepalive: true,
            ..Self::default()
        }
    }

    pub fn refused(reason: &str, message: &str) -> Self {
        Self {
            refused: Some(reason.to_string()),
            error: Some(message.to_string()),
            ..Self::default()
        }
    }
}

/// A line a [`InboxWaitMode::Stream`] component — a receipt receiver —
/// writes back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxStreamControl {
    /// PRD #1666 S8: ask the daemon to make the agent's pane repaint (a
    /// one-column shrink and restore of its PTY). Honoured only from an
    /// [`InboxComponent::OpenCodeMini`] stream; a daemon that predates it
    /// ignores it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub repaint: bool,
    /// PRD #1666 §4: the receipt stream's controls. A daemon that predates
    /// them ignores them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub possess: Option<InboxPossess>,
    /// PRD #1666 Q57: the deck's receiver sends its `possess` on the same line, which
    /// the daemon applies first, so the check is decided on what it held when
    /// it asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub may: Option<InboxMayHandOver>,
    /// PRD #1666 §3: attempts the component handed to the agent, their
    /// `handed` receipt already published by the watcher.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handed: Vec<InboxAttemptRef>,
    /// PRD #1666 §3: attempts the agent started on, their `committed`
    /// receipt already published by the watcher.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub committed: Vec<InboxAttemptRef>,
    /// PRD #1666 §2: attempts the component positively did not hand over.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_handed: Vec<InboxAttemptRef>,
    /// PRD #1666 §2: revoked attempts whose callback is off the queue.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revoked_ack: Vec<InboxAttemptRef>,
    /// PRD #1666 §2: revoked attempts already past the native call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub already_handed: Vec<InboxAttemptRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resume_answers: Vec<InboxResumeReply>,
    /// PRD #1666 §3: the watcher could not publish a receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub degraded: Option<String>,
}

/// The answer to [`DaemonMessage::InboxList`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxListReply {
    pub messages: Vec<crate::inbox::MessageSummary>,
    /// Live `inbox wait` connections armed for the caller's agent.
    pub armed: usize,
    /// What the caller's component announced, if anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake: Option<InboxWake>,
    /// PRD #1666 S8: the component behind the caller's wake path
    /// (`opencode_mini`, `claude_waiter`, …), when one is armed or announced —
    /// the summary's `component`. Absent from an older daemon's answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
}

/// Signal sent by a worker via `dot-agent-deck work-done`.
/// PRD #1631: [`DaemonMessage::Question`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestionSignal {
    pub pane_id: String,
    /// The hook capability token (issue #1077), as on every verb.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// The event to apply. It carries the question
    /// ([`QUESTION_METADATA_KEY`]).
    pub event: AgentEvent,
    /// Keep this connection open for the answer.
    #[serde(default)]
    pub hold: bool,
    /// PRD #1631: after an answered reply this producer writes one
    /// [`crate::question::ReplyAck`] line saying whether the agent took the
    /// answer, and the daemon reports the answer only once it has. Only the
    /// OpenCode plugin's `await-answer` child sets it: it hands the answer to
    /// OpenCode's reply API, which can refuse it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ack: bool,
    /// PRD #1631 (PR #1698 review): when the daemon starts holding the
    /// question, it says so at once, with a [`crate::question::QuestionReply`]
    /// whose outcome is `held`, before the reply that ends the hold. A
    /// producer that asks for it can tell a daemon that took the hold from
    /// one that never will: a daemon from before `question` existed reads the
    /// line as a malformed event and answers nothing, and the producer then
    /// sends the event as a plain one so the card still reads Needs Input.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub confirm_hold: bool,
}

impl QuestionSignal {
    /// The id of the question the event carries, as the producer sent it.
    pub fn question_id(&self) -> Option<String> {
        self.event.question().map(|q| q.id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkDoneSignal {
    pub pane_id: String,
    pub task: String,
    /// When true, the orchestrator signals that the entire orchestration is complete.
    #[serde(default)]
    pub done: bool,
    /// Issue #1077: the per-spawn hook capability token from the sender's
    /// `DOT_AGENT_DECK_PANE_CAPABILITY`, which is what ties this message to the pane
    /// `pane_id` names. The daemon resolves **token → record → pane** and
    /// refuses a message whose claimed pane is not the one the token was minted
    /// for, so a caller holding a valid token of its own still cannot name a
    /// sibling's pane. See [`crate::hook_provenance`] for the mechanism, and for
    /// the plain statement of what it does not defend against.
    ///
    /// **Additive on the hook socket, so it does NOT move
    /// [`crate::daemon_protocol::PROTOCOL_VERSION`]** — that constant versions
    /// the ATTACH socket's framed wire, which this message never travels. An
    /// older daemon ignores the unknown key (no `deny_unknown_fields` here) and
    /// an older CLI omits it, which deserializes to `None`. The *meaning* of
    /// `None` is what changed across versions, not the shape: see
    /// `changelog.d/1077.breaking.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub timestamp: DateTime<Utc>,
}

/// PRD #1666 part 3, round 5 (plan D1): the version of task-scoped
/// completion this daemon serves, answered to [`HookCapabilitiesRequest`].
/// A sender requires equality, never `>=`: a later version says it still
/// serves version-1 senders by advertising version 1.
pub const TASK_SCOPED_COMPLETION: u32 = 1;

/// PRD #1666 part 3, round 5 (plan D1): which hook verbs this daemon serves,
/// asked on the connection that will carry the mutation. An older daemon
/// decodes it as nothing it knows and answers nothing, so a sender withholds
/// its mutation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookCapabilitiesRequest {
    pub pane_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

/// PRD #1666 part 3, round 5-wake (plan §1.3): a wrapper's sample of the line
/// discipline of the PTY its agent reads. None of an `AgentEvent`'s required
/// fields, so a daemon that does not know the verb cannot take it for one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputModeReport {
    pub pane_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub seq: u64,
    pub icanon: bool,
    pub echo: bool,
    pub sampled_mono_ns: u64,
    pub sample_done_mono_ns: u64,
}

/// The answer to a [`HookCapabilitiesRequest`]. Additive: a field a sender
/// does not know is ignored, and one it needs but is absent reads as "not
/// served".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookCapabilitiesReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_scoped_completion: Option<u32>,
    /// PRD #1666 part 3, round 5-wake (plan §1.3): this daemon stores
    /// `input_mode` reports ([`crate::input_mode::INPUT_MODE_REPORT`]). A
    /// wrapper sends them only to the daemon identity (pid and start time)
    /// that answered this, on any connection to that identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_mode_report: Option<u32>,
    /// PRD #1666 part 3 (Q35): this daemon answers
    /// [`DaemonMessage::ComposerInvocation`] at this version
    /// ([`COMPOSER_PROBE`]). The shared sender
    /// ([`crate::hook::send_composer_invocation`]) sends one only on the
    /// connection whose answer named it. A daemon names it only on a
    /// connection whose peer it attests as an installed generation's editor
    /// helper (Q35-14b).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer_probe: Option<u32>,
    /// PRD #1666 part 3 (Q35-12, amendment 3 §3.2): this daemon takes a
    /// drain frontier when a helper reports a [`EditorReport::EditorDone`]
    /// with a [`EditorTree::Clean`] tree, and acknowledges it with an
    /// [`EditorFrontierAck`] on the same connection, at this version
    /// ([`EDITOR_FRONTIER`]). A helper waits for that acknowledgement only
    /// when the answer named it. No daemon names it yet: none takes a
    /// frontier before Q35-20a.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor_frontier: Option<u32>,
    /// Issue #2172: this daemon honours [`DispatchSignal::command`] and
    /// [`DispatchSignal::agent`] at this version ([`DISPATCH_LAUNCH`]). The CLI
    /// sends a dispatch carrying either only on the connection whose answer
    /// named it, so a daemon that would ignore them gets no dispatch at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_launch: Option<u32>,
    /// This daemon takes an agent's word that it waits for the user
    /// ([`DaemonMessage::CardPublish`]) at this version ([`AGENT_CARD`]). The
    /// CLI sends a publish only on the connection whose answer named it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_card: Option<u32>,
    /// PRD #2557: this daemon stores fleet views
    /// ([`DaemonMessage::FleetViewSend`]) at this version ([`FLEET_VIEW`]).
    /// The CLI sends a view only on the connection whose answer named it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fleet_view: Option<u32>,
    /// PRD #2737: this daemon takes a [`FleetViewSendRequest`] of every
    /// [`FleetViewSendKind`] (section updates, replies, reading the held
    /// view) at this version ([`FLEET_VIEW_UPDATES`]). The CLI sends any kind
    /// but a whole view only on the connection whose answer named it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fleet_view_updates: Option<u32>,
    /// Issue #929: this daemon answers [`DaemonMessage::Instance`] at this
    /// version ([`ON_DEMAND_INSTANCES`]). The CLI sends `instance list` or
    /// `instance close` only on the connection whose answer named it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_demand_instances: Option<u32>,
    /// Issue #1784: this daemon takes [`DaemonMessage::DelegateAddendum`] at
    /// this version ([`DELEGATE_ADDENDUM`]). The CLI sends an addendum only on
    /// the connection whose answer named it, so an older daemon is never sent
    /// one and cannot take it for a fresh task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegate_addendum: Option<u32>,
    /// PRD #2662 M9g: this daemon reads the repository and the size of a
    /// dispatch, a delegate and a listing at this version
    /// ([`REPOSITORY_DISPATCH`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_dispatch: Option<u32>,
    /// On a refusal (the provenance gate), its stable code and sentence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// PRD #1666 part 3 (Q35): the version of
/// [`DaemonMessage::ComposerInvocation`] this build speaks. A sender requires
/// equality ([`HookCapabilitiesReply::composer_probe`]), never `>=`.
pub const COMPOSER_PROBE: u32 = 1;

/// PRD #1666 part 3 (Q35-12): the version of the post-editor report and its
/// acknowledgement this build speaks ([`HookCapabilitiesReply::editor_frontier`]).
pub const EDITOR_FRONTIER: u32 = 1;

/// Issue #2172: the version of a dispatch's chosen launch
/// ([`DispatchSignal::command`], [`DispatchSignal::agent`]) this build speaks.
/// A sender requires equality ([`HookCapabilitiesReply::dispatch_launch`]),
/// never `>=`.
pub const DISPATCH_LAUNCH: u32 = 1;

/// PRD #2662 M9g: the version of [`DispatchSignal::repository`] and
/// [`DispatchSignal::size`], and of the same on a delegate and a listing, this
/// build speaks. A sender requires equality
/// ([`HookCapabilitiesReply::repository_dispatch`]), never `>=`.
pub const REPOSITORY_DISPATCH: u32 = 1;

/// PRD #2374: the version of [`DaemonMessage::CardPublish`] this build speaks.
/// A sender requires equality ([`HookCapabilitiesReply::agent_card`]), never
/// `>=`.
pub const AGENT_CARD: u32 = 1;

/// PRD #2557: the version of [`DaemonMessage::FleetViewSend`] this build
/// speaks. A sender requires equality ([`HookCapabilitiesReply::fleet_view`]),
/// never `>=`.
pub const FLEET_VIEW: u32 = 1;

/// PRD #2737: the version of [`FleetViewSendKind`]'s section updates and
/// reads this build speaks. A sender requires equality
/// ([`HookCapabilitiesReply::fleet_view_updates`]), never `>=`.
pub const FLEET_VIEW_UPDATES: u32 = 1;

/// Issue #929: the version of [`DaemonMessage::Instance`] this build speaks.
/// A sender requires equality
/// ([`HookCapabilitiesReply::on_demand_instances`]), never `>=`.
pub const ON_DEMAND_INSTANCES: u32 = 1;

/// Issue #929: what an [`InstanceRequest`] asks of the caller's on-demand
/// orchestration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum InstanceAction {
    /// List the orchestration's instances.
    List,
    /// Close the instance registered under `name` (`<role>-<N>`).
    Close { name: String },
}

/// Issue #929: `dot-agent-deck instance list|close`, from an on-demand
/// orchestration's orchestrator pane. Sent only on a connection whose
/// [`HookCapabilitiesReply`] named [`ON_DEMAND_INSTANCES`]; answered with one
/// [`InstanceReply`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceRequest {
    pub pane_id: String,
    /// The agent the sender speaks for (`DOT_AGENT_DECK_AGENT_ID`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(flatten)]
    pub action: InstanceAction,
    pub timestamp: DateTime<Utc>,
}

/// Issue #929: whether an instance owes its orchestrator a work-done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstanceState {
    /// It holds a delegated task it has not reported.
    Busy,
    /// It reported every task it was given and waits, open, for a follow-up
    /// or a close.
    Idle,
}

impl InstanceState {
    pub fn as_str(self) -> &'static str {
        match self {
            InstanceState::Busy => "busy",
            InstanceState::Idle => "idle",
        }
    }
}

/// Issue #929: one instance in an [`InstanceReply`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceEntry {
    /// `<role>-<N>`: the name it is addressed and closed by.
    pub name: String,
    /// The declared role it is an instance of.
    pub role: String,
    pub state: InstanceState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<String>,
}

/// Issue #929: the answer to an [`InstanceRequest`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceReply {
    /// The request was carried out.
    pub ok: bool,
    /// For `list`: the orchestration's open instances.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instances: Vec<InstanceEntry>,
    /// For `close`: the instance that was closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl InstanceReply {
    /// A refusal with its stable `code` and the sentence the caller reads.
    pub fn refused(code: &str, message: &str) -> Self {
        InstanceReply {
            ok: false,
            code: Some(code.to_string()),
            message: Some(message.to_string()),
            ..Default::default()
        }
    }
}

/// PRD #2557: an agent sends its Brief — `dot-agent-deck brief send` (`fleet
/// send` before PRD #3014). Sent only on a connection whose [`HookCapabilitiesReply`] named
/// [`FLEET_VIEW`]; answered with one [`FleetViewSendReply`]. Sends nothing to
/// any agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FleetViewSendRequest {
    pub pane_id: String,
    /// The agent the sender speaks for (`DOT_AGENT_DECK_AGENT_ID`); refused
    /// when it is not the one the token attests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// The view as the dispatcher wrote it: a JSON array of A2UI messages,
    /// as text, so the daemon checks the bytes it was sent
    /// ([`crate::fleet_view::validate_view`]). Withheld from the daemon's log
    /// like a card report. PRD #2737: for [`FleetViewSendKind::Sections`] the
    /// HTML of the sections, and empty for [`FleetViewSendKind::Get`].
    pub fleet_view: String,
    pub timestamp: DateTime<Utc>,
    /// PRD #2737: what is sent; a whole view when absent. Any other kind is
    /// sent only on a connection whose [`HookCapabilitiesReply`] also named
    /// [`FLEET_VIEW_UPDATES`], so a daemon that would read it as a whole view
    /// is never sent one.
    #[serde(default, skip_serializing_if = "FleetViewSendKind::is_view")]
    pub kind: FleetViewSendKind,
}

/// PRD #2737: what a [`FleetViewSendRequest`] carries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetViewSendKind {
    /// A whole view, replacing the last one (`brief send --file`).
    #[default]
    View,
    /// Sections of the stored page, each replacing the element with its
    /// `id` (`brief send --sections`).
    Sections,
    /// A reply to the user (`send --reply`), which this build never sends.
    /// Kept so that one from an earlier release's command line is refused
    /// with a sentence rather than not understood (PRD #3014).
    Reply,
    /// Read the view the deck holds for the sender (`brief get`); answered
    /// with [`FleetViewSendReply::view`].
    Get,
}

impl FleetViewSendKind {
    pub fn is_view(&self) -> bool {
        *self == FleetViewSendKind::View
    }
}

/// PRD #2557: the answer to a [`FleetViewSendRequest`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetViewSendReply {
    pub accepted: bool,
    /// The view's revision once stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Every reason the validator refused the view, each naming its
    /// component or message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
    /// PRD #2737: the answer to [`FleetViewSendKind::Get`], the view the
    /// deck holds for the sender. Boxed: every other answer carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<Box<crate::fleet_view_store::FleetViewSnapshot>>,
}

impl FleetViewSendReply {
    /// A refusal with its stable `code`, the sentence the dispatcher reads and
    /// the validator's reasons.
    pub fn refused(code: &str, message: &str, reasons: Vec<String>) -> Self {
        FleetViewSendReply {
            accepted: false,
            code: Some(code.to_string()),
            message: Some(message.to_string()),
            reasons,
            ..Default::default()
        }
    }
}

/// An agent says whether it waits for the user — `dot-agent-deck waiting`
/// ([`crate::agent_waiting`]). Named for the agent cards that first carried
/// it (removed in issue #3013); the name is on the wire. Sent only on a connection whose
/// [`HookCapabilitiesReply`] named [`AGENT_CARD`]; answered with one
/// [`CardPublishReply`]. Touches neither the inbox nor the work-done update
/// budget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CardPublishRequest {
    pub pane_id: String,
    /// The agent the sender speaks for (`DOT_AGENT_DECK_AGENT_ID`); refused
    /// when it is not the one the token attests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub report: crate::agent_waiting::AgentReport,
    pub timestamp: DateTime<Utc>,
}

/// PRD #2374: the answer to a [`CardPublishRequest`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardPublishReply {
    pub accepted: bool,
    /// The agent that reported, `<pane>/<agent>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The report's number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl CardPublishReply {
    /// A refusal with its stable `code` and the sentence the agent reads.
    pub fn refused(code: &str, message: &str) -> Self {
        CardPublishReply {
            accepted: false,
            code: Some(code.to_string()),
            message: Some(message.to_string()),
            ..Default::default()
        }
    }
}

/// PRD #1666 part 3 (Q35-12; amendment 3 §3.2, amendment 6 §2.3): what the
/// editor helper reports after its editor phase, as one line on the
/// connection that carried its [`ComposerInvocationRequest`] and on no other.
/// It isn't a [`DaemonMessage`]: a daemon reads it only on a connection whose
/// invocation it answered, and a helper sends it only where that exchange
/// succeeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "report", rename_all = "snake_case")]
pub enum EditorReport {
    /// The editor ran and was reaped; `tree` is what the helper's reap loop
    /// found of its descendants.
    EditorDone { tree: EditorTree },
    /// No editor ran: starting it failed with `errno`, or no editor was
    /// configured (`errno` absent).
    SpawnFailed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        errno: Option<i32>,
    },
    /// A report a newer helper names; a daemon is to read it as no report.
    #[serde(other)]
    Unknown,
}

/// What the helper's reap loop found once its editor was reaped (amendment 4
/// §7.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditorTree {
    /// `waitpid(-1, WNOHANG | __WALL)` found no child of the helper.
    Clean,
    /// It found a live child: a descendant of the editor reparented to the
    /// helper.
    Survivors,
    /// Neither, within the loop's budget, or the helper couldn't make itself
    /// the editor's subreaper.
    Unknown,
}

/// The daemon's acknowledgement of an [`EditorReport::EditorDone`] with a
/// clean tree. The helper waits for it for liveness only, and reads any line
/// as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "frontier", rename_all = "snake_case")]
pub enum EditorFrontierAck {
    /// The frontier was taken.
    Taken,
    /// It wasn't taken in time; the daemon keeps the request.
    Late,
    /// An acknowledgement a newer daemon names.
    #[serde(other)]
    Unknown,
}

/// PRD #1666 part 3 (Q35): the refusal code of a
/// [`DaemonMessage::ComposerInvocation`] this daemon does not serve. The
/// helper (Q35-12) is to read it as it reads an older daemon's silence: a
/// failed exchange, never [`ComposerOutcome::Unarmed`].
pub const COMPOSER_INVOCATION_UNSUPPORTED: &str = "unsupported";

/// [`COMPOSER_INVOCATION_UNSUPPORTED`]'s message.
pub const COMPOSER_INVOCATION_UNSUPPORTED_MESSAGE: &str =
    "this daemon does not check agents' input boxes, so it decided nothing for this editor";

/// PRD #1666 part 3 (Q35): one editor invocation the deck's helper reports.
/// None of an [`AgentEvent`]'s required fields, so a daemon that does not
/// know the verb cannot take it for one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerInvocationRequest {
    pub pane_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// The agent generation whose arm the helper read.
    pub generation: u64,
    /// What the helper chose, after reading the arm.
    pub decision: ComposerDecision,
    /// Whose invocation the helper's own classifier found it to be: recorded,
    /// never authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim: Option<ComposerClaim>,
    /// The segment number the helper read with the arm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seg_seen: Option<u64>,
    /// The native candidate number the helper read with the arm (amendment
    /// 2 §4.4), from the same publication as `seg_seen`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_seen: Option<u64>,
    /// The arguments the agent invoked the editor with, the export path
    /// among them; the daemon compares them with what it reads itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub argv: Vec<String>,
}

/// What the helper chose for an invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComposerDecision {
    /// The arm was present: no editor opens.
    Armed,
    /// The arm was absent: the user's editor opens.
    Unarmed,
    /// A tool's invocation: the tool's editor opens.
    Tool,
    /// A decision a newer helper names; a daemon is to consume nothing for
    /// it.
    #[serde(other)]
    Unknown,
}

/// The helper's own class for an invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComposerClaim {
    Owned,
    Tool,
    /// Also a class a newer helper names.
    #[serde(other)]
    Unknown,
}

/// The daemon's own read of the agent's exported input box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportRead {
    Empty,
    NonEmpty,
    Unreadable,
    /// A read a newer daemon names: a helper is to read it as not empty.
    #[serde(other)]
    Unknown,
}

/// What the daemon decided for a [`ComposerInvocationRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ComposerOutcome {
    /// The deck's own invocation: its liability is consumed.
    Mine { read: ExportRead },
    /// As [`Self::Mine`], and the helper shows the deck's notice first.
    MineWithNotice { read: ExportRead },
    /// Not attributable to the deck: nothing consumed, no editor.
    Uncertain,
    /// No arm: the user's editor.
    Unarmed,
    /// An outcome a newer daemon names: a helper is to read it as
    /// [`Self::Uncertain`].
    #[serde(other)]
    Unknown,
}

/// The answer to a [`ComposerInvocationRequest`]: an outcome, or a refusal's
/// code and sentence.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerInvocationReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<ComposerOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl ComposerInvocationReply {
    pub fn refused(code: &str, message: &str) -> Self {
        ComposerInvocationReply {
            outcome: None,
            code: Some(code.to_string()),
            message: Some(message.to_string()),
        }
    }

    /// This build's answer to every invocation: not served.
    pub fn unsupported() -> Self {
        Self::refused(
            COMPOSER_INVOCATION_UNSUPPORTED,
            COMPOSER_INVOCATION_UNSUPPORTED_MESSAGE,
        )
    }
}

/// What a [`WorkDoneTaskRequest`] reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkDoneMode {
    /// The delegated task with this id is complete.
    Task { task_id: String },
    /// The dispatched unit this agent is the terminal of is complete
    /// (`--done`).
    Terminal,
    /// A note to the orchestrator that completes no task.
    Uncorrelated,
    /// A mode this daemon does not know; refused `unsupported_mode`.
    #[serde(other)]
    Unknown,
}

/// PRD #1666 part 3, round 5 (plan D1): a `work-done`, sent only on a
/// connection where the daemon confirmed [`TASK_SCOPED_COMPLETION`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkDoneTaskRequest {
    pub pane_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub mode: WorkDoneMode,
    pub report: String,
    pub timestamp: DateTime<Utc>,
}

/// How a [`WorkDoneTaskRequest`] was settled (plan D5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkDoneDisposition {
    Accepted,
    AlreadyAccepted,
    Uncorrelated,
    Refused,
    /// A disposition a newer daemon added: the sender reads it as unconfirmed.
    #[serde(other)]
    Unknown,
}

/// The answer to a [`WorkDoneTaskRequest`] (plan D5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkDoneTaskReply {
    pub disposition: WorkDoneDisposition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<crate::report_recovery::Destination>,
    /// A repeat whose body differs from the report already taken.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub differs: bool,
    /// Issue #2260: an accepted terminal report that was delivered as update
    /// number `update` (from 1) to the unit's earlier report, which stands.
    /// An older daemon never sets it, and an older CLI ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl WorkDoneTaskReply {
    /// A refusal with its stable `code` and the sentence the worker reads.
    pub fn refused(code: &str, message: &str) -> Self {
        WorkDoneTaskReply {
            disposition: WorkDoneDisposition::Refused,
            task_id: None,
            report_id: None,
            destination: None,
            differs: false,
            update: None,
            code: Some(code.to_string()),
            message: Some(message.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_full_event() {
        let json = r#"{
            "session_id": "abc-123",
            "agent_type": "claude_code",
            "event_type": "tool_start",
            "tool_name": "Read",
            "tool_detail": "src/main.rs",
            "cwd": "/home/user/project",
            "timestamp": "2026-03-22T10:00:00Z",
            "metadata": {"key": "value"}
        }"#;
        let event: AgentEvent = serde_json::from_str(json).unwrap();
        assert_eq!(event.session_id, "abc-123");
        assert_eq!(event.agent_type, AgentType::ClaudeCode);
        assert_eq!(event.event_type, EventType::ToolStart);
        assert_eq!(event.tool_name.as_deref(), Some("Read"));
    }

    #[test]
    fn parse_minimal_event() {
        let json = r#"{
            "session_id": "abc-123",
            "agent_type": "claude_code",
            "event_type": "idle",
            "timestamp": "2026-03-22T10:00:00Z"
        }"#;
        let event: AgentEvent = serde_json::from_str(json).unwrap();
        assert!(event.tool_name.is_none());
        assert!(event.tool_detail.is_none());
        assert!(event.cwd.is_none());
        assert!(event.metadata.is_empty());
    }

    // PRD #20 M1: an AgentEvent JSON written by an OLDER producer — one that
    // predates the `agent_version` / `schema_version` fields — must still
    // deserialize. This pins the backward-compatibility half of the "stable
    // public JSON schema" contract: adding the two optional fields cannot break
    // decoding of any previously-emitted payload.
    #[test]
    fn parse_event_without_new_version_fields_defaults_to_none() {
        let json = r#"{
            "session_id": "abc-123",
            "agent_type": "claude_code",
            "event_type": "idle",
            "timestamp": "2026-03-22T10:00:00Z"
        }"#;
        let event: AgentEvent = serde_json::from_str(json).unwrap();
        assert!(
            event.agent_version.is_none(),
            "a payload lacking agent_version must decode it as None"
        );
        assert!(
            event.schema_version.is_none(),
            "a payload lacking schema_version must decode it as None (read as baseline v1)"
        );
    }

    // PRD #20 M1: with the new fields SET, the event round-trips through JSON
    // unchanged — the forward half of the schema contract (a newer producer's
    // richer payload survives a serialize→deserialize cycle).
    #[test]
    fn round_trip_event_with_new_version_fields() {
        let event = AgentEvent {
            session_id: "rt-1".into(),
            agent_type: AgentType::ClaudeCode,
            event_type: EventType::Thinking,
            tool_name: None,
            tool_detail: None,
            cwd: None,
            timestamp: chrono::DateTime::parse_from_rfc3339("2026-03-22T10:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            user_prompt: None,
            metadata: HashMap::new(),
            pane_id: None,
            agent_id: None,
            agent_version: Some("codex-1.2.3".into()),
            schema_version: Some(AGENT_EVENT_SCHEMA_VERSION),
            live_target: None,
            background: None,
            background_revision: None,
        };
        let json = serde_json::to_string(&event).unwrap();
        // Both fields must appear on the wire when set…
        assert!(json.contains("\"agent_version\":\"codex-1.2.3\""), "{json}");
        assert!(json.contains("\"schema_version\":1"), "{json}");
        // …and survive the decode.
        let back: AgentEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(back.agent_version.as_deref(), Some("codex-1.2.3"));
        assert_eq!(back.schema_version, Some(AGENT_EVENT_SCHEMA_VERSION));
    }

    // PRD #20 M1: `skip_serializing_if = "Option::is_none"` means an event that
    // leaves the new fields unset emits BYTE-IDENTICAL JSON to before they
    // existed — the keys are absent, not `null`. This is what keeps existing
    // producers behaviour-preserving and old/new peers wire-compatible.
    #[test]
    fn none_version_fields_are_omitted_from_the_wire() {
        let event = AgentEvent {
            session_id: "min-1".into(),
            agent_type: AgentType::ClaudeCode,
            event_type: EventType::Idle,
            tool_name: None,
            tool_detail: None,
            cwd: None,
            timestamp: chrono::DateTime::parse_from_rfc3339("2026-03-22T10:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            user_prompt: None,
            metadata: HashMap::new(),
            pane_id: None,
            agent_id: None,
            agent_version: None,
            schema_version: None,
            live_target: None,
            background: None,
            background_revision: None,
        };
        let json = serde_json::to_string(&event).unwrap();
        assert!(
            !json.contains("agent_version"),
            "None agent_version must be omitted from the wire, not serialized as null: {json}"
        );
        assert!(
            !json.contains("schema_version"),
            "None schema_version must be omitted from the wire, not serialized as null: {json}"
        );
    }

    #[test]
    fn parse_event_with_user_prompt() {
        let json = r#"{
            "session_id": "abc-123",
            "agent_type": "claude_code",
            "event_type": "thinking",
            "user_prompt": "fix the login bug",
            "timestamp": "2026-03-22T10:00:00Z"
        }"#;
        let event: AgentEvent = serde_json::from_str(json).unwrap();
        assert_eq!(event.user_prompt.as_deref(), Some("fix the login bug"));
    }

    #[test]
    fn parse_event_without_user_prompt() {
        let json = r#"{
            "session_id": "abc-123",
            "agent_type": "claude_code",
            "event_type": "tool_start",
            "timestamp": "2026-03-22T10:00:00Z"
        }"#;
        let event: AgentEvent = serde_json::from_str(json).unwrap();
        assert!(event.user_prompt.is_none());
    }

    #[test]
    fn reject_invalid_event_type() {
        // PRD #370 (rule-12 wire safety, same class as PRD #201's `AgentType`
        // precedent immediately below): `EventType` gained a `#[serde(other)]`
        // catch-all alongside its new `ShellBusy`/`ShellIdle` variants, so an
        // unrecognized `event_type` no longer fails the whole `AgentEvent`
        // decode — it deserializes to `EventType::Unknown` instead. This test
        // used to assert the OPPOSITE (a hard decode error); the change is
        // deliberate forward-compat, not a regression — see
        // `unknown_event_type_deserializes_to_the_catch_all` below for the
        // dedicated coverage this rename hands off to.
        let json = r#"{
            "session_id": "abc-123",
            "agent_type": "claude_code",
            "event_type": "unknown_type",
            "timestamp": "2026-03-22T10:00:00Z"
        }"#;
        let event: AgentEvent = serde_json::from_str(json).expect("must decode, not error");
        assert_eq!(event.event_type, EventType::Unknown);
    }

    // PRD #370 (rule-12 wire safety): `EventType` gained wire-serialized
    // `ShellBusy`/`ShellIdle` variants (the daemon-synthesized "a foreground
    // shell command is running" signal). Without a `#[serde(other)]`
    // fallback, a NEWER daemon emitting one would break an OLDER reader's
    // WHOLE-frame decode (the `KIND_EVENT` broadcast), stranding its event
    // stream — the exact class of break PRD #201 fixed for `AgentType`
    // above. The catch-all makes any unrecognized value — one of these two
    // new variants at a pre-#370 reader, OR a future event type at today's
    // build — deserialize to the neutral `Unknown` placeholder instead of
    // erroring, so this class of break can never repeat for a future type.
    #[test]
    fn unknown_event_type_deserializes_to_the_catch_all() {
        let ty: EventType = serde_json::from_str("\"some_future_event_type\"").unwrap();
        assert_eq!(ty, EventType::Unknown);

        // No producer sends `Unknown`; the daemon's question release is its
        // one emitter (`QUESTION_RELEASED_BY_DECK_METADATA_KEY`), and that
        // frame relies on it reading back as the same no-op. Confirm the REAL variants this build DOES produce still round-trip
        // cleanly, so the catch-all didn't disturb ordinary encode/decode.
        assert_eq!(
            serde_json::from_str::<EventType>(
                &serde_json::to_string(&EventType::ShellBusy).unwrap()
            )
            .unwrap(),
            EventType::ShellBusy
        );
    }

    // PRD #76 M2.13: pin the AgentType::from_command inference rules.
    // Spawn-site callers (orchestration roles, new-pane form, session
    // restore) feed the daemon's `StartAgent.agent_type` through this
    // helper so the hydrated dashboard card on reconnect has the right
    // type. The mapping must be stable: a regression that flips the
    // `claude` → ClaudeCode arm would silently strand every reconnected
    // pane back at "No agent".
    #[test]
    fn agent_type_from_command_recognizes_claude() {
        assert_eq!(
            AgentType::from_command(Some("claude")),
            Some(AgentType::ClaudeCode)
        );
        // Full path also resolves via file_name().
        assert_eq!(
            AgentType::from_command(Some("/usr/local/bin/claude")),
            Some(AgentType::ClaudeCode)
        );
        // Args after the binary are ignored.
        assert_eq!(
            AgentType::from_command(Some("claude --dangerously-skip-permissions")),
            Some(AgentType::ClaudeCode)
        );
    }

    #[test]
    fn agent_type_from_command_recognizes_opencode() {
        assert_eq!(
            AgentType::from_command(Some("opencode")),
            Some(AgentType::OpenCode)
        );
        assert_eq!(
            AgentType::from_command(Some("/opt/bin/opencode --foo")),
            Some(AgentType::OpenCode)
        );
    }

    // PRD #201 M1.1 (test-plan row 1): pin the `pi` → AgentType::Pi mapping
    // so a plain `pi` pane and a scheduled `pi` job are recognized as a
    // first-class agent type, and reassert claude/opencode as a regression
    // guard — the same detection path feeds all three. Mirrors the path/arg
    // shapes covered for claude/opencode above.
    #[test]
    fn agent_type_from_command_recognizes_pi() {
        assert_eq!(AgentType::from_command(Some("pi")), Some(AgentType::Pi));
        // Full path also resolves via file_name().
        assert_eq!(
            AgentType::from_command(Some("/usr/local/bin/pi")),
            Some(AgentType::Pi)
        );
        // Args after the binary are ignored.
        assert_eq!(
            AgentType::from_command(Some("pi --some-flag")),
            Some(AgentType::Pi)
        );
        // No regression: claude/opencode still map to their own types.
        assert_eq!(
            AgentType::from_command(Some("claude")),
            Some(AgentType::ClaudeCode)
        );
        assert_eq!(
            AgentType::from_command(Some("opencode")),
            Some(AgentType::OpenCode)
        );
    }

    #[test]
    fn agent_type_from_command_returns_none_for_unknown_or_empty() {
        // Non-agent commands must NOT misclassify — the daemon would
        // otherwise echo a wrong type via list_agents and the dashboard
        // would mislabel non-agent panes on reconnect.
        assert!(AgentType::from_command(Some("sh")).is_none());
        assert!(AgentType::from_command(Some("/bin/bash")).is_none());
        assert!(AgentType::from_command(Some("vim")).is_none());
        assert!(AgentType::from_command(None).is_none());
        // Whitespace-only / empty input also stays None.
        assert!(AgentType::from_command(Some("")).is_none());
        assert!(AgentType::from_command(Some("   ")).is_none());
    }

    // PRD #201 (rule-12 wire safety): `AgentType` gained a wire-serialized `Pi`
    // variant. Without a `#[serde(other)]` fallback, a NEWER daemon emitting
    // `agent_type = "pi"` would break an OLDER reader's WHOLE-response decode
    // (`list_agents` / the `KIND_EVENT` broadcast), stranding its agent list.
    // The `#[serde(other)]` on `AgentType::None` makes any unrecognized value —
    // a `pi` record at a pre-Pi reader, OR a future agent type at today's build
    // — deserialize to the neutral `None` ("No agent") placeholder instead of
    // erroring, so this class of break can never repeat for a future type.
    #[test]
    fn unknown_agent_type_deserializes_to_none_fallback() {
        // The enum directly: an entirely unknown future value.
        let ty: AgentType = serde_json::from_str("\"someunknownfuturetype\"").unwrap();
        assert_eq!(ty, AgentType::None);

        // The value carried in a full `AgentEvent` (the real wire shape a
        // subscriber decodes over `KIND_EVENT`): the unknown `agent_type` must
        // NOT fail the whole-event decode.
        let json = r#"{
            "session_id": "fwd-compat-1",
            "agent_type": "someunknownfuturetype",
            "event_type": "thinking",
            "timestamp": "2026-03-22T10:00:00Z"
        }"#;
        let event: AgentEvent = serde_json::from_str(json).unwrap();
        assert_eq!(event.agent_type, AgentType::None);
        assert_eq!(event.event_type, EventType::Thinking);

        // `#[serde(other)]` is deserialize-only: `None` still round-trips
        // through its own `"none"` name, so serialization is unaffected.
        assert_eq!(serde_json::to_string(&AgentType::None).unwrap(), "\"none\"");
        assert_eq!(
            serde_json::from_str::<AgentType>("\"none\"").unwrap(),
            AgentType::None
        );
        // And the recognized values still map to their own variants (regression
        // guard: the catch-all must not swallow known types).
        assert_eq!(
            serde_json::from_str::<AgentType>("\"pi\"").unwrap(),
            AgentType::Pi
        );
        assert_eq!(
            serde_json::from_str::<AgentType>("\"claude_code\"").unwrap(),
            AgentType::ClaudeCode
        );
    }

    /// An older deck wrote `devin` as an agent type and `devin_hooks` as an
    /// inbox component (support removed in issue #2641). Saved records and
    /// older peers that still name them keep decoding, as no agent.
    #[test]
    fn the_retired_devin_names_still_decode() {
        assert_eq!(
            serde_json::from_str::<AgentType>("\"devin\"").unwrap(),
            AgentType::None
        );
        assert_eq!(
            serde_json::from_str::<InboxComponent>("\"devin_hooks\"").unwrap(),
            InboxComponent::Other
        );
    }

    // PRD #211: `Antigravity` is a new wire value. It round-trips through its
    // own `"antigravity"` name, and a reader built before it existed decodes
    // it to that reader's neutral `None` instead of failing the whole event.
    #[test]
    fn antigravity_agent_type_round_trips_and_an_older_reader_decodes_it_to_none() {
        assert_eq!(
            serde_json::to_string(&AgentType::Antigravity).unwrap(),
            "\"antigravity\""
        );
        assert_eq!(
            serde_json::from_str::<AgentType>("\"antigravity\"").unwrap(),
            AgentType::Antigravity
        );
        assert_eq!(
            AgentType::from_command(Some("/usr/local/bin/agy --flag")),
            Some(AgentType::Antigravity)
        );

        // `AgentType` exactly as it stood before PRD #211.
        #[derive(Debug, Deserialize, PartialEq)]
        #[serde(rename_all = "snake_case")]
        enum OlderAgentType {
            ClaudeCode,
            OpenCode,
            Pi,
            Codex,
            Devin,
            #[serde(other)]
            None,
        }
        #[derive(Debug, Deserialize)]
        struct OlderEvent {
            agent_type: OlderAgentType,
        }

        let event: AgentEvent = serde_json::from_str(
            r#"{
                "session_id": "agy-1",
                "agent_type": "antigravity",
                "event_type": "thinking",
                "timestamp": "2026-11-16T10:00:00Z"
            }"#,
        )
        .unwrap();
        assert_eq!(event.agent_type, AgentType::Antigravity);
        let wire = serde_json::to_string(&event).unwrap();
        let older: OlderEvent = serde_json::from_str(&wire).unwrap();
        assert_eq!(older.agent_type, OlderAgentType::None);
        let newer: AgentEvent = serde_json::from_str(&wire).unwrap();
        assert_eq!(newer.agent_type, AgentType::Antigravity);
    }

    #[test]
    fn parse_open_code_event() {
        let json = r#"{
            "session_id": "oc-456",
            "agent_type": "open_code",
            "event_type": "session_start",
            "timestamp": "2026-03-22T10:00:00Z"
        }"#;
        let event: AgentEvent = serde_json::from_str(json).unwrap();
        assert_eq!(event.agent_type, AgentType::OpenCode);
        assert_eq!(event.event_type, EventType::SessionStart);
    }

    #[test]
    fn serialize_deserialize_delegate_signal() {
        let signal = DelegateSignal {
            size: None,
            pane_id: "pane-1".into(),
            task: "Implement login".into(),
            to: vec!["coder".into()],
            supersede: false,
            timestamp: chrono::DateTime::parse_from_rfc3339("2026-04-17T10:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            token: None,
        };
        let msg = DaemonMessage::Delegate(signal);
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: DaemonMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            DaemonMessage::Delegate(s) => {
                assert_eq!(s.pane_id, "pane-1");
                assert_eq!(s.task, "Implement login");
                assert_eq!(s.to, vec!["coder"]);
            }
            _ => panic!("expected Delegate"),
        }
    }

    #[test]
    fn serialize_deserialize_work_done_signal() {
        let signal = WorkDoneSignal {
            pane_id: "pane-2".into(),
            task: "Implemented login".into(),
            done: false,
            timestamp: chrono::DateTime::parse_from_rfc3339("2026-04-17T10:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            token: None,
        };
        let msg = DaemonMessage::WorkDone(signal);
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: DaemonMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            DaemonMessage::WorkDone(s) => {
                assert_eq!(s.pane_id, "pane-2");
                assert_eq!(s.task, "Implemented login");
                assert!(!s.done);
            }
            _ => panic!("expected WorkDone"),
        }
    }

    #[test]
    fn serialize_deserialize_get_seed_request() {
        // PRD #201: the get-seed request carries the pane id and tags itself
        // `message_type: "get_seed"` so the daemon's hook loop can distinguish
        // it from the fire-and-forget delegate / work-done signals.
        let msg = DaemonMessage::GetSeed(GetSeedRequest {
            pane_id: "pane-7".into(),
            agent_id: Some("agent-42".into()),
            token: None,
        });
        let json = serde_json::to_string(&msg).unwrap();
        assert!(
            json.contains("\"message_type\":\"get_seed\""),
            "get-seed must be tagged so an OLD daemon that doesn't know it fails \
             to parse and simply doesn't reply (graceful degradation): {json}"
        );
        let parsed: DaemonMessage = serde_json::from_str(&json).unwrap();
        match parsed {
            DaemonMessage::GetSeed(r) => {
                assert_eq!(r.pane_id, "pane-7");
                assert_eq!(r.agent_id.as_deref(), Some("agent-42"));
            }
            _ => panic!("expected GetSeed"),
        }
    }

    /// Issue #916: `agent_id` is ADDITIVE on the hook socket, in both
    /// directions, which is why it moves no `PROTOCOL_VERSION` (a constant that
    /// versions the ATTACH socket's framed wire — a socket this message never
    /// travels — and whose own policy exempts optional-with-default fields).
    ///
    /// Both halves of the skew are pinned here rather than argued: a NEW client
    /// omits the field entirely when it has no id to present, so an older daemon
    /// sees byte-identical JSON to what it always saw; and an OLD client's
    /// payload, which carries no such key, still deserializes — to `None`, the
    /// value the daemon reads as "the caller could not say".
    #[test]
    fn get_seed_agent_id_is_additive_in_both_directions() {
        // New client, no id to present → the key is not on the wire at all.
        let without = serde_json::to_string(&DaemonMessage::GetSeed(GetSeedRequest {
            pane_id: "pane-7".into(),
            agent_id: None,
            token: None,
        }))
        .unwrap();
        assert!(
            !without.contains("agent_id"),
            "an absent agent id must be omitted, so a pre-#916 daemon receives the payload it \
             has always received: {without}"
        );

        // Old client's payload (no `agent_id` key) → deserializes to `None`.
        let legacy = r#"{"message_type":"get_seed","pane_id":"pane-7"}"#;
        match serde_json::from_str::<DaemonMessage>(legacy).expect("a pre-#916 payload must parse")
        {
            DaemonMessage::GetSeed(r) => {
                assert_eq!(r.pane_id, "pane-7");
                assert!(
                    r.agent_id.is_none(),
                    "a payload with no agent id must read as `None`, not fail"
                );
            }
            _ => panic!("expected GetSeed"),
        }

        // And an unknown extra key — what a pre-#916 daemon effectively does
        // with ours — is ignored rather than refused, in the same direction.
        let forward = r#"{"message_type":"get_seed","pane_id":"pane-7","agent_id":"a1","unknown_future_field":true}"#;
        match serde_json::from_str::<DaemonMessage>(forward).expect("unknown keys must be ignored")
        {
            DaemonMessage::GetSeed(r) => assert_eq!(r.agent_id.as_deref(), Some("a1")),
            _ => panic!("expected GetSeed"),
        }
    }

    /// Issue #1077: `token` is additive on the hook socket in both directions,
    /// on every `DaemonMessage` that carries it, which is why it moves no
    /// `PROTOCOL_VERSION`. What changed across versions is the MEANING of an
    /// absent token to a daemon that mints them — see
    /// `changelog.d/1077.breaking.md` — not the shape, and this pins the shape.
    ///
    /// Written as a table over the raw wire forms rather than over constructed
    /// structs, because the compatibility claim is about bytes an older peer
    /// actually sends and receives.
    #[test]
    fn hook_token_is_additive_on_every_daemon_message() {
        let legacy = [
            r#"{"message_type":"delegate","pane_id":"p","task":"t","to":["w"],"timestamp":"2026-09-16T00:00:00Z"}"#,
            r#"{"message_type":"work_done","pane_id":"p","task":"t","done":false,"timestamp":"2026-09-16T00:00:00Z"}"#,
            r#"{"message_type":"get_seed","pane_id":"p"}"#,
            r#"{"message_type":"dispatch","pane_id":"p","name":"n","timestamp":"2026-09-16T00:00:00Z"}"#,
            r#"{"message_type":"list_targets","pane_id":"p"}"#,
            r#"{"message_type":"restart_role","pane_id":"p","role":"r","force":false,"timestamp":"2026-09-16T00:00:00Z"}"#,
            r#"{"message_type":"spawn_role","pane_id":"p","role":"r","timestamp":"2026-09-16T00:00:00Z"}"#,
        ];
        for raw in legacy {
            // An OLD client's payload still parses, and reads as "no token".
            let msg: DaemonMessage = serde_json::from_str(raw)
                .unwrap_or_else(|e| panic!("a pre-#1077 payload must parse ({e}): {raw}"));
            assert_eq!(msg.claimed_pane(), "p", "{raw}");
            assert_eq!(msg.presented_token(), None, "{raw}");

            // A NEW client with no token emits the payload it always emitted —
            // the key is absent, not `null`, so an older daemon sees nothing new.
            let reencoded = serde_json::to_string(&msg).unwrap();
            assert!(
                !reencoded.contains("token"),
                "an absent token must be omitted from the wire: {reencoded}"
            );

            // And a NEW client's token survives a round trip, which is the half
            // a newer daemon relies on. An older daemon has no
            // `deny_unknown_fields` on any of these, so it ignores the key.
            let with_token = raw.replacen(r#""pane_id":"p""#, r#""pane_id":"p","token":"tk""#, 1);
            let parsed: DaemonMessage = serde_json::from_str(&with_token)
                .unwrap_or_else(|e| panic!("a tokened payload must parse ({e}): {with_token}"));
            assert_eq!(parsed.presented_token(), Some("tk"), "{with_token}");
        }
    }

    /// A `kind` tag this build does not know decodes to
    /// [`BroadcastMsg::Unknown`] instead of failing the frame (issue #801 item
    /// 3, PRD #741 M8).
    ///
    /// This is the whole of the retrofit's value and it is worth stating what
    /// used to happen: `serde_json` failed the **entire** payload, which
    /// `EventSubscription::next_event` returned as an `io::Error`, which every
    /// caller reads as the stream having ended — so one message a newer daemon
    /// pushed took the subscription down and put the client into a reconnect
    /// loop against a daemon that was working perfectly.
    #[test]
    fn an_unknown_broadcast_kind_degrades_instead_of_killing_the_frame() {
        let future = r#"{"kind":"a_kind_from_a_later_daemon","whatever":{"nested":[1,2,3]}}"#;
        let decoded: BroadcastMsg =
            serde_json::from_str(future).expect("an unknown kind must not fail the decode");
        assert!(matches!(decoded, BroadcastMsg::Unknown));
    }

    /// The catch-all does not swallow the kinds this build DOES know — the
    /// failure mode a `#[serde(other)]` retrofit has to be checked against.
    #[test]
    fn the_broadcast_catch_all_does_not_shadow_a_known_kind() {
        let event = BroadcastMsg::Event(AgentEvent {
            session_id: "s".into(),
            agent_type: AgentType::ClaudeCode,
            event_type: EventType::SessionStart,
            tool_name: None,
            tool_detail: None,
            cwd: None,
            timestamp: Utc::now(),
            user_prompt: None,
            metadata: HashMap::new(),
            pane_id: Some("pane-1".into()),
            agent_id: None,
            agent_version: None,
            schema_version: None,
            live_target: None,
            background: None,
            background_revision: None,
        });
        let json = serde_json::to_string(&event).expect("serialize");
        assert!(matches!(
            serde_json::from_str::<BroadcastMsg>(&json).expect("round trip"),
            BroadcastMsg::Event(_)
        ));

        let surface =
            serde_json::to_string(&BroadcastMsg::OrchestrationSurface(OrchestrationSurface {
                name: "n".into(),
                cwd: "/tmp".into(),
                display_title: None,
                orchestration_id: None,
                roles: Vec::new(),
                context_path: None,
            }))
            .expect("serialize");
        assert!(matches!(
            serde_json::from_str::<BroadcastMsg>(&surface).expect("round trip"),
            BroadcastMsg::OrchestrationSurface(_)
        ));
    }

    /// A payload with no `kind` at all is still a malformed frame, not an
    /// unknown one.
    ///
    /// The distinction matters: `Unknown` says "a newer peer sent something I
    /// cannot read", and treating garbage as that would hide a genuinely
    /// corrupt stream behind a benign-looking variant.
    #[test]
    fn a_broadcast_with_no_kind_is_still_malformed() {
        assert!(serde_json::from_str::<BroadcastMsg>(r#"{"no_tag_here":1}"#).is_err());
    }

    #[test]
    fn serialize_deserialize_get_seed_response() {
        // Some(seed) round-trips…
        let resp = GetSeedResponse {
            seed: Some("Read .dot-agent-deck/worker-task-coder.md for your task.".into()),
            ..GetSeedResponse::default()
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: GetSeedResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back.seed.as_deref(),
            Some("Read .dot-agent-deck/worker-task-coder.md for your task.")
        );
        // …and "no seed" is a null the get-seed CLI reads as "print nothing".
        let none = GetSeedResponse::default();
        let json = serde_json::to_string(&none).unwrap();
        assert_eq!(json, "{\"seed\":null}");
        let back: GetSeedResponse = serde_json::from_str(&json).unwrap();
        assert!(back.seed.is_none());
        // PRD #1666 part 3 (H5): the withdrawal's fields are additive, so a
        // reader of `{"seed": …}` alone still reads no seed.
        let withdrawn = serde_json::to_value(GetSeedResponse::withdrawn()).unwrap();
        assert!(withdrawn["seed"].is_null());
        assert_eq!(withdrawn["refused"], GET_SEED_REMOVED);
        #[derive(serde::Deserialize)]
        struct OldReader {
            seed: Option<String>,
        }
        let old: OldReader = serde_json::from_value(withdrawn).unwrap();
        assert!(old.seed.is_none());
    }

    #[test]
    fn work_done_signal_defaults() {
        let json = r#"{
            "message_type": "work_done",
            "pane_id": "pane-2",
            "task": "Done",
            "timestamp": "2026-04-17T10:00:00Z"
        }"#;
        let msg: DaemonMessage = serde_json::from_str(json).unwrap();
        match msg {
            DaemonMessage::WorkDone(s) => {
                assert!(!s.done);
            }
            _ => panic!("expected WorkDone"),
        }
    }

    /// Issue #1395 item 1: `OrchestrationSurface::context_path` is additive
    /// optional — an older daemon's surface (no key) decodes as `None`, `None`
    /// puts no key on the wire, and a value round-trips.
    #[test]
    fn orchestration_surface_context_path_is_additive_optional() {
        let legacy = r#"{"kind":"orchestration_surface","name":"n","cwd":"/p","roles":[]}"#;
        let BroadcastMsg::OrchestrationSurface(back) =
            serde_json::from_str::<BroadcastMsg>(legacy).expect("a surface without the field")
        else {
            panic!("expected a BroadcastMsg::OrchestrationSurface");
        };
        assert_eq!(back.context_path, None);
        let wire = serde_json::to_value(BroadcastMsg::OrchestrationSurface(back.clone())).unwrap();
        assert!(
            wire.get("context_path").is_none(),
            "None must be omitted from the wire: {wire}"
        );

        let path = "/p/.dot-agent-deck/orchestrator-context-0123456789abcdef0123456789abcdef.md";
        let with_path = OrchestrationSurface {
            context_path: Some(path.into()),
            ..back
        };
        let json = serde_json::to_string(&BroadcastMsg::OrchestrationSurface(with_path)).unwrap();
        let BroadcastMsg::OrchestrationSurface(round) = serde_json::from_str(&json).unwrap() else {
            panic!("expected a BroadcastMsg::OrchestrationSurface");
        };
        assert_eq!(round.context_path.as_deref(), Some(path));
    }

    // The live-orchestration-surface broadcast must round-trip
    // through the same `BroadcastMsg` wire the daemon forwards over KIND_EVENT,
    // and tag itself `orchestration_surface` so it's distinguishable from the
    // `event` variant an older peer expects (the reason PROTOCOL_VERSION bumped).
    // Issue #1637: the hook-binary notice broadcast must actually encode. This
    // enum is internally tagged, so a variant whose payload is a sequence
    // fails `serde_json::to_vec` and the daemon skips the frame.
    #[test]
    fn hook_binary_notice_broadcast_round_trips() {
        let notice = crate::hook_binary::HookBinaryNotice {
            binary: "/opt/old/dot-agent-deck".into(),
            agents: vec!["Codex".into()],
            version: Some("0.45.0".into()),
            daemon_version: "0.46.0".into(),
            reason: crate::hook_binary::HookBinaryReason::Older,
            remedy: "Run:".into(),
            command: Some("brew upgrade dot-agent-deck".into()),
        };
        for notices in [Vec::new(), vec![notice]] {
            let msg = BroadcastMsg::HookBinaryNotice(crate::hook_binary::HookBinaryNotices {
                notices: notices.clone(),
            });
            let json = serde_json::to_value(&msg).expect("encodes");
            assert_eq!(json["kind"], "hook_binary_notice", "{json}");
            match serde_json::from_value::<BroadcastMsg>(json).expect("decodes") {
                BroadcastMsg::HookBinaryNotice(payload) => assert_eq!(payload.notices, notices),
                other => panic!("wrong variant: {other:?}"),
            }
        }
    }

    #[test]
    fn orchestration_surface_broadcast_round_trips() {
        let msg = BroadcastMsg::OrchestrationSurface(OrchestrationSurface {
            name: "issue-work".into(),
            cwd: "/work/github-issues/.worktrees/issue-1".into(),
            display_title: None,
            orchestration_id: None,
            roles: vec![
                OrchestrationSurfaceRole {
                    pane_id: "sched-github-issues-0-r0".into(),
                    role_index: 0,
                    role_name: "orchestrator".into(),
                    is_start_role: true,
                    on_demand_instance: false,
                },
                OrchestrationSurfaceRole {
                    pane_id: "sched-github-issues-0-r1".into(),
                    role_index: 1,
                    role_name: "worker".into(),
                    is_start_role: false,
                    on_demand_instance: false,
                },
            ],
            context_path: None,
        });
        let json = serde_json::to_string(&msg).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["kind"], "orchestration_surface");
        // `display_title: None` is omitted from the wire (skip_serializing_if).
        assert!(
            v.as_object().unwrap().get("display_title").is_none(),
            "None display_title must be omitted from the wire payload"
        );

        let back: BroadcastMsg = serde_json::from_str(&json).unwrap();
        let BroadcastMsg::OrchestrationSurface(s) = back else {
            panic!("expected a BroadcastMsg::OrchestrationSurface");
        };
        assert_eq!(s.name, "issue-work");
        assert_eq!(s.roles.len(), 2);
        assert_eq!(s.roles[0].role_name, "orchestrator");
        assert!(s.roles[0].is_start_role);
        assert_eq!(s.roles[1].pane_id, "sched-github-issues-0-r1");
        assert_eq!(s.roles[1].role_index, 1);
    }

    // PRD #201 M1.2 (test-plan row 3): pin the lifecycle-state → EventType
    // mapping the `dot-agent-deck agent-event --type <state>` subcommand and
    // the fast-tier status tests both consume. The three canonical states must
    // map to the exact EventTypes that drive Thinking / WaitingForInput / Idle
    // card statuses, and any other string must return None so the CLI rejects
    // an unknown `--type` non-zero rather than emitting a wrong status.
    #[test]
    fn agent_event_type_from_state_maps_canonical_lifecycle_states() {
        assert_eq!(
            agent_event_type_from_state("running"),
            Some(EventType::Thinking)
        );
        assert_eq!(
            agent_event_type_from_state("waiting"),
            Some(EventType::WaitingForInput)
        );
        assert_eq!(
            agent_event_type_from_state("finished"),
            Some(EventType::Idle)
        );
        // Unknown / malformed states map to None (the CLI turns this into a
        // clear non-zero error). Includes casing and near-miss variants.
        // Issue #622: the detail reports.
        assert_eq!(
            agent_event_type_from_state("prompt"),
            Some(EventType::Thinking)
        );
        assert_eq!(
            agent_event_type_from_state("tool-start"),
            Some(EventType::ToolStart)
        );
        assert_eq!(
            agent_event_type_from_state("tool-end"),
            Some(EventType::ToolEnd)
        );
        for t in AGENT_EVENT_TYPES {
            assert!(agent_event_type_from_state(t).is_some(), "{t} must map");
        }
        assert_eq!(agent_event_type_from_state("tool_start"), None);
        assert_eq!(agent_event_type_from_state("idle"), None);
        assert_eq!(agent_event_type_from_state("Running"), None);
        assert_eq!(agent_event_type_from_state("done"), None);
        assert_eq!(agent_event_type_from_state(""), None);
    }

    #[test]
    fn agent_event_not_parseable_as_daemon_message() {
        let json = r#"{
            "session_id": "abc-123",
            "agent_type": "claude_code",
            "event_type": "idle",
            "timestamp": "2026-03-22T10:00:00Z"
        }"#;
        assert!(serde_json::from_str::<DaemonMessage>(json).is_err());
    }

    // -----------------------------------------------------------------
    // Issue #1129: the fire-and-forget verbs' acknowledgement.
    // -----------------------------------------------------------------

    /// Build one message of every variant, so the two reply matrices below are
    /// exhaustive by construction rather than by a reviewer's memory. A new
    /// variant makes `DaemonMessage`'s own `match` arms fail to compile, and
    /// forgetting it here makes the counts below wrong.
    fn one_of_every_variant() -> Vec<DaemonMessage> {
        let ts = chrono::Utc::now();
        vec![
            DaemonMessage::Delegate(DelegateSignal {
                size: None,
                pane_id: "p".into(),
                task: "t".into(),
                to: vec!["worker".into()],
                supersede: false,
                timestamp: ts,
                token: None,
            }),
            DaemonMessage::WorkDone(WorkDoneSignal {
                pane_id: "p".into(),
                task: "t".into(),
                done: false,
                timestamp: ts,
                token: None,
            }),
            DaemonMessage::GetSeed(GetSeedRequest {
                pane_id: "p".into(),
                agent_id: None,
                token: None,
            }),
            DaemonMessage::Dispatch(DispatchSignal {
                repository: None,
                size: None,
                pane_id: "p".into(),
                name: "unit".into(),
                task: None,
                shape: None,
                timestamp: ts,
                token: None,
                command: None,
                agent: None,
                dir: None,
            }),
            DaemonMessage::ListTargets(ListTargetsRequest {
                repository: None,
                pane_id: "p".into(),
                token: None,
                dir: None,
            }),
            DaemonMessage::RestartRole(RestartRoleSignal {
                pane_id: "p".into(),
                role: "worker".into(),
                force: false,
                timestamp: ts,
                token: None,
            }),
            DaemonMessage::SpawnRole(SpawnRoleSignal {
                pane_id: "p".into(),
                role: "worker".into(),
                timestamp: ts,
                token: None,
            }),
        ]
    }

    /// The invariant the hook loop rests on: **exactly one line per message**.
    /// A verb that answers in its own arm must return `None` from
    /// `provenance_ack_reply`, or the caller — which reads exactly one line —
    /// would take the admission for the answer. `work_done` answers in its own
    /// arm since PRD #1631, once its report is queued.
    #[test]
    fn only_dispatch_is_acknowledged_at_the_gate() {
        for msg in one_of_every_variant() {
            let acked = msg.provenance_ack_reply().is_some();
            let expected = matches!(msg, DaemonMessage::Dispatch(_));
            assert_eq!(
                acked,
                expected,
                "{} must {} be acknowledged at the gate",
                msg.verb(),
                if expected { "" } else { "NOT" }
            );
        }
    }

    /// Every verb answers a refusal — that is what makes the gate's refusal
    /// visible to the sender rather than only to `deck.log`.
    #[test]
    fn every_verb_answers_a_provenance_refusal() {
        for msg in one_of_every_variant() {
            assert!(
                msg.provenance_refusal_reply("missing_token", "refused: because")
                    .is_some(),
                "{} answers nothing when refused, so its sender is not told",
                msg.verb()
            );
        }
    }

    /// The two fire-and-forget verbs answer a refusal in a `SignalAck` that
    /// carries the greppable code as well as the sentence, so the CLI's stderr
    /// and the daemon's `warn!` share one word.
    #[test]
    fn a_refused_fire_and_forget_verb_answers_a_signal_ack() {
        for msg in one_of_every_variant() {
            if !matches!(msg, DaemonMessage::WorkDone(_) | DaemonMessage::Dispatch(_)) {
                continue;
            }
            let line = msg
                .provenance_refusal_reply("missing_token", "refused: because")
                .expect("a fire-and-forget refusal is answered");
            let ack: SignalAck = serde_json::from_str(&line).expect("the refusal parses as an ack");
            assert!(ack.is_signal_ack());
            assert!(
                !ack.accepted,
                "{}: a refusal is not an acceptance",
                msg.verb()
            );
            assert_eq!(ack.reason.as_deref(), Some("missing_token"));
            assert_eq!(ack.error.as_deref(), Some("refused: because"));
        }
    }

    /// The admission is affirmative: it identifies itself and carries no error.
    #[test]
    fn an_admitted_dispatch_answers_an_affirmative_ack() {
        let msg = one_of_every_variant()
            .into_iter()
            .find(|msg| matches!(msg, DaemonMessage::Dispatch(_)))
            .expect("a dispatch");
        let line = msg
            .provenance_ack_reply()
            .expect("dispatch is acknowledged at the gate");
        let ack: SignalAck = serde_json::from_str(&line).expect("the ack parses");
        assert!(ack.is_signal_ack());
        assert!(ack.accepted);
        assert_eq!(ack.reason, None);
        assert_eq!(ack.error, None);
    }

    /// The marker check, and the direction of its failure. Every field of
    /// `SignalAck` is `#[serde(default)]` over an `accepted: bool`, so a line
    /// that is not an ack at all parses into `accepted: false` — a refusal
    /// manufactured out of another daemon's reply. `is_signal_ack` is what stops
    /// the CLI turning that into a reported failure on a signal it delivered.
    #[test]
    fn a_line_that_is_not_an_ack_is_not_read_as_a_refusal() {
        for line in [
            "{}",
            r#"{"seed":null}"#,
            r#"{"kind":"delegate","delivered":[]}"#,
            r#"{"accepted":false}"#,
        ] {
            let parsed: SignalAck =
                serde_json::from_str(line).expect("these all parse, which is the hazard");
            assert!(
                !parsed.is_signal_ack(),
                "{line} was accepted as an ack, so a daemon we do not understand would be                  reported as having refused"
            );
        }
    }

    /// A CLI that predates the ack emits exactly the payload it always did, and
    /// a daemon that predates it writes nothing back. Neither half is exercised
    /// here — this pins the third: an ack read by a build that knows the type
    /// but not a field a later daemon added must not become a refusal.
    #[test]
    fn an_ack_with_unknown_fields_still_reads_as_an_acceptance() {
        let ack: SignalAck = serde_json::from_str(
            r#"{"kind":"signal_ack","accepted":true,"something_new":{"a":1}}"#,
        )
        .expect("unknown keys are ignored");
        assert!(ack.is_signal_ack());
        assert!(ack.accepted);
    }

    /// PR #1414 review: `delivery` is additive and optional — absent from every
    /// line that does not carry it, so a reply to `work-done` is byte-for-byte
    /// what it was, and a value a later daemon adds still parses.
    #[test]
    fn ack_delivery_is_an_additive_optional_field() {
        let admitted = serde_json::to_string(&SignalAck::accepted()).unwrap();
        assert!(!admitted.contains("delivery"), "{admitted}");
        let refused = serde_json::to_string(&SignalAck::refused("missing_token", "m")).unwrap();
        assert!(!refused.contains("delivery"), "{refused}");
        for (delivery, wire) in [
            (AckDelivery::Acknowledged, "acknowledged"),
            (AckDelivery::AlreadyAcknowledged, "already_acknowledged"),
            (AckDelivery::Unknown, "unknown"),
        ] {
            let line = serde_json::to_string(&SignalAck::acknowledged(delivery)).unwrap();
            let value: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(value["delivery"], wire, "{line}");
            let back: SignalAck = serde_json::from_str(&line).unwrap();
            assert_eq!(back.delivery, Some(delivery));
            assert_eq!(delivery.recorded(), delivery != AckDelivery::Unknown);
        }
        let later: SignalAck = serde_json::from_str(
            r#"{"kind":"signal_ack","accepted":true,"delivery":"something_new"}"#,
        )
        .expect("a later outcome must not make the ack unparseable");
        assert_eq!(later.delivery, Some(AckDelivery::Unrecognised));
        // PRD #1666: an older daemon's delivery-id outcomes read the same way.
        let earlier: SignalAck =
            serde_json::from_str(r#"{"kind":"signal_ack","accepted":true,"delivery":"stopped"}"#)
                .expect("an earlier outcome must not make the ack unparseable");
        assert_eq!(earlier.delivery, Some(AckDelivery::Unrecognised));
        assert!(!AckDelivery::Unrecognised.recorded());
    }

    fn ack_message() -> DaemonMessage {
        DaemonMessage::Ack(AckSignal {
            pane_id: "pane-7".to_string(),
            delivery_id: "d-7f3a9c21".to_string(),
            agent_id: Some("agent-3".to_string()),
            token: Some("tok".to_string()),
        })
    }

    /// Issue #1383: `ack` rides the hook socket under the `ack` tag and
    /// round-trips.
    #[test]
    fn ack_signal_round_trips_with_the_ack_tag() {
        let json = serde_json::to_string(&ack_message()).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["message_type"], "ack");
        assert_eq!(value["delivery_id"], "d-7f3a9c21");
        match serde_json::from_str::<DaemonMessage>(&json).unwrap() {
            DaemonMessage::Ack(sig) => {
                assert_eq!(sig.pane_id, "pane-7");
                assert_eq!(sig.agent_id.as_deref(), Some("agent-3"));
                assert_eq!(sig.token.as_deref(), Some("tok"));
            }
            other => panic!("decoded as {other:?}"),
        }
        let bare: DaemonMessage = serde_json::from_str(
            r#"{"message_type":"ack","pane_id":"p","delivery_id":"d-00000000"}"#,
        )
        .unwrap();
        assert!(matches!(
            bare,
            DaemonMessage::Ack(AckSignal {
                agent_id: None,
                token: None,
                ..
            })
        ));
    }

    /// Issue #1383, cross-version case (a): an older daemon that does not know
    /// the `ack` tag falls back to decoding the line as an `AgentEvent`. It must
    /// fail there too, or that daemon would ingest the ack as a status event.
    #[test]
    fn an_ack_line_never_decodes_as_an_agent_event() {
        let json = serde_json::to_string(&ack_message()).unwrap();
        assert!(serde_json::from_str::<AgentEvent>(&json).is_err());
    }

    /// PRD #1666 part 2 (wire audit W03–W05): every line a one-shot sends
    /// that could take mail or commit it is a verb a 0.47.0 daemon does not
    /// decode (its list copied from `v0.47.0`) and is no [`AgentEvent`]
    /// either, so an older daemon logs it as malformed and answers nothing:
    /// it can neither hand the one-shot mail on legacy terms nor ingest the
    /// line as a status report.
    #[test]
    fn a_one_shots_receipt_lines_are_nothing_a_0_47_daemon_decodes() {
        const RELEASED_0_47: &[&str] = &[
            "delegate",
            "work_done",
            "get_seed",
            "dispatch",
            "list_targets",
            "restart_role",
            "spawn_role",
            "ack",
            "inbox_wait",
            "inbox_announce",
            "inbox_fetch",
            "inbox_list",
            "inbox_publish",
            "inbox_offer",
            "inbox_complete",
            "inbox_release",
            "question",
        ];
        let who = serde_json::json!({"pane_id":"7", "agent_id":"a", "token":"tok"});
        let with = |verb: &str, extra: serde_json::Value| {
            let mut line = who.clone();
            line["message_type"] = serde_json::json!(verb);
            for (key, value) in extra.as_object().unwrap() {
                line[key] = value.clone();
            }
            let msg: DaemonMessage = serde_json::from_value(line).expect(verb);
            serde_json::to_string(&msg).unwrap()
        };
        for line in [
            with("inbox_receipts", serde_json::json!({})),
            with(
                "inbox_receipt_wait",
                serde_json::json!({"component":"claude_waiter", "mode":"once",
                    "hook_integration":1}),
            ),
            with(
                "inbox_receipt_fetch",
                serde_json::json!({"consumer":"doorbell_hook", "hook_integration":1}),
            ),
            with(
                "inbox_committed",
                serde_json::json!({"attempts":[{"id":"m-k3xzq2ab-0f3c9a71d2e4b850",
                    "a":1, "e":1}]}),
            ),
        ] {
            let value: serde_json::Value = serde_json::from_str(&line).unwrap();
            let verb = value["message_type"].as_str().unwrap();
            assert!(!RELEASED_0_47.contains(&verb), "{line}");
            assert!(serde_json::from_str::<AgentEvent>(&line).is_err(), "{line}");
        }
    }

    /// Issue #1383: `ack` is attested by its pane like `work-done` and answers
    /// a refusal at the gate with a `SignalAck`. An admission is NOT answered at
    /// the gate (PR #1414 review): its handler answers once it has looked the id
    /// up, so the reply can say whether it matched.
    #[test]
    fn ack_is_gated_like_work_done_and_answered_after_its_lookup() {
        let msg = ack_message();
        assert_eq!(msg.claimed_pane(), "pane-7");
        assert_eq!(msg.presented_token(), Some("tok"));
        assert_eq!(msg.verb(), "ack");
        assert!(
            msg.provenance_ack_reply().is_none(),
            "an admitted ack is answered by its handler; a gate line would be a second one"
        );
        let accepted: SignalAck = serde_json::from_str(
            &serde_json::to_string(&SignalAck::acknowledged(AckDelivery::Acknowledged)).unwrap(),
        )
        .unwrap();
        assert!(accepted.is_signal_ack() && accepted.accepted);
        assert_eq!(accepted.delivery, Some(AckDelivery::Acknowledged));
        let refused: SignalAck = serde_json::from_str(
            &msg.provenance_refusal_reply("missing_token", "no token")
                .expect("a refusal is answered"),
        )
        .unwrap();
        assert!(refused.is_signal_ack() && !refused.accepted);
        assert_eq!(refused.reason.as_deref(), Some("missing_token"));
    }
}
