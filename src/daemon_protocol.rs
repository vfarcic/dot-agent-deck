//! Streaming attach protocol for the daemon (PRD #76, M1.2).
//!
//! # Protocol versioning
//!
//! [`PROTOCOL_VERSION`] is the on-the-wire shape of this module. Bump it when
//! a change would cause an older or newer peer to mis-parse a frame:
//!
//! - **Bump:** new `KIND_*` codes, payload-schema changes that aren't
//!   forward-compatible (renames, type changes, removed fields without a
//!   `#[serde(default)]` shim), new [`AttachRequest`] variants that a client
//!   may send without first checking an advertised capability.
//! - **Do NOT bump:** additive optional fields tagged
//!   `#[serde(default, skip_serializing_if = "Option::is_none")]` — those are
//!   forward-compatible by design (older peer ignores the field, newer peer
//!   tolerates its absence). Nor a new [`AttachRequest`] variant that every
//!   client withholds until the daemon names it in [`DAEMON_CAPABILITIES`] and
//!   whose refusal by an older daemon fails closed. See the PRD #1105 note on
//!   [`PROTOCOL_VERSION`] for the argument and its limits.
//!
//! **Legacy wire names still answered (issue #1045).** The prepare verb was
//! renamed from `prepare-workflow` to `prepare-orchestration` on the wire, by
//! the capability-gated rung above rather than by a bump, and the old spelling
//! is kept alongside it: the op [`AttachRequest::PrepareWorkflow`], the
//! capability [`CAP_PREPARE_WORKFLOW`] (still in [`DAEMON_CAPABILITIES`]) and
//! the response field [`AttachResponse::workflow_prepared`]. The daemon answers
//! each spelling under its own field ([`AttachResponse::prepared`]) — never
//! both — and a reader accepts either field
//! ([`AttachResponse::into_prepared_orchestration`]), so old client ↔ new
//! daemon and new client ↔ old daemon both keep working. All three legacy
//! names go together, in the change that next bumps [`PROTOCOL_VERSION`];
//! [`CAP_PREPARE_WORKFLOW`]'s doc says why that is the point they stop being
//! reachable.
//!
//! The handshake itself ([`AttachRequest::Hello`]) is enforced by two
//! clients, each refusing unless the daemon reports exactly this
//! [`PROTOCOL_VERSION`]: the **desktop** (`desktop/src-tauri/src/daemon_bridge.rs`,
//! `classify_handshake` — that check runs before the build-stamp comparison
//! and its session-scoped bypass cannot reach it), and the **TUI's startup
//! handshake** against a local daemon
//! ([`crate::build_version_handshake::ensure_compatible_daemon_or_die`], issue
//! #405). `72527b9` removed the laptop-side `connect` comparison this note used
//! to name (issue #491 — it compared two constants that never shared a wire),
//! leaving only a presence floor there. [`PROTOCOL_VERSION`]'s own doc has what
//! neither check covers. Single-binary in-process call sites match versions by
//! construction.
//!
//! # Wire format
//!
//! Length-prefixed binary frames:
//!
//! ```text
//! +-------+--------------------+----------------------+
//! | 1 B   | 4 B (big-endian)   | N bytes              |
//! | kind  | payload length     | payload              |
//! +-------+--------------------+----------------------+
//! ```
//!
//! Justification: PRD line 294 explicitly rules out gRPC / JSON-RPC and
//! "extra build deps". We have `tokio` and `serde_json` already, so control
//! frames carry JSON and stream frames carry raw PTY bytes — no new deps,
//! and the framing is portable to stdio (M2.1). No socket-only assumptions
//! (no fd passing, no `SCM_RIGHTS`).
//!
//! # Frame kinds
//!
//! | Kind            | Direction         | Payload                       |
//! |-----------------|-------------------|-------------------------------|
//! | `KIND_REQ`      | client → server   | JSON [`AttachRequest`]        |
//! | `KIND_RESP`     | server → client   | JSON [`AttachResponse`]       |
//! | `KIND_STREAM_OUT` | server → client | raw PTY bytes                 |
//! | `KIND_STREAM_IN`  | client → server | raw bytes for PTY stdin       |
//! | `KIND_DETACH`     | client → server | empty — detach, leave agent   |
//! | `KIND_STREAM_END` | server → client | optional reason (e.g. lagged) |
//! | `KIND_EVENT`      | server → client | JSON [`crate::event::BroadcastMsg`] (M2.17/M2.19, after a `SubscribeEvents` request); JSON [`TurnReply`] on a `SubscribeTurnReplies` connection (PRD #1497) |
//! | `KIND_SHUTDOWN`   | client → server | empty — shut the daemon down (PRD #92 F1) |
//! | `KIND_SHUTDOWN_ACK` | server → client | empty — acknowledges `KIND_SHUTDOWN` before teardown begins (PRD #92 F1 followup) |
//!
//! # Per-connection state machine
//!
//! 1. Client sends a single `KIND_REQ` with one of the [`AttachRequest`]
//!    variants.
//! 2. Server replies with `KIND_RESP` carrying [`AttachResponse`].
//! 3. For non-streaming ops (`list-agents`, `start-agent`, `stop-agent`,
//!    `snapshot`) the server then closes the connection. `snapshot` may
//!    emit one `KIND_STREAM_OUT` frame with the scrollback bytes, followed
//!    by `KIND_STREAM_END` and close.
//! 4. For `attach-stream`, the server immediately follows the OK response
//!    with a single `KIND_STREAM_OUT` carrying the consistent scrollback
//!    snapshot, then enters streaming mode: live PTY bytes flow as
//!    `KIND_STREAM_OUT`, client keystrokes flow as `KIND_STREAM_IN`, and
//!    either side may end via `KIND_DETACH` (client) or `KIND_STREAM_END`
//!    (server, e.g. agent died or subscriber lagged).
//!
//! # Concurrent attach
//!
//! Multiple clients may attach to the same agent. They share a single
//! [`crate::agent_pty::AgentBus`]: each subscriber gets its own broadcast
//! receiver, so PTY output fans out to every attached client. Each client's
//! `KIND_STREAM_IN` is forwarded through a shared writer (under
//! `tokio::sync::Mutex`), so concurrent keystrokes interleave at byte
//! granularity — last writer wins per byte, which matches PRD line 199's
//! "daemon is the single source of truth" model.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::broadcast;
use tracing::{error, info, warn};

use crate::platform::ipc::{IpcListener, IpcStream};

pub use crate::agent_pty::TabMembership;

// Issue #1637: the hook-binary notice types `AttachResponse` and
// `BroadcastMsg::HookBinaryNotice` carry, re-exported as wire types so a client
// names them through the protocol module rather than `hook_binary`, which also
// holds the daemon's probing and install-time logic.
pub use crate::hook_binary::{
    HookBinaryNotice, HookBinaryNotices, HookBinaryReason, MAX_NOTICE_COMMAND_BYTES, REMEDY_RUN,
    REMEDY_UPGRADE_OR_REINSTALL,
};

// Issue #1674: the kept-worktree report `AttachResponse::kept_worktree` and
// `BroadcastMsg::WorktreeKept` carry, re-exported as a wire type so a client
// names it through the protocol module rather than `crate::worktree`, which
// also holds the daemon's worktree logic.
pub use crate::worktree::KeptWorktree;
// Issue #824: the element type of `AttachRequest::SetProjectRoleCommands`'s
// `roles`, re-exported as a wire type so a client names it through the
// protocol module rather than `project_config_write`, which also holds the
// daemon's file-writing logic (and which the desktop's project boundary does
// not let it import).
pub use crate::project_config_write::RoleCommandEdit;

use crate::agent_pty::{AgentPtyRegistry, AgentRecord, SpawnOptions};
use crate::agent_pty::{DOT_AGENT_DECK_PANE_ID, is_valid_pane_id_env};
use crate::event::{AgentType, BroadcastMsg};
use crate::pane_input::escape_bytes_for_log;
use crate::state::SharedState;

// ---------------------------------------------------------------------------
// Frame kinds
// ---------------------------------------------------------------------------

/// PRD #1666: the type of [`AttachRequest::PostMessage`]'s `origin`, re-exported
/// with the protocol it belongs to so a client names it from here.
pub use crate::inbox_hub::PostOrigin;

pub const KIND_REQ: u8 = 0x01;
pub const KIND_RESP: u8 = 0x02;
pub const KIND_STREAM_OUT: u8 = 0x10;
pub const KIND_STREAM_IN: u8 = 0x11;
pub const KIND_STREAM_END: u8 = 0x12;
pub const KIND_DETACH: u8 = 0x13;
/// PRD #76 M2.17: server → client JSON-encoded `AgentEvent` forwarded over
/// a long-lived `SubscribeEvents` connection. The TUI's remote-mode
/// `AppState` is otherwise disconnected from the daemon's hook ingestion
/// loop; this frame is the bridge.
pub const KIND_EVENT: u8 = 0x14;
/// PRD #92 F1: client → server header-only frame meaning "shut the daemon
/// down now." Triggered by the **Stop** option in the Ctrl+C dialog. The
/// daemon validates the frame is header-only (rejects any non-empty
/// payload — see followup hardening at the handler), sends back a
/// [`KIND_SHUTDOWN_ACK`] **before** beginning teardown, then iterates
/// its agent registry, SIGTERMs each child with a short grace before
/// SIGKILL, then exits. Idempotent on the daemon side
/// (`AgentPtyRegistry::shutdown_all_graceful` guards via a latch).
pub const KIND_SHUTDOWN: u8 = 0x15;
/// PRD #92 F1 followup: server → client header-only frame acknowledging
/// receipt of a well-formed [`KIND_SHUTDOWN`]. Sent **before** the daemon
/// begins teardown so the TUI can distinguish "daemon acknowledged"
/// from "old daemon closed the connection on an unknown frame" — the
/// original F1 wire used socket-close as the implicit ack, which was
/// indistinguishable from the upgrade-mismatch case (a daemon predating
/// `PROTOCOL_VERSION = 2` would close the connection on an unknown
/// frame kind). With the explicit ack the client treats
/// EOF-without-ack, an unrecognised frame, and the 1-second timeout
/// alike as errors, surfaces them via `ui.status_message`, and does
/// not exit the TUI — the user can retry, Detach, or `pkill` from a
/// shell.
pub const KIND_SHUTDOWN_ACK: u8 = 0x16;
/// PRD #20 R20-007 (finding #10): server → client frame emitted on the attach
/// stream when a `KIND_STREAM_IN` key/paste frame is REFUSED because the target
/// became non-live (history-only / view-only), exited, or rebound while the
/// stream stayed open. Carries a short UTF-8 reason (e.g. `history-only`) as its
/// payload. UNLIKE [`KIND_STREAM_END`] it does NOT end the stream — the client
/// stays attached (still sees output) and can surface honest feedback + leave
/// its input mode, and subsequent frames to a still-non-live target are each
/// rejected the same way. Adding this server→client frame changes the attach
/// stream wire shape, so it rides the `PROTOCOL_VERSION` 5 → 6 bump (see below).
pub const KIND_STREAM_REJECT: u8 = 0x17;

/// PRD #882 — server → client on an attach stream: the agent's PTY geometry
/// changed, payload `{"rows":N,"cols":M}`.
///
/// **Sent only to an attach that declared a viewport** (`AttachStream`'s
/// optional `rows`/`cols`), and that gate is the whole compatibility story.
/// [`crate::daemon_client::AttachConnection::next_output`] treats any frame kind
/// it does not know as end-of-stream — it warns and returns `Ok(None)`, which
/// tears the pane down — so a client predating this frame would lose its pane
/// the first time the daemon pushed one. A client that predates it also cannot
/// send the field that opts in, so it is never sent one.
///
/// The push exists because a viewer cannot ask. When the applied size moves
/// because a *different* client attached, detached or resized, every other
/// viewer's parser is suddenly the wrong shape for the bytes arriving, and the
/// TUI has no steady-state poll to notice with (see PRD #882 Q2).
pub const KIND_GEOMETRY: u8 = 0x18;

/// PRD #882 — decode a `KIND_GEOMETRY` payload (`{"rows":N,"cols":M}`).
///
/// Returns `None` for anything that does not parse as both fields in `u16`
/// range. A malformed geometry frame is dropped rather than guessed at: the
/// value drives how every subsequent byte is interpreted, so half-decoding one
/// would mis-parse the agent's screen — the exact failure PRD #104 exists to
/// prevent — where ignoring it leaves the previous, known-good geometry in
/// place until the next push.
pub fn parse_geometry_frame(bytes: &[u8]) -> Option<(u16, u16)> {
    let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let rows = u16::try_from(v.get("rows")?.as_u64()?).ok()?;
    let cols = u16::try_from(v.get("cols")?.as_u64()?).ok()?;
    Some((rows, cols))
}

/// PRD #76 M2.21: wire-format version for the attach socket. Bump every time
/// the on-the-wire shape changes in a way an older client/daemon would
/// mis-parse — new `KIND_*` codes, payload schema changes, new request
/// variants. PRD #76 has accumulated several silent bumps (M2.17 added
/// `KIND_EVENT`, M2.19 changed its payload to `BroadcastMsg`, earlier
/// milestones added `Resize` / `SetAgentLabel` / `SubscribeEvents`); this
/// constant starts at the first post-M2.19 version so older daemons fail the
/// handshake instead of silently dropping live updates.
///
/// Additive `#[serde(default, skip_serializing_if = "Option::is_none")]`
/// fields do NOT require a bump — they're forward-compatible by design. See
/// the module-level "Protocol versioning" section for the full bump policy.
///
/// PRD #120 bumped 3 → 4: the `KIND_EVENT` payload
/// ([`crate::event::BroadcastMsg`]) gained a new
/// [`crate::event::BroadcastMsg::OrchestrationSurface`] variant (a new `kind`
/// tag) so the daemon can surface a freshly-spawned orchestration tab to
/// already-attached TUIs. An older client receiving the new tag would fail to
/// deserialize the frame, so this is a non-forward-compatible payload-schema
/// change.
///
/// PRD #201 bumped 4 → 5: [`crate::event::AgentType`] gained a wire-serialized
/// `Pi` variant that rides `AgentRecord.agent_type` (the `ListAgents`
/// `KIND_RESP`) and `AgentEvent.agent_type` (the `KIND_EVENT` broadcast). A
/// pre-Pi reader has neither the `Pi` variant NOR (before this PRD) a
/// `#[serde(other)]` catch-all, so `agent_type = "pi"` fails its whole-response
/// / whole-frame decode — a non-forward-compatible payload-schema change, the
/// same class as #120's new enum variant. The bump marks the break so the
/// old-reader/new-daemon pairing is detectable at handshake time rather than
/// arriving as a mid-session deserialize crash; when this was written
/// `crate::connect::probe_remote_protocol` also *refused* on it, which it no
/// longer does — see the enforcement note below. `AgentType`
/// now also carries `#[serde(other)]` so THIS build and every future one
/// degrade an unknown agent type to the neutral `None` placeholder rather than
/// erroring — future agent-type additions therefore need no further bump — but
/// already-released pre-Pi binaries predate that fallback, which is exactly
/// what this version bump guards.
///
/// PRD #20 bumped 5 → 6 (findings #6 + #10 — one coherent Rule 12 decision):
/// finding #10 adds a new server→client attach-stream frame kind
/// ([`KIND_STREAM_REJECT`]) so the daemon can report a typed input rejection
/// instead of silently dropping bytes. A new frame kind changes the stream wire
/// shape (an older client would see an unrecognised kind), so per the task's
/// Rule 12 rule this is a hard bump, not an additive-field change. Finding #6's
/// guarded-send capability rides ALONGSIDE this as an additive, optional field
/// on the `Hello` reply (`guarded_send`, removed with that send by PRD #1666) — a NEW client checks
/// that explicit capability (NOT the version number) before an identity-bearing
/// send, and fails safe when it is absent, so the two concerns are decoupled: an
/// old daemon that happens to share a version can never be mistaken for one that
/// enforces the identity/idempotency guards. Documented as a semantic
/// cross-version consideration in `changelog.d/20.breaking.md`; a
/// previous-release-daemon manual test is required at release.
///
/// PRD #370 bumped 6 → 7: [`crate::event::EventType`] gained `ShellBusy` /
/// `ShellIdle` variants (the daemon-synthesized "a foreground shell command
/// is running" signal), following the exact precedent PRD #201 set for
/// `AgentType::Pi` above — a pre-#370 reader has neither variant nor a
/// `#[serde(other)]` catch-all, so a `KIND_EVENT` frame carrying one fails
/// its whole-frame decode. The bump marks the old-reader/new-daemon pairing as
/// skewed at handshake time instead of letting it land as a mid-session crash;
/// the enforcement note below records where that is acted on today.
/// `EventType` now also carries `#[serde(other)]`
/// (mirroring `AgentType`'s retrofit), so future event-type additions need
/// no further bump.
///
/// Issue #717 bumped 7 → 8, for TWO changes that the module's own bump policy
/// above names explicitly and that ship as one decision.
///
/// A new REQUEST variant ([`AttachRequest::DispatchWorktreeClosePreview`]) — the
/// close dialog asking what a confirmed close would leave behind. That break is
/// one-directional and mild: a NEW client asking an OLD daemon gets a decode
/// failure, which the call site already treats as "render no warning".
///
/// And a new `KIND_EVENT` payload variant
/// ([`crate::event::BroadcastMsg::WorktreeKept`]) — the daemon reporting what
/// the close ACTUALLY left behind. This is the harder half, and the same class
/// as PRD #120's `OrchestrationSurface` above: an older peer has no such `kind`
/// tag and fails the whole-frame decode, taking its event subscription down with
/// it rather than skipping one message.
///
/// The second is what makes the bump load-bearing rather than bookkeeping. The
/// constant's job here is to make a skewed pairing *identifiable* at handshake
/// time instead of letting it surface later as a dead event stream. The reply's
/// [`AttachResponse::kept_worktree`] field is additive and would have needed no
/// bump on its own.
///
/// **8 → 9 (PRD #882).** The attach stream gained a server → client frame kind,
/// [`KIND_GEOMETRY`], carrying the agent's applied PTY geometry, and
/// `AttachStream` / `Resize` gained optional fields (`rows`/`cols`,
/// `viewer`) with `AttachResponse` gaining `viewer` / `applied_rows` /
/// `applied_cols`. The optional fields alone would not need a bump — the
/// additive-field precedent on `AttachResponse` is well established — but a new
/// frame kind is a wire-shape change, and the *meaning* of `Resize` moved with
/// it: it is now a request the daemon may only partly honour, answered with the
/// geometry actually applied.
///
/// The break is deliberately contained rather than merely declared. A client
/// that predates this never sends the `AttachStream` viewport, and the daemon
/// sends `KIND_GEOMETRY` only to attaches that did — so an older client cannot
/// be handed a frame kind that
/// [`crate::daemon_client::AttachConnection::next_output`] would read as
/// end-of-stream and tear its pane down for. What an older client loses is
/// participation: its resizes take the unattributed path and it is not told when
/// somebody else moves the size.
///
/// **PRD #819's four new `AttachRequest` variants rode that same 9, and did not
/// bump again.** [`AttachRequest::ListProjects`], [`AttachRequest::ResolveProject`],
/// [`AttachRequest::PrepareWorkflow`] (since #1045 the legacy spelling of
/// [`AttachRequest::PrepareOrchestration`]) and [`AttachRequest::StartPreparedAgent`]
/// are on the bump list for the ordinary reason — an older daemon fails the
/// frame decode on a variant it does not have — but one bump covers every wire
/// change made before 9 ships, and 9 was unreleased when they landed: `v0.39.4`
/// carried `PROTOCOL_VERSION = 8`, and PRD #882's change above landed after that
/// tag. The [`AttachResponse::capabilities`] field that goes with them is
/// additive and optional and would have needed no bump of its own; it is what
/// lets a client tell "speaks 9" from "answers this verb", which is exactly what
/// was needed while more than one build carried 9.
///
/// **That paragraph is in the past tense because its deadline has passed.** It
/// used to close by saying "do not read that as licence to keep adding variants
/// at 9 — it holds only while 9 is unreleased", and then went on asserting that
/// 9 was unreleased long after it shipped: `v0.40.0`, `v0.40.1` and `v0.40.2`
/// all carry 9. Issue #1049 found the claim still written here. Check the
/// released tags before concluding a number is still free —
/// `for t in $(git tag --sort=-v:refname | head -5); do git show
/// "$t:src/daemon_protocol.rs" | grep -m1 PROTOCOL_VERSION; done` — rather than
/// trusting a sentence in this comment that was true only when it was written.
///
/// **9 → 10 (issue #1049).** [`AttachRequest::StopDaemon`], the first wire verb
/// that stops the deck itself. On the bump list for the ordinary reason — an
/// older daemon fails the frame decode on a variant it does not have — but
/// unlike the four above this one cannot ride an unshipped number, because 9
/// has shipped. So it is a real compatibility break, and per
/// `docs/develop/versioning.md` the release carrying it is a **minor** bump
/// while this project is `0.x`.
///
/// The reply's [`AttachResponse::stop_refusal`] field is additive and optional
/// and would have needed no bump of its own. [`CAP_STOP_DAEMON`] is what lets a
/// client tell "speaks 10" from "answers this verb", which is the negotiation a
/// client should actually read — the same reason the PRD #819 verbs have
/// capability strings.
///
/// **10 → 11 (PRD #1666).** The deck now delivers every message to an agent
/// through a per-agent inbox, and the clients stop typing messages into panes
/// themselves: a seed, an orchestrator's role context and the
/// configuration-generation prompt are handed to the daemon with
/// [`AttachRequest::PostMessage`]. [`AttachRequest::PostMessage`] and
/// [`AttachRequest::ListInbox`] are capability-gated, and
/// [`crate::event::BroadcastMsg::Inbox`] is a kind an older client reads as
/// `Unknown`, so none of them would need the bump on its own. The bump is for
/// the pairing: a new client paired with an older daemon could deliver nothing
/// to that daemon's agents without keeping the typing path PRD #1666 deletes,
/// so the two refuse each other instead. The meaning that moved behind the
/// unversioned hook socket is declared separately, as
/// `1666-inbox-replaces-typed-delivery` in [`CONTRACT_BREAKS`].
///
/// **11 → 12 (PRD #1666 part 2).** 11 shipped in `v0.47.0`, so part 2 cannot
/// ride it. The bump is for one shape change on the attach wire: the agent
/// card's integration notice gained the value `hooks_too_old`
/// ([`crate::inbox_display::IntegrationNotice::HooksTooOld`]), a new value of
/// a serialized enum that a 0.47.0 reader has no fallback for. It rides the
/// `inbox` and `inbox-handover` broadcasts and the inbox summary on an agent
/// record, so a 0.47.0 client would fail to decode the very event that tells
/// it how to recover. The meanings that moved behind the unversioned hook
/// socket are declared separately in [`CONTRACT_BREAKS`]:
/// `1666-claude-one-shot-receipts` and
/// `1666-explicit-ack-requires-handed-attempt`. The hook socket's own skew,
/// a newer hook against an older daemon, is not something this number can
/// refuse — a one-shot CLI runs no handshake — so it is closed on that socket:
/// a one-shot asks `inbox_receipts` and sends its request only to a daemon
/// that answers [`crate::inbox_hub::ONE_SHOT_RECEIPTS`], on verbs an older
/// daemon cannot decode.
///
/// **PRD #1105 narrows the bump rule the paragraphs above restate, and
/// contributes no bump of its own for [`AttachRequest::FocusGained`].** The 10
/// is issue #1049's, for `StopDaemon`. `focus-gained` ships under that number
/// without contributing to it, and the two facts are independent: #1049 bumped
/// for its own change, and a capability-gated variant would have needed no bump
/// whatever the number happened to be — so do not read the 10 as having been
/// spent on focus, and do not read it as overturning this decision. Read
/// literally, "on the bump list for the ordinary reason —
/// an older daemon fails the frame decode on a variant it does not have" says
/// this one needs 11. What it argues from is the first sentence of this module's
/// versioning note — bump when a change "would cause an older or newer peer to
/// mis-parse a frame" — and a variant every client withholds until
/// [`CAP_FOCUS_GAINED`] is advertised sends an older daemon no such frame in the
/// ordinary pairings: a newer client against an older daemon withholds it, an
/// older client never sends it, and the `client_id` riding on `AttachStream` is
/// an additive optional key. The residual is the window `StartPreparedAgent`'s
/// docs describe — a handle whose cached capability set outlived a daemon
/// replaced by an older build — and here it fails closed: the claim is refused
/// and nothing changes. "Another break for every user" is true of a variant a
/// client sends unconditionally, which is the case that paragraph was written
/// about, and not of one gated by the mechanism PRD #819 added for exactly this:
/// telling "speaks this number" from "answers this verb".
///
/// **The unreleased-number argument would also reach "no further bump", and is
/// deliberately not what this rests on.** 10 was unreleased when `focus-gained`
/// landed — every tag up to and including `v0.40.2` carries 9 or less — so #819's
/// "one bump covers every wire change made before it ships" is a second route to
/// the same answer. It is not the route taken, because it is exactly the claim
/// the paragraph above records going stale: it expires the moment 10 ships,
/// while the capability gate does not. Re-check the released tags with the
/// command above rather than trusting this sentence.
///
/// The cost side decided it rather than the letter. A bump makes the desktop
/// refuse every daemon at the preceding number outright (see the enforcement
/// note below), including remote decks the user cannot upgrade, and it would buy
/// no structural safety the capability does not already provide. Two limits,
/// stated so this is not read as a general licence either. It covers only a
/// variant whose every
/// sender checks the capability first — both public entry points do, because
/// [`crate::daemon_client::DaemonClient::focus_gained`] delegates to
/// [`crate::daemon_client::DaemonClient::focus_gained_while`], which holds the
/// one check — and a raw sender that skips it gets the older daemon's
/// `malformed request` refusal and no state change. And it says nothing about
/// *semantic* breaks: focus-driven sizing changes what an older, #882-era viewer
/// can be handed, which is a `changelog.d/*.breaking.md` question and is
/// answered in the PRD #1105 Work Log (2026-09-17).
///
/// The general form of this exception — the same rule, stated for any gated
/// variant rather than for this one — is written up in
/// `docs/develop/versioning.md`, under "How a break is detected and marked"
/// item 1, which names `focus-gained` as its worked example. The two are meant
/// to say the same thing; if you change one, change the other.
///
/// **PRD #1223 contributes no bump either, for four capability-gated
/// additions.** Two variants, [`AttachRequest::ListDirectories`]
/// ([`CAP_LIST_DIRECTORIES`]) and [`AttachRequest::NewAgentOptions`]
/// ([`CAP_NEW_AGENT_OPTIONS`]), each withheld by its `DaemonClient` method and
/// failing closed in the residual pairing as `focus-gained` does; and two
/// optional fields on verbs every daemon already knows,
/// [`AttachRequest::StartAgent`]'s `authoring_kind` ([`CAP_AUTHORING_KIND`])
/// and [`AttachRequest::StartPreparedAgent`]'s `use_configured_command`
/// ([`CAP_PREPARED_ROLE_COMMAND`]). The two fields' residual does NOT fail
/// closed — an older daemon drops the key and reports success — which is why
/// their one sender each (`start_authoring_agent`, `start_prepared_role`)
/// decides from a fresh handshake; `docs/develop/versioning.md` item 1 records
/// that residual. No existing field changed meaning, so no
/// [`CONTRACT_BREAKS`] entry either.
///
/// **Issue #1045 contributes no bump for renaming `prepare-workflow` to
/// [`AttachRequest::PrepareOrchestration`] on the wire.** The new op is gated
/// on [`CAP_PREPARE_ORCHESTRATION`] by the client library, in
/// [`crate::daemon_client::DaemonClient::prepare_orchestration`], which falls
/// back to the legacy op when a daemon advertises only [`CAP_PREPARE_WORKFLOW`];
/// and the legacy op, capability and response field are all still answered, so
/// a desktop built before the rename sees exactly the wire it always did. The
/// new response field [`AttachResponse::orchestration_prepared`] is additive and
/// optional and is written only in reply to the new op. Nothing changed meaning,
/// so no [`CONTRACT_BREAKS`] entry and no `.breaking.md`. The residual is the
/// usual one — a cached capability set that outlived a daemon replaced by an
/// older build — and it fails closed: the older daemon refuses the unknown
/// variant and nothing is prepared.
/// **Issue #1240 contributes no bump either**: three optional fields on
/// [`AttachRequest::ListDirectories`] — `include_hidden`, `include_symlinks`
/// and `filter` — gated on [`CAP_LIST_DIRECTORIES_OPTIONS`], and one optional
/// field on the reply's entries (`is_symlink`, omitted when `false`, and only
/// ever `true` when a request asked for symlinks). The fields' residual does
/// not fail closed — an older daemon drops the keys and answers the PRD #1223
/// listing — but it degrades to exactly the listing that daemon has always
/// given, which is why their sender
/// ([`crate::daemon_client::DaemonClient::list_directories`]) decides from the
/// cached handshake rather than a fresh one. No existing field changed
/// meaning: a request that sets none of them is answered as before.
///
/// **Issue #1233 contributes no bump for giving each preparation its own
/// coordinator-context file.** Nothing on the wire moved:
/// [`crate::event::PreparedOrchestration`]'s `context_path` and `prompt` keep
/// their shape and their documented meaning — where this preparation's context
/// was published, and the line that points the coordinator at it — and only the
/// file name they carry changed, from the fixed `orchestrator-context.md` to
/// `orchestrator-context-<32 hex>.md`. A desktop of either age delivers the
/// `prompt` it is handed verbatim. The pairing that could have regressed is an
/// older TUI re-arming a daemon-published orchestration after compaction, which
/// reads the task back from the fixed name; the daemon still refreshes that name
/// as a compatibility mirror, so that pairing keeps exactly its pre-#1233
/// behaviour. Every pairing is today's behaviour or better, so no
/// [`CONTRACT_BREAKS`] entry and no `.breaking.md` for this half of the issue.
/// Retiring the mirror is follow-up #1395, and is the point at which that
/// pairing has to be argued again.
///
/// **Issue #1395 retires it: no bump, and a declared semantic break.** Nothing
/// on the wire moved. What moved is a side effect a client could rely on: a
/// daemon no longer refreshes `.dot-agent-deck/orchestrator-context.md` after
/// a preparation or a spawn, and its retention sweep removes a copy an older
/// deck left, whatever its age. The pairing argued above now regresses: a TUI
/// from before #1233 (v0.43.0 and older) re-arms a daemon-published
/// orchestration from that name, and finds no brief or a stale one. Those
/// TUIs speak protocol 10 or older against this daemon's 12; the
/// supported-clients cut-off in `docs/develop/versioning.md` moves past them
/// with this change. A
/// TUI from #1233 up to this change reads the name only for a tab whose own
/// file it does not know — in a pairing with this daemon, a `Ctrl+n` tab
/// rebuilt after a reattach, which never carried a task — and now finds only
/// what an older process wrote there, or nothing. Role commands and templates
/// that read the fixed name find it gone. Declared as
/// `1395-fixed-path-context-mirror-retired` in [`CONTRACT_BREAKS`] with
/// `changelog.d/1395.breaking.md`.
///
/// Its second half, refusing an ambiguous orchestration name with
/// [`PROJECT_ERR_AMBIGUOUS_ORCHESTRATION`], moves no wire either — a new error
/// code on an existing refusal channel — but it IS a semantic break, the
/// #555/#580 shape, and is declared as `1233-prepare-refuses-ambiguous-orchestration`
/// in [`CONTRACT_BREAKS`] with `changelog.d/1233.breaking.md`.
///
/// Its third half, the daemon-owned preparation deadline, is a new capability
/// string ([`CAP_PREPARE_DEADLINE`]) and a new error code
/// ([`PROJECT_ERR_PREPARATION_EXPIRED`]) with no field and no variant, so it
/// moves no version either. It is read as a transient refusal of the
/// [`PROJECT_ERR_BUSY`] class rather than a change to what a valid request
/// means, so it has no [`CONTRACT_BREAKS`] entry. The only client that acts on
/// the capability is the desktop, which bounds its preparation call against a
/// deck naming it and keeps waiting an older one out.
///
/// **Issue #1445 contributes no bump for
/// [`AttachRequest::RecordOrchestratorContext`]**, for the reason `focus-gained`
/// needed none: its one sender,
/// [`crate::daemon_client::DaemonClient::record_orchestrator_context`], withholds
/// it unless [`CAP_RECORD_ORCHESTRATOR_CONTEXT`] is advertised, and the residual
/// pairing — a cached capability set that outlived a daemon replaced by an older
/// build — fails closed: that daemon refuses the unknown variant and records
/// nothing, which is exactly the pre-#1445 behaviour. No existing field changed
/// meaning: [`crate::agent_pty::AgentRecord::orchestrator_context_path`] still
/// names the coordinator's own context file, now the newest one rather than the
/// first, and its one reader, the TUI, already takes it as "this tab's own
/// file". So no
/// [`CONTRACT_BREAKS`] entry and no `.breaking.md`.
///
/// **PRD #1487 contributes no bump for [`AttachRequest::RestartDaemon`].** It
/// is the second rung of the graded path (`CLAUDE.md` rule 18): a new variant
/// whose one sender, [`crate::daemon_client::DaemonClient::restart_daemon`],
/// withholds it unless the `Hello` reply of that same call names
/// [`CAP_RESTART_DAEMON`] — so an older daemon is never sent it, and an older
/// client never sends it. The reply's [`AttachResponse::restart`] is additive
/// and optional. No existing field or verb changed meaning, so no
/// [`CONTRACT_BREAKS`] entry and no `.breaking.md`. The residual is the usual
/// one — a raw sender that skips the check gets an older daemon's
/// `malformed request` refusal and nothing is stopped — and it fails closed.
/// Its [`AttachResponse::instance_id`] on the live `Hello` reply is the first
/// rung, an additive optional field, so it contributes no bump either.
///
/// **PRD #1497 contributes no bump for [`AttachRequest::SubscribeTurnReplies`]**,
/// for the same reason: its one sender,
/// [`crate::daemon_client::DaemonClient::subscribe_turn_replies`], withholds it
/// unless [`CAP_TURN_REPLIES`] is advertised on a fresh `Hello`, and a daemon
/// replaced by an older build in between refuses the unknown variant and opens
/// nothing. Its [`TurnReply`] frames travel only on that variant's own
/// connection, so no existing stream's payload changed, and the reply text
/// reaches the daemon beside a hook-socket event line rather than inside
/// [`crate::event::AgentEvent`] (`crate::turn_reply::TURN_REPLY_LINE_KEY`),
/// which an older daemon ignores. No existing field changed meaning, so no
/// [`CONTRACT_BREAKS`] entry and no `.breaking.md`. The empty [`FinalReply`]
/// that reports a turn with no reply (audit A2) was defined on that same
/// unreleased stream before any build that serves it shipped, so it changed
/// the meaning of nothing a released client reads either.
///
/// **PRD #1258 contributes no bump for [`AttachRequest::HostMetrics`]**, on the
/// same rung: its one sender,
/// [`crate::daemon_client::DaemonClient::host_metrics`], withholds it unless
/// [`CAP_HOST_METRICS`] is advertised, and its answer
/// [`AttachResponse::host_metrics`] is an additive optional field. It reads the
/// host and changes no state, and no existing field or verb changed meaning, so
/// no [`CONTRACT_BREAKS`] entry and no `.breaking.md`. The residual — a cached
/// capability set outliving a daemon replaced by an older build — fails
/// closed: that daemon refuses the unknown variant and the client reports an
/// error rather than numbers. The health levels added beside the numbers
/// ([`HealthLevel`]: `DiskUsage::level`, `HostMetrics::load_level` and
/// `memory_level`) are additive optional fields of that reply, rule 18's
/// additive rung, so no bump either: an older client ignores them, and an
/// older daemon omits them, which a client shows as an uncoloured number.
///
/// # Where this constant is enforced
///
/// **Two call sites refuse on it, and both require exact equality**
/// (`server_version == Some(PROTOCOL_VERSION)`):
///
/// - **The desktop.** `classify_handshake` in
///   `desktop/src-tauri/src/daemon_bridge.rs` runs the comparison *before* the
///   build-stamp one, and the stamp check's session-scoped bypass cannot reach
///   it — so a desktop and a daemon that disagree here never exchange a second
///   frame.
/// - **The TUI's startup handshake against a local daemon** (issue #405).
///   [`crate::build_version_handshake::ensure_compatible_daemon_or_die`] reads
///   the daemon's `server_version` before any build-id branching. A skewed
///   daemon may still be *restarted* by that handshake — silently when no agents
///   run under it, or on the user's `S` — since the fresh daemon speaks this
///   build's protocol; what it can no longer be is *attached to*. A build-id
///   match does not wave the skew through, and declining the restart exits with
///   a refusal that names both numbers instead of returning `ProceedOnExisting`.
///
/// The check is written at each site rather than shared, because it is one
/// equality; the two are meant to stay the same rule, and a directional one was
/// rejected for the reason `build_version_handshake`'s `ProtocolCheck` gives.
/// PRD #1666 part 2 (`lifecycle/handshake/011`): both clients re-run that
/// check when a daemon replaced mid-session is reached again. The TUI's event
/// subscriber and its panes' auto-reattach ask
/// [`crate::daemon_client::DaemonClient::check_protocol`] before they
/// subscribe or attach, and a mismatch attaches nothing and shows a refusal
/// naming both numbers; the desktop drops an endpoint's held handshake when a
/// terminal stream or its event watcher's subscription ends, so the next
/// attach classifies the daemon then answering.
/// What it does **not** cover: the one-shot CLI subcommands (`delegate`,
/// `work-done`, `agent-event`, `daemon status`, …), which send their request
/// without that handshake, and the TUI's other requests (a listing, a resize,
/// a start), which are sent on whatever answers without a check of their own.
///
/// Before #491, [`crate::connect::probe_remote_protocol`] compared a remote's
/// `server_version` against the laptop's and hard-failed on a difference, and
/// the bump rationales above each named that refusal as the payoff. #491 removed
/// the comparison, because it could not fail for a real reason: `connect` is an
/// `ssh -t` wrapper that runs the *remote* binary's TUI against the *remote*
/// daemon, so the laptop's constant was never a party to that attach
/// conversation. The probe still refuses a remote that cannot answer
/// `daemon hello` at all — an install floor, not a version verdict — and the
/// remote's own TUI now runs the check above against the remote's own daemon.
///
/// Keep bumping this on every wire-shape break — "break" in the sense of this
/// module's bump list at the top, which a capability-gated variant is
/// deliberately not on. The bump is what makes a skew *nameable* — the number
/// the handshake reports and `daemon hello` prints — and, at the two sites
/// above, what makes it *refused*.
pub const PROTOCOL_VERSION: u32 = 12;

/// The attach-protocol version the daemon's `Hello` handler advertises as
/// [`AttachResponse::server_version`]. [`PROTOCOL_VERSION`] in every shipped
/// build.
///
/// Issue #405 test seam: `DOT_AGENT_DECK_TEST_PROTOCOL_VERSION_OVERRIDE`
/// replaces the advertised number, so an L2 test can start a daemon that
/// *claims* another protocol and drive the real TUI's refusal against it. The
/// daemon and the TUI there are one compiled binary sharing one constant, so
/// without this no PTY test can produce a protocol skew at all. Only the reply's
/// number moves; the daemon still speaks this build's wire — which is exactly
/// why the branch must never exist in a binary someone runs for real.
///
/// So it needs BOTH `feature = "e2e"` and `debug_assertions`. `e2e`, as
/// [`crate::platform::paths`]' current-exe override does, keeps it out of a
/// `cargo test-fast` run and every ordinary build; `debug_assertions`, as
/// [`crate::build_id::local_build_id`]'s override does, keeps it out of a
/// release-profile binary even if someone builds one with `--features e2e`.
pub fn advertised_protocol_version() -> u32 {
    #[cfg(all(feature = "e2e", debug_assertions))]
    if let Some(v) = std::env::var("DOT_AGENT_DECK_TEST_PROTOCOL_VERSION_OVERRIDE")
        .ok()
        .and_then(|s| s.parse().ok())
    {
        return v;
    }
    PROTOCOL_VERSION
}

/// Hard cap on a single frame's payload length. Defends against a malicious
/// or buggy peer trying to allocate gigabytes off a forged length prefix.
/// 16 MiB is well above any reasonable PTY chunk or scrollback snapshot.
///
/// `pub(crate)` rather than private (issue #478) because the bound belongs to
/// the *protocol*, not to [`read_frame`]: the TUI's synchronous one-shot client
/// (`ui::send_daemon_request_blocking_with_timeout`) decodes the same 5-byte
/// header without the async reader, and used to allocate straight off the u32.
/// Both sides now read the one constant — do not re-spell the 16 MiB literal.
pub(crate) const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

// ---------------------------------------------------------------------------
// PRD #819: capability strings, and the project verbs' bounded error codes.
// ---------------------------------------------------------------------------

/// Capability string for [`AttachRequest::ListProjects`].
///
/// The strings are the kebab-case `op` names the request enum already
/// serializes to, so there is one spelling of each verb rather than two that
/// can drift.
pub const CAP_LIST_PROJECTS: &str = "list-projects";

/// Capability string for [`AttachRequest::ResolveProject`].
pub const CAP_RESOLVE_PROJECT: &str = "resolve-project";

/// Capability string for [`AttachRequest::PrepareOrchestration`] (issue #1045).
///
/// The verb PRD #819 shipped as `prepare-workflow`, renamed on the wire so the
/// protocol says **orchestration** like both clients do
/// (`docs/develop/glossary.md`). Advertised on exactly the platforms
/// [`CAP_PREPARE_WORKFLOW`] is, beside it rather than instead of it — see that
/// constant for why both are advertised and when the old one can go.
pub const CAP_PREPARE_ORCHESTRATION: &str = "prepare-orchestration";

/// **Legacy** capability string for [`AttachRequest::PrepareWorkflow`], the
/// pre-#1045 spelling of [`CAP_PREPARE_ORCHESTRATION`].
///
/// Still advertised, and the legacy variant still answered, because a desktop
/// built before #1045 checks for this string and sends this op: striking it
/// would degrade that desktop to "cannot launch" against a newer daemon at an
/// unchanged [`PROTOCOL_VERSION`]. A client of this build prefers the new
/// spelling and falls back to this one only against a daemon that advertises
/// nothing newer
/// ([`crate::daemon_client::DaemonCapabilities::prepare_orchestration_spelling`]).
///
/// **When it can be retired:** in the change that next bumps
/// [`PROTOCOL_VERSION`]. The desktop is the one client in this repository that
/// sends a prepare verb, and its `classify_handshake` refuses any daemon whose
/// number differs from its own — so once the number moves, no desktop that
/// knows only this spelling can connect to a build carrying the new number.
/// Retire it together with [`AttachRequest::PrepareWorkflow`] and
/// [`AttachResponse::workflow_prepared`]; the three are one legacy surface.
pub const CAP_PREPARE_WORKFLOW: &str = "prepare-workflow";

/// Capability string for issue #1233 item 4: this daemon bounds
/// [`AttachRequest::PrepareOrchestration`] (both spellings) at
/// [`crate::project_resolve::PREPARE_DEADLINE`].
///
/// Names a BEHAVIOUR rather than a verb or a field, and what it promises is
/// exactly three things: the preparation is answered at that deadline at the
/// latest — or just past it, when the work committed first, with nothing
/// blocking between that commit and the answer — including when a blocking
/// filesystem call behind it stalls (the call keeps its thread; the answer does
/// not wait for it); a preparation that expires is refused with
/// [`PROJECT_ERR_PREPARATION_EXPIRED`], leaves no live token, writes no mirror,
/// and withdraws any context file it published, best effort — one still
/// running at the deadline does so at its next deadline check; and every
/// preparation publishes a file of its own, so even one answered late cannot
/// replace a retry's (the fixed-name mirror binds nothing: this daemon never
/// lets the earlier publish's mirror write land over the retry's, but a TUI or
/// `dispatch` mirroring into the same project from its own process can still
/// leave it with their bytes). Together those are what make a CLIENT-side bound on
/// the call safe:
/// the desktop wraps its preparation in its per-call timeout only against a
/// daemon that names this, and keeps waiting an older one out. Nothing on the
/// wire depends on it, so an older daemon simply does not name it.
///
/// **Unix-only**, beside [`CAP_PREPARE_ORCHESTRATION`]: it qualifies a verb
/// this build refuses on other platforms.
pub const CAP_PREPARE_DEADLINE: &str = "prepare-deadline";

/// Capability string for [`AttachRequest::StartPreparedAgent`].
///
/// Withheld wherever [`CAP_PREPARE_ORCHESTRATION`] is withheld, and the two are
/// only useful together: a build that cannot prepare an orchestration can never
/// have issued a token, so a prepared start on it has nothing to present.
pub const CAP_START_PREPARED_AGENT: &str = "start-prepared-agent";

/// Capability string for [`AttachRequest::StopDaemon`] (issue #1049).
///
/// Worth reading the capability rather than [`PROTOCOL_VERSION`] here, for a
/// reason specific to this verb: the fallback when it is absent is the
/// PID-based [`crate::daemon_stop::run_daemon_stop`], which only exists for a
/// *local* endpoint. A client holding a remote endpoint that finds this
/// capability missing has no second path to try, so the honest thing is to tell
/// the user the deck is too old to be stopped over the wire rather than to
/// attempt something that cannot work.
pub const CAP_STOP_DAEMON: &str = "stop-daemon";

/// Capability string for [`AttachRequest::FocusGained`] (PRD #1105, focus-driven
/// sizing).
///
/// Same convention as the PRD #819 verbs: the string is the variant's `op`. A
/// client sends `focus-gained` only to a daemon whose `Hello` reply names this
/// string, and withholds it otherwise — including when the reply carries no
/// `capabilities` at all, which is every daemon that predates PRD #819.
///
/// Advertised on every platform: recording which client claimed focus touches
/// no filesystem and no platform-specific surface, so nothing here parallels the
/// Unix-only carve-out of [`CAP_PREPARE_ORCHESTRATION`].
pub const CAP_FOCUS_GAINED: &str = "focus-gained";

/// Capability string for [`AttachRequest::AnswerQuestion`] (PRD #1631).
///
/// Same convention as [`CAP_FOCUS_GAINED`]: the string is the variant's `op`,
/// and a client sends `answer-question` only to a daemon whose `Hello` reply
/// names it — [`crate::daemon_client::DaemonClient::answer_question_while`]
/// holds the check. Advertised on every platform: the dispatch arm is not
/// `#[cfg]`-gated.
pub const CAP_ANSWER_QUESTION: &str = "answer-question";

/// Capability string for [`AttachRequest::AnswerQuestion`]'s `client_token`
/// and the snapshot's [`crate::question::AnswerSettlement`]s (PRD #1666 part
/// 3, Q35): this daemon settles a tokened answer it held into the snapshot.
///
/// Names a FEATURE, like [`CAP_AUTHORING_KIND`] names a field: an older daemon
/// drops the token silently and never reports a settlement, so a client
/// sends the token only to a daemon whose `Hello` reply names this. Advertised
/// since Q35-17, on both platform lists: the `AnswerQuestion` arm that reads
/// the token isn't platform-gated.
pub const CAP_ANSWER_SETTLEMENT: &str = "answer-settlement";

/// Capability string for [`AttachRequest::RecordOrchestratorContext`] (issue
/// #1445).
///
/// Same convention as the PRD #819 verbs: the string is the variant's `op`, and
/// [`crate::daemon_client::DaemonClient::record_orchestrator_context`] holds the
/// check, so no call site repeats it. Advertised on every platform: the
/// dispatch arm is not `#[cfg]`-gated, and the two reads it makes go through
/// the same bounded context-file read the TUI's re-arm uses on every platform.
pub const CAP_RECORD_ORCHESTRATOR_CONTEXT: &str = "record-orchestrator-context";

/// Capability string for [`AttachRequest::SubscribeEventsWithSnapshot`] (issue
/// #1555).
///
/// Same convention as the PRD #819 verbs: the string is the variant's `op`, and
/// [`crate::daemon_client::DaemonClient::subscribe_events_with_snapshot`] holds
/// the check, so no call site repeats it. Advertised on every platform: the
/// dispatch arm is not `#[cfg]`-gated.
pub const CAP_SUBSCRIBE_EVENTS_WITH_SNAPSHOT: &str = "subscribe-events-with-snapshot";

/// PRD #82: the daemon re-arms an orchestration's coordinator itself after a
/// compaction or `/clear` — republishing the context file it records for the
/// orchestration and posting the resume line to the coordinator's inbox
/// ([`rearm_orchestrator`]) — for every orchestration it records a context file
/// for, whether or not a client is attached. Not a verb: a behaviour a client
/// reads so as not to repeat it. A TUI that sees it leaves the re-arm of such a
/// tab to the daemon and keeps its own for a tab it opened with `Ctrl+n`, whose
/// file the daemon does not record. An older daemon does not advertise it, and
/// a TUI then re-arms every tab itself, as before.
pub const CAP_REARM_ORCHESTRATOR: &str = "rearm-orchestrator";

/// Capability string for [`AttachRequest::RestartDaemon`] (PRD #1487).
///
/// Same convention as the PRD #819 verbs: the string is the variant's `op`.
/// Its one sender, [`crate::daemon_client::DaemonClient::restart_daemon`],
/// withholds the frame unless the `Hello` reply of THAT call names this
/// string — never a cached set, because the whole point of the verb is that the
/// daemon behind the endpoint gets replaced.
///
/// Advertised on every platform: the handler arm is not `#[cfg]`-gated, and
/// the successor spawn it hands off to exists on both detach backends.
pub const CAP_RESTART_DAEMON: &str = "restart-daemon";

/// Capability string for [`AttachRequest::ListDirectories`] (PRD #1223 M1).
///
/// Same convention as the PRD #819 verbs: the string is the variant's `op`, and
/// a client sends `list-directories` only to a daemon whose `Hello` reply names
/// it — [`crate::daemon_client::DaemonClient::list_directories`] holds that
/// check, so no call site repeats it. Advertised on every platform: the arm is
/// not `#[cfg]`-gated and the listing reads a directory without writing
/// anything, so nothing here parallels the Unix-only carve-out of
/// [`CAP_PREPARE_ORCHESTRATION`].
pub const CAP_LIST_DIRECTORIES: &str = "list-directories";

/// Capability string for [`AttachRequest::ListDirectories`]'s
/// `include_hidden`, `include_symlinks` and `filter` fields (issue #1240).
///
/// Names FIELDS, like [`CAP_AUTHORING_KIND`], and for the same reason: serde
/// drops an unknown key on `list-directories`, so an older daemon would answer
/// a filtered request with an unfiltered listing and report success. Held by
/// [`crate::daemon_client::DaemonClient::list_directories`], which withholds a
/// request carrying any of them from a daemon that does not name this.
/// Advertised on every platform, beside [`CAP_LIST_DIRECTORIES`].
pub const CAP_LIST_DIRECTORIES_OPTIONS: &str = "list-directories-options";

/// Issue #1240: what a caller may widen or narrow about one
/// [`AttachRequest::ListDirectories`] — the fields that request carries, as
/// one value [`crate::directory_listing::list_directories`] and
/// [`crate::daemon_client::DaemonClient::list_directories`] both take. Lives
/// here rather than in `directory_listing` because a client names it, and that
/// module owns a filesystem listing no client may run. The
/// default — every field off or absent — is the PRD #1223 listing exactly, and
/// is what a client sends to a daemon that does not advertise
/// [`CAP_LIST_DIRECTORIES_OPTIONS`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirectoryListingOptions {
    /// List children whose name starts with `.` as well.
    pub include_hidden: bool,
    /// List a child that is a symlink to a directory, by its canonical target
    /// and marked [`crate::directory_listing::DirectoryEntry::is_symlink`].
    pub include_symlinks: bool,
    /// Keep only children whose name contains this, compared
    /// case-insensitively — applied **before**
    /// [`crate::directory_listing::MAX_DIRECTORY_ENTRIES`], so the cap bounds
    /// the matches rather than the directory. Absent or empty filters nothing.
    /// Refused with [`PROJECT_ERR_INVALID_PATH`] when longer than
    /// [`crate::directory_listing::MAX_DIRECTORY_FILTER_LEN`] or carrying a
    /// control character or a path separator: a path separator is in no file
    /// name, and a name with a control character is never listed (the
    /// authoring predicate in [`crate::directory_listing`] drops it).
    pub filter: Option<String>,
}

impl DirectoryListingOptions {
    /// Whether these are the defaults — the request a daemon predating issue
    /// #1240 answers faithfully.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Capability string for [`AttachRequest::NewAgentOptions`] (PRD #1223 M2).
///
/// Held by [`crate::daemon_client::DaemonClient::new_agent_options`] the same
/// way [`CAP_LIST_DIRECTORIES`] is held by its method, and advertised on every
/// platform for the same reason.
pub const CAP_NEW_AGENT_OPTIONS: &str = "new-agent-options";

/// Capability string for [`AttachRequest::StartAgent`]'s `authoring_kind` field
/// (PRD #1223 M7).
///
/// The one capability here that names a FIELD rather than a verb, because the
/// verb it rides on has existed since the attach protocol did: serde drops an
/// unknown key on `start-agent`, so an older daemon would answer an authoring
/// start by starting a plain agent and reporting success. Held by
/// [`crate::daemon_client::DaemonClient::start_authoring_agent`], and advertised
/// on every platform — the `StartAgent` arm is not `#[cfg]`-gated and neither
/// delivery path it uses is.
pub const CAP_AUTHORING_KIND: &str = "authoring-kind";

/// Capability string for [`AttachRequest::StartPreparedAgent`]'s
/// `use_configured_command` field (PRD #1223 M6).
///
/// Names a FIELD, like [`CAP_AUTHORING_KIND`], and for the same reason: the verb
/// it rides on predates it, and serde drops an unknown key there, so an older
/// daemon would answer an opted-in start by spawning its **default shell** for
/// every role (no `command` is sent) and reporting success. Held by
/// [`crate::daemon_client::DaemonClient::start_prepared_role`], which decides
/// from a fresh handshake. **Unix-only**, travelling with
/// [`CAP_START_PREPARED_AGENT`]: a field on a verb this build refuses on other
/// platforms is not one it can honour there.
pub const CAP_PREPARED_ROLE_COMMAND: &str = "prepared-role-command";

/// Capability string for the deck's shared last command (issue #1540): the
/// [`crate::new_agent_options::NewAgentOptions::last_command`] answer field,
/// [`AttachRequest::StartAgent`]'s `remember_command` marker, and the
/// [`AttachRequest::SeedLastCommand`] verb — one feature, so one string.
///
/// Names a FEATURE rather than a single verb's `op`, because two of its three
/// parts are fields: an older daemon drops `remember_command` silently and
/// omits `last_command`, so neither can be detected from the reply, and a
/// client that wants to know whether this deck keeps the last command — and so
/// whether to keep its own copy — has only this to ask. Held by
/// [`crate::daemon_client::DaemonClient::start_form_agent`],
/// [`crate::daemon_client::DaemonClient::start_form_authoring_agent`] and
/// [`crate::daemon_client::DaemonClient::seed_last_command`], so no call site
/// checks it itself. Advertised on every platform: none of the three arms is
/// `#[cfg]`-gated, and the store is an owner-only file under the state
/// directory on every platform this builds for.
pub const CAP_LAST_COMMAND: &str = "last-command";

/// Capability string for PRD #1885's approval of a project's orchestration
/// commands and prompts: [`AttachRequest::ProjectTrustState`] and
/// [`AttachRequest::ApproveProjectTrust`] — one feature, so one string.
///
/// Both are new request variants that every sender withholds until the daemon
/// names this (CLAUDE.md rule 18's second rung), so no `PROTOCOL_VERSION` bump:
/// an older daemon has no such variants and would refuse them with the generic
/// `malformed request: …`. Held by
/// [`crate::daemon_client::DaemonClient::project_trust_state`] and
/// [`crate::daemon_client::DaemonClient::approve_project_trust`], so no call
/// site checks it itself. Advertised on every platform: neither dispatch arm is
/// `#[cfg]`-gated.
pub const CAP_PROJECT_TRUST: &str = "project-trust";

/// Capability string for issue #2330's in-deck approval requests: this daemon
/// raises a [`TrustRequest`] when it refuses to start an orchestration that is
/// not approved as its config now reads, reports the pending ones on
/// [`AttachResponse::trust_requests`] and in
/// [`crate::event::BroadcastMsg::TrustRequests`], and serves
/// [`AttachRequest::DenyTrustRequest`]. Approving one is the existing
/// [`AttachRequest::ApproveProjectTrust`], so a daemon advertising this also
/// advertises [`CAP_PROJECT_TRUST`].
///
/// **A client shows a request only from a daemon that advertises this, and
/// withholds `DenyTrustRequest` from one that does not** (CLAUDE.md rule 18,
/// second rung), so no [`PROTOCOL_VERSION`] bump. The reply field is additive
/// and optional, and the broadcast is a new `kind` an older client decodes as
/// [`crate::event::BroadcastMsg::Unknown`] (issue #1637's precedent). Held by
/// [`crate::daemon_client::DaemonClient::deny_trust_request`]. Advertised on
/// every platform: neither the raise nor the dispatch arm is `#[cfg]`-gated.
pub const CAP_TRUST_REQUESTS: &str = "trust-requests";

/// Capability string for issue #824's write of a project orchestration's role
/// `command` and `agent` values into its `.dot-agent-deck.toml`:
/// [`AttachRequest::SetProjectRoleCommands`].
///
/// A new request variant that every sender withholds until the daemon names
/// this (CLAUDE.md rule 18's second rung), so no [`PROTOCOL_VERSION`] bump: an
/// older daemon has no such variant and would refuse it with the generic
/// `malformed request: …`. The reply reuses the existing optional
/// [`AttachResponse::project_trust`]. Held by
/// [`crate::daemon_client::DaemonClient::set_project_role_commands`], so no
/// call site checks it itself. Advertised on every platform: the dispatch arm
/// is not `#[cfg]`-gated.
pub const CAP_PROJECT_ROLE_COMMANDS: &str = "project-role-commands";

/// Issue #2330: one pending in-deck approval request — an attempt to start
/// `orchestration` of `project` was refused because its text (the one
/// `digest` names) is not the approved text, and the daemon asks a client to
/// show the review. A client reads the text to show with
/// [`AttachRequest::ProjectTrustState`] on `config_dir` and `orchestration`,
/// approves with [`AttachRequest::ApproveProjectTrust`], and declines with
/// [`AttachRequest::DenyTrustRequest`] naming `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustRequest {
    /// The request's number in this daemon's lifetime, never reused.
    pub id: u64,
    /// The project identity the approval is kept under.
    pub project: String,
    /// The directory the refused attempt read the config from.
    pub config_dir: String,
    /// The name the approval is kept under (what the review shows).
    pub orchestration: String,
    /// The digest of the refused text.
    pub digest: String,
    /// What tried to start it — `dispatch`, a schedule's name, `delegate`,
    /// `pane restart`, … — escaped and bounded by the daemon.
    pub asked_by: String,
}

/// Issue #2330: every pending [`TrustRequest`], oldest first. `revision` moves
/// on every change, so a client that receives two lists out of order keeps
/// the newer one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustRequestList {
    pub revision: u64,
    #[serde(default)]
    pub requests: Vec<TrustRequest>,
}

/// The most requests a client takes from one list, whatever a daemon sends
/// ([`crate::trust_requests::MAX_PENDING_REQUESTS`] is the daemon's own cap).
pub const MAX_TRUST_REQUESTS_SHOWN: usize = 32;

impl TrustRequestList {
    /// The list as a client keeps it: at most [`MAX_TRUST_REQUESTS_SHOWN`]
    /// requests, each label escaped, so a remote or older daemon's list
    /// reaches the screen only through this.
    pub fn sanitized(mut self) -> Self {
        self.requests.truncate(MAX_TRUST_REQUESTS_SHOWN);
        for request in &mut self.requests {
            request.asked_by = crate::untrusted_text::escape_control_and_bidi(&request.asked_by)
                .chars()
                .take(crate::trust_requests::MAX_ASKED_BY_CHARS)
                .collect();
        }
        self
    }
}

/// Capability string for [`AttachRequest::PostMessage`] (PRD #1666): a client
/// hands a deck-generated message — a seed, an orchestrator's role context, the
/// configuration prompt — to the daemon's inbox instead of typing it into the
/// pane. Advertised on every platform: the arm is not `#[cfg]`-gated.
pub const CAP_INBOX: &str = "inbox";

/// Capability string for [`AttachRequest::GenerateConfig`] (PRD #2119): the
/// daemon composes the configuration-generation request for one of its panes —
/// [`crate::config_gen::config_gen_prompt`] for that pane's own working
/// directory — and posts it to the pane's inbox, so every client sends the same
/// request the daemon running the agent would write. Held by
/// [`crate::daemon_client::DaemonClient::generate_config`], which answers
/// `Unsupported` without sending anything to a daemon that does not name it.
/// Advertised on every platform: the arm is not `#[cfg]`-gated.
pub const CAP_GENERATE_CONFIG: &str = "generate-config";

/// Capability string for [`AttachRequest::SubscribeTurnReplies`] (PRD #1497):
/// a stream of one agent's finished-turn replies, for the desktop's voice
/// "reading on". Held by
/// [`crate::daemon_client::DaemonClient::subscribe_turn_replies`], so no call
/// site checks it itself. Advertised on every platform: the dispatch arm is not
/// `#[cfg]`-gated, and the replies come from the hook socket and the Codex
/// rollout tailer, which run on every platform this builds for.
pub const CAP_TURN_REPLIES: &str = "turn-replies";

/// Capability string for [`AttachRequest::HostMetrics`] (PRD #1258): this
/// daemon reports its own host's disk, load and memory. Held by
/// [`crate::daemon_client::DaemonClient::host_metrics`], so no call site checks
/// it itself.
///
/// **Unix only.** Disk is read with `statvfs(3)` and load with `/proc/loadavg`
/// or `getloadavg(3)`, none of which a Windows build has; there the dispatch arm
/// refuses the verb, so advertising it would promise a reading the daemon
/// cannot take. A client against such a daemon shows "not available from this
/// deck", exactly as it does against a daemon that predates the verb.
pub const CAP_HOST_METRICS: &str = "host-metrics";

// PRD #1258: the host-metrics reply's wire shape and the bounds a client holds
// it to. They live with the protocol rather than with the daemon's sampler in
// `crate::host_metrics`, so a client names the reply without reaching into
// the module that reads `/proc` and calls `statvfs` (PRD #819, linkage-check
// rule 12).

/// The role of the filesystem holding the deck's working root.
pub const ROLE_WORKING_ROOT: &str = "working_root";
/// The role of the filesystem holding the working root's parent, where sibling
/// worktrees (`../<repo>-dispatch-*`) land.
pub const ROLE_WORKTREE_PARENT: &str = "worktree_parent";
/// The role of the filesystem holding the e2e harness's temp root.
pub const ROLE_TEMP_ROOT: &str = "temp_root";

/// One watched role's filesystem. Either figure is absent when it could not be
/// read; neither is ever reported as zero in its place.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiskUsage {
    /// One of [`ROLE_WORKING_ROOT`], [`ROLE_WORKTREE_PARENT`],
    /// [`ROLE_TEMP_ROOT`]. A string rather than an enum so a client meeting a
    /// role a newer daemon added still decodes the reply.
    pub role: String,
    /// Bytes available to an unprivileged writer (`f_bavail`), which is what a
    /// build can actually use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    /// How healthy this filesystem's free space is, judged by the daemon
    /// against its own thresholds ([`HealthLevel`]). Absent when either figure
    /// is, and from a daemon that predates health levels.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_health_level"
    )]
    pub level: Option<HealthLevel>,
}

/// How healthy one host reading is (PRD #1258), judged by the **daemon** against
/// the thresholds in its config (`[host_metrics]`, see
/// [`crate::host_metrics::HealthThresholds`]) and served beside the number.
/// Clients colour and label from it and never recompute it, so every client of
/// one deck agrees, and a deck's own thresholds apply to its own host.
///
/// Additive and optional on the wire: a daemon that predates it omits every
/// level, and a client then shows the number with no colour — not as `ok`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HealthLevel {
    Ok,
    Warn,
    Critical,
}

/// A level a client does not recognise — one a newer daemon added — reads as
/// absent, so the reply still decodes and the number shows uncoloured.
fn deserialize_health_level<'de, D>(deserializer: D) -> Result<Option<HealthLevel>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = <Option<serde_json::Value> as serde::Deserialize>::deserialize(deserializer)?;
    Ok(raw.and_then(|value| serde_json::from_value(value).ok()))
}

/// The daemon's answer to `host-metrics`: its own host, as of `sampled_at_ms`.
///
/// Every reading degrades on its own: a field this host cannot read is absent,
/// not zero. Memory is read from `/proc/meminfo` on Linux and from the Mach
/// host statistics on macOS (see [`crate::host_metrics`]).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HostMetrics {
    #[serde(default)]
    pub disks: Vec<DiskUsage>,
    /// [`crate::host_metrics::machine_load_per_cpu`]: the 1-minute load
    /// average over the CPUs this process may use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_per_cpu: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_count: Option<u32>,
    /// Total memory less available memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_used_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_available_bytes: Option<u64>,
    /// The daemon's [`HealthLevel`] for [`Self::load_per_cpu`]; absent when the
    /// load is, and from a daemon that predates health levels.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_health_level"
    )]
    pub load_level: Option<HealthLevel>,
    /// The daemon's [`HealthLevel`] for available memory as a share of the
    /// total (used + available); absent when either figure is.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_health_level"
    )]
    pub memory_level: Option<HealthLevel>,
    /// Wall-clock epoch milliseconds the sample was taken at. Equal across
    /// replies served from one cached sample.
    pub sampled_at_ms: u64,
    /// How old the sample was when this reply was written, in milliseconds.
    pub sample_age_ms: u64,
}

/// The most disk roles a client accepts in one reply. The daemon names three;
/// the headroom lets a newer daemon add roles without an older client refusing
/// the reply, while a hostile or broken one cannot make a client allocate and
/// render an unbounded list (PRD #1258 audit A2).
pub const MAX_DISK_ROLES: usize = 16;

/// The longest role name, in bytes, a client accepts. The daemon's are under
/// twenty; a role is an identifier, not text.
pub const MAX_ROLE_BYTES: usize = 64;

impl HostMetrics {
    /// Whether a reply is within [`MAX_DISK_ROLES`] and [`MAX_ROLE_BYTES`]. The
    /// client refuses one that is not, rather than handing its renderers work
    /// whose size the peer chose.
    pub fn within_reply_bounds(&self) -> bool {
        self.disks.len() <= MAX_DISK_ROLES
            && self.disks.iter().all(|d| d.role.len() <= MAX_ROLE_BYTES)
    }
}

/// Capability string for [`AttachRequest::InboxRetry`] and
/// [`AttachRequest::InboxCancel`] (PRD #1666 §6.4): the user's Retry and
/// Cancel on a deck message an agent card lists. Held by
/// [`crate::daemon_client::DaemonClient::inbox_action`], which withholds both
/// verbs from a daemon that does not advertise it (CLAUDE.md rule 18, second
/// rung), so neither moves [`PROTOCOL_VERSION`]. Advertised on every
/// platform: neither dispatch arm is `#[cfg]`-gated.
pub const CAP_INBOX_ACTIONS: &str = "inbox-actions";

/// PRD #1666 §2: how a Retry or Cancel fared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxActionOutcome {
    /// Applied at the revision the client showed.
    Applied,
    /// Another client acted first, or the message changed since: the card
    /// shows where it stands now.
    Stale,
    /// The message is in a state the verb does not apply to.
    NotApplicable,
    /// It reached the agent after all.
    AlreadySettled,
    /// Retry refused past the attempt budget.
    RetryLimit,
    /// No such message for that agent generation.
    Unknown,
}

/// PRD #1666 §2: the answer to [`AttachRequest::InboxRetry`] and
/// [`AttachRequest::InboxCancel`], on [`AttachResponse::inbox_action`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxActionReply {
    pub outcome: InboxActionOutcome,
    /// The message's revision now, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}

/// Capability string for [`AttachRequest::CloseAgents`] (PRD #1589): close
/// dispatched units, one agent, or one orchestration instance, with the
/// default refusals and the caller authority the `close` verb applies. Held by
/// [`crate::daemon_client::DaemonClient::close_agents`], which refuses to send
/// the request to a daemon that does not advertise it. Advertised on every
/// platform: the dispatch arm is not `#[cfg]`-gated.
pub const CAP_CLOSE_AGENTS: &str = "close-agents";

/// Capability string for [`AttachRequest::Hello`]'s `follow_on` (PRD #1589,
/// review on PR #1681): this daemon serves one more request on a connection
/// whose `Hello` set it. [`crate::daemon_client::DaemonClient::close_agents`]
/// sends its request that way, so the daemon that answers it is the one whose
/// reply advertised [`CAP_CLOSE_AGENTS`]. Advertised on every platform.
pub const CAP_HELLO_FOLLOW_ON: &str = "hello-follow-on";

/// Capability string for the `keep_worktree` field of
/// [`AttachRequest::StopAgent`] and [`AttachRequest::CloseAgents`] (issue
/// #1958): close a dispatched unit, or an orchestration, and leave its worktree
/// on disk whatever its state. Also names the
/// [`AttachResponse::dispatched_worktree`] answer of
/// [`AttachRequest::DispatchWorktreeClosePreview`], which is how a client knows
/// to offer the choice.
///
/// **Every sender withholds the field unless the daemon advertised this.** An
/// older daemon ignores an unknown field
/// (`unknown_fields_are_ignored_so_a_newer_client_degrades_against_an_older_daemon`),
/// so a keep sent to it would be read as a plain stop and REMOVE a clean
/// worktree the user asked to keep. The check lives in the client library
/// ([`crate::daemon_client::DaemonClient::stop_agent_keeping_worktree`],
/// [`crate::daemon_client::DaemonClient::close_agents`]), which refuses hard and
/// sends nothing rather than degrading to a plain close. No
/// [`PROTOCOL_VERSION`] bump. Advertised on every platform: neither handler's
/// keep path is `#[cfg]`-gated.
pub const CAP_KEEP_WORKTREE: &str = "keep-worktree";

/// Capability string for PRD #2374's agent cards:
/// [`AttachRequest::ListAgentCards`], [`AttachRequest::AgentCardCatalog`] and
/// [`AttachRequest::InvokeCardAction`]. Each is withheld by
/// [`crate::daemon_client::DaemonClient`] unless the `Hello` on the same
/// connection named this, so no [`PROTOCOL_VERSION`] bump. Advertised on every
/// platform: none of the three arms is `#[cfg]`-gated.
pub const CAP_AGENT_CARDS: &str = "agent-cards";

/// Capability string for issue #2418's card tree: the optional `parent`,
/// `rollup` and `checked_refs` of each [`crate::agent_cards::AgentCardEntry`]
/// that [`AttachRequest::ListAgentCards`] answers, and the list's order (each
/// card before the cards under it, in spawn order). No new verb and no
/// [`PROTOCOL_VERSION`] bump: the fields are additive and optional, and an
/// older daemon simply sends none. A client draws the tree only when the
/// `Hello` on the list's connection named this
/// ([`crate::daemon_client::DaemonClient::list_agent_cards_tree`]), and
/// otherwise draws every card as a root. Advertised on every platform.
pub const CAP_AGENT_CARDS_TREE: &str = "agent-cards-tree";

/// Capability string for issue #2399's batch card actions:
/// [`AttachRequest::InvokeCardActionBatch`], one request that previews or
/// executes one action on many cards. Withheld by its one sender,
/// [`crate::daemon_client::DaemonClient::invoke_card_action_batch`], unless
/// the `Hello` on the same connection named this, so no [`PROTOCOL_VERSION`]
/// bump: an older daemon is sent nothing, and a client offers no batch
/// against it. Advertised on every platform: the arm is not `#[cfg]`-gated.
pub const CAP_AGENT_CARDS_BATCH: &str = "agent-cards-batch";

/// Capability string for the desktop's card-action editor (issue #2399, PR
/// #2491 scope extension): a request that reads the user catalog's actions
/// with where each came from, and adds, updates, removes, hides or restores
/// one, writing the daemon's own user config. Withheld by its sender unless
/// the `Hello` on the same connection named this, so no [`PROTOCOL_VERSION`]
/// bump: [`AttachRequest::CardCatalogEdit`]. Advertised on every platform: the
/// arm is not `#[cfg]`-gated.
pub const CAP_AGENT_CARDS_CATALOG_EDIT: &str = "agent-cards-catalog-edit";

/// Capability string for [`AttachRequest::AgentOpened`] (issue #2454): a
/// client tells the daemon the user opened an agent's pane, which deals with
/// the `waiting`, `done` or `failed` reason the agent's card report raised.
/// Sent only by [`crate::daemon_client::DaemonClient::agent_opened`], after a
/// `Hello` on the same connection named this, so no [`PROTOCOL_VERSION`]
/// bump: an older daemon is sent nothing, and its cards keep the reason until
/// the agent publishes again, as before. Advertised on every platform: the
/// arm is not `#[cfg]`-gated.
pub const CAP_AGENT_OPENED: &str = "agent-opened";

/// Capability string for PRD #2557's fleet view:
/// [`AttachRequest::ListFleetViews`], [`AttachRequest::RequestFleetView`] and
/// [`AttachRequest::FleetControl`]. Each is withheld by its
/// [`crate::daemon_client::DaemonClient`] method unless the `Hello` on the
/// same connection named this, so no [`PROTOCOL_VERSION`] bump: an older
/// daemon is sent nothing, and a client shows no Fleet mode for it.
/// Advertised on every platform: none of the three arms is `#[cfg]`-gated.
/// The daemon's side is not behind the experimental flag; only the desktop's
/// Fleet segment is (CLAUDE.md rule 9).
pub const CAP_FLEET_VIEW: &str = "fleet-view";

/// Capability string for issue #2616's catalog versions: the daemon reads
/// [`AttachRequest::RequestFleetView`]'s `catalog_version`, names it in the
/// request it sends the dispatcher and validates the dispatcher's next view
/// against it, and [`crate::fleet_view_store::FleetViewSnapshot`] carries
/// the version a stored view was validated against. A client sends the
/// field only to a daemon that advertises this
/// ([`crate::daemon_client::DaemonClient::request_fleet_view`]); an older
/// daemon would ignore it and validate against version 1 anyway, so the
/// gate is about saying only what is heard. Additive: no
/// [`PROTOCOL_VERSION`] bump. Advertised on every platform.
pub const CAP_FLEET_VIEW_CATALOG_VERSIONS: &str = "fleet-view-catalog-versions";

/// Capability string for issue #2616's "Message the dispatcher" field:
/// [`AttachRequest::SendFleetViewMessage`]. Withheld by
/// [`crate::daemon_client::DaemonClient::send_fleet_view_message`] unless
/// the `Hello` on the same connection named this, so no
/// [`PROTOCOL_VERSION`] bump: an older daemon is sent nothing. Advertised on
/// every platform: the arm is not `#[cfg]`-gated.
pub const CAP_FLEET_VIEW_MESSAGE: &str = "fleet-view-message";

/// Capability string for [`AttachRequest::ListOutcomes`] (PRD #1666 part 3,
/// round 5, plan D10): the deck's recovery rows — reports and dispatch results
/// set aside because their recipient was gone. Sent only by
/// [`crate::daemon_client::DaemonClient::list_outcomes`], after a fresh
/// `Hello` on the connection that carries it, so no [`PROTOCOL_VERSION`]
/// bump. Advertised on every platform.
pub const CAP_DECK_OUTCOMES: &str = "deck-outcomes";

/// Capability string for PRD #1790 stage 2's interrupted work verbs:
/// [`AttachRequest::ListInterruptedWork`], [`AttachRequest::ShowInterrupted`],
/// [`AttachRequest::ReclaimInterrupted`] and
/// [`AttachRequest::DismissInterrupted`]. Each is withheld by
/// [`crate::daemon_client::DaemonClient`] unless a fresh `Hello` on the
/// connection that carries it named this, so no [`PROTOCOL_VERSION`] bump.
/// Advertised on every platform: none of the four arms is `#[cfg]`-gated, and
/// reclaim runs Git, which every platform has.
pub const CAP_INTERRUPTED_WORK: &str = "interrupted-work";

/// Capability string for PRD #1790 stage 3's restore verbs:
/// [`AttachRequest::RestoreInterrupted`] and
/// [`AttachRequest::StartOverInterrupted`]. Each is withheld by
/// [`crate::daemon_client::DaemonClient`] unless a fresh `Hello` on the
/// connection that carries it named this and [`CAP_INTERRUPTED_WORK`], so no
/// [`PROTOCOL_VERSION`] bump. Advertised on Unix only: a restore resumes an
/// agent through the launch shim, which has no Windows form. Advertised
/// whatever the experimental flag says: restore is not behind the flag in any
/// client (issue #2494), and nothing in the daemon reads it.
pub const CAP_RESTORE_AGENTS: &str = "restore-agents";

/// Capability string for PRD #1790's automatic restore: after its start the
/// daemon brings back on its own the agents a restart interrupted
/// ([`crate::auto_restore`]), and its [`crate::interrupted_work::InterruptedList`]
/// carries `auto_restore`. A TUI that sees it applies its saved workspace per
/// pane rather than all or nothing, and builds its after-restart notice from
/// the daemon's outcomes. Additive: no [`PROTOCOL_VERSION`] bump. Advertised
/// on Unix only, like [`CAP_RESTORE_AGENTS`].
pub const CAP_AUTO_RESTORE: &str = "auto-restore";

/// Capability string for [`AttachRequest::SendSavedTask`] (PRD #1790
/// decision D4): send an automatically started-over unit its saved task,
/// once. Withheld by [`crate::daemon_client::DaemonClient::send_saved_task`]
/// unless the daemon names it, so no [`PROTOCOL_VERSION`] bump. Unix only.
pub const CAP_SEND_SAVED_TASK: &str = "send-saved-task";

/// Capability string for [`AttachRequest::AddressedMessage`] (issue #1947):
/// message an orchestration's orchestrator, or a folder's one standalone
/// agent, by folder and/or orchestration name. Held by
/// [`crate::daemon_client::DaemonClient::addressed_message`], which refuses to
/// send the request to a daemon that does not advertise it, so no
/// [`PROTOCOL_VERSION`] bump. Advertised on every platform.
pub const CAP_ADDRESSED_MESSAGE: &str = "addressed-message";

/// Capability string for [`AttachRequest::AddressedMessage`]'s address naming
/// one agent, by `name` or `pane` (issue #2053,
/// [`crate::orchestrator_address::MessageAddress`]). Like
/// [`CAP_AUTHORING_KIND`], it names FIELDS on an existing verb: serde drops an
/// unknown key, so a daemon without it would resolve the rest of the address
/// and could message a different agent. Held by
/// [`crate::daemon_client::DaemonClient::addressed_message`], which refuses to
/// send such an address to a daemon that does not advertise it, so no
/// [`PROTOCOL_VERSION`] bump. Advertised on every platform.
pub const CAP_ADDRESSED_MESSAGE_AGENT: &str = "addressed-message-agent";

/// The longest [`FinalReply::text`] the daemon stores or sends, in bytes. A
/// longer reply is cut to its longest valid UTF-8 prefix within the bound
/// ([`clamp_turn_reply`]). Reading speaks a summary of the reply, so the head
/// of a long one is what matters, and a fixed bound keeps one agent's reply
/// from becoming a peer-chosen allocation in every subscriber.
pub const MAX_TURN_REPLY_BYTES: usize = 8192;

/// `text` cut to its longest valid UTF-8 prefix of at most
/// [`MAX_TURN_REPLY_BYTES`] bytes.
pub fn clamp_turn_reply(text: &str) -> &str {
    if text.len() <= MAX_TURN_REPLY_BYTES {
        return text;
    }
    let mut end = MAX_TURN_REPLY_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The final reply of one finished agent turn (PRD #1497), read from the
/// agent's own turn-end data — a Claude Code or Codex `Stop` /
/// `StopFailure` hook's `last_assistant_message`, a Codex rollout's
/// `task_complete`, the deck's OpenCode plugin at `session.idle` — never from
/// terminal output.
///
/// **An empty `text` is the report of a turn that ended with no reply to
/// read** ([`Self::is_empty`]), sent by the same producer and on the same
/// stream as a reply with text would have been, so a turn end is reported
/// whether or not it has text to read (audit A2). The daemon drops a reply as
/// a duplicate only by its [`Self::turn_id`], within the bounds
/// `crate::turn_reply::TurnReplyHub::publish` defines (one recorded turn per
/// agent, for a bounded number of agents), so a client may still see one turn
/// twice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinalReply {
    /// The agent's own id for the turn, when it reports one (Codex does;
    /// Claude Code does not). The daemon uses it to drop the second of two
    /// reports of a turn when both name it, within the bounds
    /// `crate::turn_reply::TurnReplyHub::publish` defines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// The reply, at most [`MAX_TURN_REPLY_BYTES`]; empty when the turn ended
    /// with nothing to read.
    pub text: String,
    /// The turn ended on an error rather than completing.
    #[serde(default)]
    pub failed: bool,
}

impl FinalReply {
    /// Whether the turn ended with no reply to read.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

/// One [`FinalReply`] as the daemon streams it to an
/// [`AttachRequest::SubscribeTurnReplies`] subscriber, as a `KIND_EVENT` frame
/// on that subscription's own connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnReply {
    /// The deck's registry id of the agent whose turn ended.
    pub agent_id: String,
    /// The pane that agent runs in.
    pub pane_id: String,
    /// Increases with every reply the daemon delivers, so successive turns of
    /// one agent carry increasing numbers. Not contiguous per agent.
    pub sequence: u64,
    pub reply: FinalReply,
}

/// The longest [`AttachRequest::FocusGained::client_id`] (and
/// [`AttachRequest::AttachStream::client_id`]) this daemon accepts, in bytes.
///
/// The id is opaque to the daemon and is generated by the client
/// ([`crate::daemon_client::generate_client_id`] produces 34 bytes), so the bound
/// only has to be comfortably above that. It exists because the daemon keeps the
/// value — once per registered viewer and once as the last-focused client — and a
/// peer-chosen string with no bound is a peer-chosen allocation.
pub const MAX_CLIENT_ID_LEN: usize = 64;

/// Whether `client_id` is an acceptable client identity: 1 to
/// [`MAX_CLIENT_ID_LEN`] bytes of ASCII letters, digits, `-` and `_`.
///
/// Narrow on purpose. The daemon stores the value and may log it, and an id with
/// no control bytes, whitespace or separators needs no escaping in a log line or
/// on a terminal. It is **not** authentication — any peer on this socket already holds
/// the daemon user's local-exec authority (see [`AttachRequest::StartAgent`]),
/// and a peer that presents another client's id can claim focus on its behalf.
/// What that buys the peer is a different PTY size.
pub fn is_valid_client_id(client_id: &str) -> bool {
    !client_id.is_empty()
        && client_id.len() <= MAX_CLIENT_ID_LEN
        && client_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The refusal for a `client_id` that fails [`is_valid_client_id`], on either
/// verb that carries one. It does not echo the value: the value is what failed
/// validation, so it is exactly the string that should not reach a log or a
/// terminal unescaped.
fn invalid_client_id_message() -> String {
    format!(
        "invalid client_id: expected 1 to {MAX_CLIENT_ID_LEN} ASCII letters, digits, '-' or '_'"
    )
}

/// The capability set this build advertises on the [`AttachRequest::Hello`]
/// reply, via [`AttachResponse::with_capabilities`].
///
/// **What an entry claims, precisely:** this build's dispatch knows the op and
/// answers it with a defined [`AttachResponse`], rather than failing the frame
/// decode with serde's `unknown variant …`. It does **not** claim that a given
/// call will succeed — a bounded refusal (a rejected path, an over-long task)
/// is a normal answer to a known verb. Strike a verb from this list if this
/// build stops accepting it; do not leave a name here that the dispatch no
/// longer has an arm for.
///
/// **[`CAP_PREPARE_ORCHESTRATION`] (with its legacy spelling
/// [`CAP_PREPARE_WORKFLOW`]) and [`CAP_START_PREPARED_AGENT`] are Unix-only**,
/// which is the one place that distinction bites. A non-Unix build refuses those
/// verbs *unconditionally* with [`PROJECT_ERR_UNSUPPORTED_PLATFORM`] — the
/// publish cannot deliver the owner-only guarantee there, so no preparation can
/// exist and nothing can be started against one — and that is not a bounded
/// refusal of a particular request but the verb being unavailable, which is
/// exactly the "this build stops accepting it" case above. Advertising either
/// anyway would reduce the list to "the frame decodes", and the whole point of
/// PRD #819's capability helper is that a client withholds rather than enables
/// on absence. The two travel together deliberately: they are one feature split
/// across two round trips, and a build offering the second without the first
/// would be advertising a verb that can only ever answer
/// [`PROJECT_ERR_STALE_TOKEN`].
///
/// [`CAP_STOP_DAEMON`] and [`CAP_FOCUS_GAINED`] are on both lists: neither is a
/// project verb, and neither [`AttachRequest::StopDaemon`]'s dispatch arm nor
/// [`AttachRequest::FocusGained`]'s is `#[cfg]`-gated, so both are answered on
/// every platform this builds for. PRD #1223's [`CAP_LIST_DIRECTORIES`],
/// [`CAP_NEW_AGENT_OPTIONS`] and [`CAP_AUTHORING_KIND`] are on both lists for the
/// same reason: none of their dispatch arms is `#[cfg]`-gated — and so is issue
/// #1240's [`CAP_LIST_DIRECTORIES_OPTIONS`], a field of the first, and issue
/// #1540's [`CAP_LAST_COMMAND`].
/// [`CAP_PREPARED_ROLE_COMMAND`] is on the Unix list only, beside
/// [`CAP_START_PREPARED_AGENT`] — it names a field of that verb — and so is
/// issue #1233's [`CAP_PREPARE_DEADLINE`], which qualifies
/// [`CAP_PREPARE_ORCHESTRATION`]. Issue #1445's
/// [`CAP_RECORD_ORCHESTRATOR_CONTEXT`] is on both lists: its dispatch arm is
/// not `#[cfg]`-gated, and neither is issue #1555's
/// [`CAP_SUBSCRIBE_EVENTS_WITH_SNAPSHOT`] nor PRD #1497's [`CAP_TURN_REPLIES`].
/// PRD #1487's [`CAP_RESTART_DAEMON`] is on both lists: its dispatch arm is
/// not `#[cfg]`-gated either, and neither is issue #824's
/// [`CAP_PROJECT_ROLE_COMMANDS`]. PRD #1258's [`CAP_HOST_METRICS`] is on the Unix
/// list only: its dispatch arm refuses the verb elsewhere.
#[cfg(unix)]
pub const DAEMON_CAPABILITIES: &[&str] = &[
    CAP_LIST_PROJECTS,
    CAP_RESOLVE_PROJECT,
    CAP_PREPARE_ORCHESTRATION,
    CAP_PREPARE_WORKFLOW,
    CAP_START_PREPARED_AGENT,
    CAP_STOP_DAEMON,
    CAP_FOCUS_GAINED,
    CAP_LIST_DIRECTORIES,
    CAP_NEW_AGENT_OPTIONS,
    CAP_AUTHORING_KIND,
    CAP_PREPARED_ROLE_COMMAND,
    CAP_LIST_DIRECTORIES_OPTIONS,
    CAP_PREPARE_DEADLINE,
    CAP_LAST_COMMAND,
    CAP_ANSWER_QUESTION,
    CAP_ANSWER_SETTLEMENT,
    CAP_RECORD_ORCHESTRATOR_CONTEXT,
    CAP_SUBSCRIBE_EVENTS_WITH_SNAPSHOT,
    CAP_RESTART_DAEMON,
    CAP_TURN_REPLIES,
    CAP_INBOX,
    CAP_INBOX_ACTIONS,
    CAP_GENERATE_CONFIG,
    CAP_HOST_METRICS,
    CAP_CLOSE_AGENTS,
    CAP_HELLO_FOLLOW_ON,
    CAP_DECK_OUTCOMES,
    CAP_ADDRESSED_MESSAGE,
    CAP_ADDRESSED_MESSAGE_AGENT,
    CAP_KEEP_WORKTREE,
    CAP_PROJECT_TRUST,
    CAP_TRUST_REQUESTS,
    CAP_PROJECT_ROLE_COMMANDS,
    CAP_AGENT_CARDS,
    CAP_AGENT_CARDS_TREE,
    CAP_AGENT_CARDS_BATCH,
    CAP_AGENT_CARDS_CATALOG_EDIT,
    CAP_INTERRUPTED_WORK,
    CAP_RESTORE_AGENTS,
    CAP_AUTO_RESTORE,
    CAP_SEND_SAVED_TASK,
    CAP_REARM_ORCHESTRATOR,
    CAP_AGENT_OPENED,
    CAP_FLEET_VIEW,
    CAP_FLEET_VIEW_CATALOG_VERSIONS,
    CAP_FLEET_VIEW_MESSAGE,
];
#[cfg(not(unix))]
pub const DAEMON_CAPABILITIES: &[&str] = &[
    CAP_LIST_PROJECTS,
    CAP_RESOLVE_PROJECT,
    CAP_STOP_DAEMON,
    CAP_FOCUS_GAINED,
    CAP_LIST_DIRECTORIES,
    CAP_NEW_AGENT_OPTIONS,
    CAP_AUTHORING_KIND,
    CAP_LIST_DIRECTORIES_OPTIONS,
    CAP_LAST_COMMAND,
    CAP_ANSWER_QUESTION,
    CAP_ANSWER_SETTLEMENT,
    CAP_RECORD_ORCHESTRATOR_CONTEXT,
    CAP_SUBSCRIBE_EVENTS_WITH_SNAPSHOT,
    CAP_RESTART_DAEMON,
    CAP_TURN_REPLIES,
    CAP_INBOX,
    CAP_INBOX_ACTIONS,
    CAP_GENERATE_CONFIG,
    CAP_CLOSE_AGENTS,
    CAP_HELLO_FOLLOW_ON,
    CAP_DECK_OUTCOMES,
    CAP_ADDRESSED_MESSAGE,
    CAP_ADDRESSED_MESSAGE_AGENT,
    CAP_KEEP_WORKTREE,
    CAP_PROJECT_TRUST,
    CAP_TRUST_REQUESTS,
    CAP_PROJECT_ROLE_COMMANDS,
    CAP_AGENT_CARDS,
    CAP_AGENT_CARDS_TREE,
    CAP_AGENT_CARDS_BATCH,
    CAP_AGENT_CARDS_CATALOG_EDIT,
    CAP_INTERRUPTED_WORK,
    CAP_REARM_ORCHESTRATOR,
    CAP_AGENT_OPENED,
    CAP_FLEET_VIEW,
    CAP_FLEET_VIEW_CATALOG_VERSIONS,
    CAP_FLEET_VIEW_MESSAGE,
];

// ---------------------------------------------------------------------------
// Issue #801: the declared contract breaks, and how two builds compare them.
// ---------------------------------------------------------------------------

/// The TUI↔daemon **contract breaks this build declares**, appended to by the
/// commit that makes each one.
///
/// # The question this answers, and the two it does not
///
/// Compatibility here has three layers and they are not the same question
/// (issue #801):
///
/// | question | mechanism |
/// |---|---|
/// | can we decode each other's frames at all? | [`PROTOCOL_VERSION`] — a hard floor, never bypassable |
/// | may I use *this* verb? | [`DAEMON_CAPABILITIES`] on the `Hello` reply — per-feature, degrades |
/// | do we agree what the fields MEAN? | **this list** |
///
/// The third is the one nothing could see before. `docs/develop/versioning.md`
/// is explicit that a **semantic break behind a stable wire** — a field whose
/// meaning changes, a role-map value type that shifts — is real, deliberately
/// does **not** bump [`PROTOCOL_VERSION`], and cannot be derived from the
/// source. At least six of the sixteen `.breaking.md` fragments in this repo's
/// history are that shape — #140, #243, #608, #617, #702 and #704 each say
/// `PROTOCOL_VERSION` unchanged in their own text — so it is routine rather than
/// a corner case.
///
/// # Why a list in the contract's own source, rather than the version
///
/// The desktop used to classify a daemon by comparing `git describe` build
/// stamps, then by comparing the release digits it could read off them. Both
/// read a **tag**, and a tag is applied by the release workflow *after* the
/// content lands — so a branch cut between a release's content and its tag
/// describes as the PREVIOUS release while being functionally the new one.
/// Measured, on issue #801: a branch whose `git diff v0.39.0 HEAD -- src/` was
/// **empty** was reported `build mismatch: desktop is 0.38.0-gfa02054-dirty,
/// daemon is 0.39.0-g1ea0fe7` and refused. Two identical trees, classified
/// incompatible, because the check measured where a tag sits in the commit
/// graph.
///
/// This list cannot do that: it is content in the contract's own source file,
/// compiled into both binaries, and it moves in the commit that moves the
/// contract. Two builds of the same tree always agree on it whatever any tag
/// says, and — once both are new enough to carry the list at all — two builds
/// that a declared break separates disagree on it however close their tags are.
/// [`ContractComparison::Undeclared`] is the arm for the builds that predate it,
/// and states what that costs.
///
/// **And nothing is lost by retiring the release-digit comparison**, which is
/// worth stating rather than hoping: by this project's own bump policy only a
/// *declared* break bumps the minor while `0.x` (`docs/develop/versioning.md`),
/// so the digits could only ever refuse on a break somebody had already
/// declared — exactly what is listed here, minus the tag-timing error, and
/// minus the blind spot that a break declared on an *unreleased* branch has no
/// digit to move yet.
///
/// # The rule for adding one
///
/// **One entry per `changelog.d/<issue>.breaking.md` fragment**, spelled
/// `<issue>-<kebab-slug>`, appended in the same commit as the fragment. The
/// `breaking` changelog type already *is* this project's declaration that a
/// change is a cross-process contract break, so the correspondence is
/// definitional rather than a second judgement call — and
/// `xtask/linkage-check`'s `contract_breaks` rule fails the build when a
/// fragment in the tree has no entry here.
///
/// **Append only. Never edit or remove an entry**, including when
/// [`PROTOCOL_VERSION`] bumps past it: a stale entry costs one string on both
/// sides of a comparison that then agree about it, while a removed one silently
/// re-marries two builds a break separates.
///
/// # Why the seed is what it is
///
/// Only breaks declared at the **current** [`PROTOCOL_VERSION`] can ever be the
/// deciding difference — the desktop compares protocol versions first and
/// returns on a difference, and it is the only caller that refuses — so this
/// starts at protocol 9 rather than backfilling all sixteen fragments in the
/// repo's history, which would be decoration a reader has to see through.
/// PRD #882 and PRD #819 are not listed for the same reason: they *are* the
/// 8 → 9 bump, so the floor already separates every build on either side of
/// them. Issue #617 is listed because it is the one declared break that landed
/// **at** 9 without moving it, which is precisely the case nothing else sees.
pub const CONTRACT_BREAKS: &[&str] = &[
    // `ed4e24f7`, after PRD #882 took PROTOCOL_VERSION to 9. Automatic pane
    // writes and seed pulls are now bound to the agent they were meant for and
    // refuse rather than land somewhere else. Nothing on the wire moved; what
    // moved is who gets refused, which is a semantic break by
    // `docs/develop/versioning.md`'s definition.
    "617-pane-write-agent-binding",
    // Issue #1049, the 9 -> 10 bump: the attach protocol gains `stop-daemon`,
    // the first wire verb that stops a deck, so a daemon speaking 9 fails the
    // frame decode on a variant it does not have.
    //
    // Listed even though PROTOCOL_VERSION already separates every build on
    // either side of it, which is NOT the treatment PRD #882 and PRD #819 get
    // above. The difference is the fragment: `changelog.d/1049.breaking.md`
    // exists, and the `contract_breaks` rule is one-directional -- it fails on
    // a fragment with no entry and says nothing about an entry with no
    // fragment. An entry the version floor makes redundant costs nothing, since
    // two builds that differ on it already differ on PROTOCOL_VERSION and the
    // refusal is the same one either way; suppressing it would instead mean
    // teaching the rule which breaks moved the version, which it cannot see
    // from the tree.
    "1049-stop-daemon-verb",
    // Issue #1077, which landed at 10 without moving it -- the same shape as
    // #617 above, and the case this list exists for. Hook-socket messages must
    // now present the per-spawn capability token their pane was issued, and the
    // daemon refuses one that arrives without it or carries a token issued for
    // a different pane. `token` is an optional field, so nothing on the wire
    // moved and an older daemon ignores it; what moved is which messages a
    // NEWER daemon refuses, which a version number cannot express.
    "1077-hook-capability-token",
    // PRD #1105, at 10 without moving it. The daemon used to size each agent's
    // terminal to the SMALLEST rows and columns among its attached clients, so a
    // client was never handed a grid larger than the pane it had reported. It now
    // sizes to whichever client last claimed focus, and hands that size to every
    // other client showing the same agent -- which cuts a smaller pane off at the
    // right and bottom.
    //
    // Nothing on the wire moved: the client identity a current client adds to its
    // attach is an optional field an older daemon ignores, and the focus request
    // is sent only to a daemon that advertises the capability. What changed is
    // what the size in an unchanged answer MEANS, which is the definition of a
    // semantic break and precisely what a version number cannot express.
    "1105-focused-client-terminal-size",
    // Issue #580, at 10 without moving it. A `delegate` to a worker that still
    // owes a `work-done` for an earlier delegation used to be dispatched; a newer
    // daemon refuses it unless the caller passes `supersede`. Everything that
    // moved on the wire is an optional hook-socket field an older build ignores
    // (`DelegateSignal::supersede`, `DelegateResponse::busy` / `superseded`), and
    // the hook socket is not what PROTOCOL_VERSION versions anyway. What changed
    // is which delegates are refused, which a version number cannot express.
    "580-delegate-refuses-busy-worker",
    // Issue #555, at 10 without moving it -- the #580 shape. An orchestration
    // `StartAgent` whose resolved run title is already held by a different, live
    // orchestration in the same directory used to be accepted; a newer daemon
    // refuses it with `START_ERR_ORCHESTRATION_TITLE_IN_USE` before the registry
    // insert. The request and the refusal channel are both unchanged on the
    // wire. What changed is which starts are refused, which a version number
    // cannot express.
    "555-orchestration-title-uniqueness",
    // Issue #708, at 10 without moving it -- #702's shape, applied to its two
    // siblings. The daemon's "worker exited without work-done" and "worker never
    // came up" reports into an orchestrator's pane used to be written with an LF
    // and left unsubmitted; a newer daemon SUBMITS them as turns. Nothing on the
    // wire moved: the change is what an existing delivery MEANS -- inert text
    // becomes model input -- and it takes effect when the daemon starts on the
    // new build, which is exactly the older-daemon pairing this list exists to
    // name.
    "708-worker-failure-reports-submitted",
    // Issue #1233, at 10 without moving it -- the #555/#580 shape. A
    // `PrepareOrchestration` naming an orchestration the project declares more
    // than once, with roles each time, used to prepare the FIRST declaration; a
    // newer daemon refuses it with `PROJECT_ERR_AMBIGUOUS_ORCHESTRATION` before
    // publishing anything or issuing a token. The request and the refusal
    // channel are unchanged on the wire. What changed is which preparations are
    // refused, which a version number cannot express.
    "1233-prepare-refuses-ambiguous-orchestration",
    // Issue #1337, at 10 without moving it -- #708's shape, applied to the
    // sibling #708 missed. The daemon's "respawn failed" report into an
    // orchestrator's pane, for a `clear = true` respawn that could not start a
    // replacement at all, used to be written with an LF and left unsubmitted; a
    // newer daemon SUBMITS it as a turn, and it no longer interpolates the
    // config-supplied role name. Nothing on the wire moved: the change is what an
    // existing delivery MEANS -- inert text becomes model input -- and it takes
    // effect when the daemon starts on the new build.
    "1337-respawn-failure-report-submitted",
    // Issue #505, at 10 without moving it -- #1337's shape: the text of an
    // existing delivery changed, nothing on the wire did. The daemon's label on
    // an unsolicited `work-done` told the orchestrator "you have no outstanding
    // delegation to that worker" and "You did not commission this work - the
    // worker was most likely tasked directly by a person", which was false
    // whenever the commission ledger lost a real delegation (an abandoned pane
    // close sweeps it). A newer daemon says only that the deck has no delegation
    // to that worker on record, and that it cannot tell who tasked it -- so an
    // orchestrator instruction or script matching the old words stops matching.
    // It takes effect when the daemon starts on the new build.
    "505-unsolicited-work-done-label-reworded",
    // Issue #1396, at 10 without moving it -- the #555 shape. A `StartAgent`
    // whose `cwd` is not a directory used to start the agent in `$HOME`
    // (portable-pty's silent fallback) while recording the requested path; a
    // newer daemon refuses it with `START_ERR_CWD_NOT_A_DIRECTORY` before the PTY
    // opens. Every other spawn path shares the refusal, so a respawn or
    // `pane restart` into a deleted directory is refused too, and a pane a
    // prepared start created is respawned only into the directory object that
    // start verified. The request and the refusal channel are unchanged on the
    // wire. What changed is which starts are refused.
    "1396-start-refuses-non-directory-cwd",
    // Issue #1396, at 10 without moving it -- the #580 shape, on the hook
    // socket. `dispatch --orchestration <name>` (and a schedule's
    // `shape = "orchestration:<name>"`) naming an orchestration the repo declares
    // more than once, with roles each time, used to start the FIRST declaration;
    // a newer daemon refuses it with `PROJECT_ERR_AMBIGUOUS_ORCHESTRATION`, as
    // `PrepareOrchestration` has since #1233. The `DispatchSignal` and its reply
    // are unchanged on the wire. What changed is which dispatches are refused.
    "1396-dispatch-refuses-ambiguous-orchestration",
    // Issue #318, at 10 without moving it -- #1077's shape, extended from the
    // `DaemonMessage` verbs to raw hook events. A status event naming a pane the
    // daemon issued a hook capability token for must now present that token;
    // a newer daemon refuses one that arrives without it, or with a token
    // issued for another pane or agent, before it reaches any card or any
    // attached client. `token` is an optional key an older daemon ignores, and
    // the hook socket is not what PROTOCOL_VERSION versions. What changed is
    // which events a NEWER daemon refuses, which a version number cannot
    // express.
    "318-hook-event-capability-token",
    // Issue #463, at 10 without moving it -- the #555 shape. An orchestration
    // `StartAgent` (or `StartPreparedAgent`) whose membership carries no per-tab
    // `orchestration_id` used to be served, its pane routed on the legacy
    // `(name, orchestration_cwd)` identity; a newer daemon refuses it with
    // `START_ERR_ORCHESTRATION_ID_REQUIRED` before anything spawns. Only a client
    // older than v0.35.0 sends that shape, and those are no longer supported.
    // `orchestration_id` stays optional on the wire. What changed is which
    // starts are refused, which a version number cannot express.
    "463-orchestration-start-requires-instance-token",
    // PRD #1666, the 10 -> 11 bump. Messages to agents -- a delegate's task, a
    // work-done report, a dispatch's result, the deck's notices, a seed -- are
    // posted to the recipient's inbox instead of typed into its pane: the
    // agent's own component fetches and acknowledges them, and an agent with
    // none armed gets one fixed doorbell line. The hook socket is unversioned
    // and its messages keep their shape; what moved is what they mean -- an
    // `ack` names an inbox message id (the typed delivery's `d-` ids retire
    // with it, later in the same PRD), and an agent whose hooks, plugin or
    // extension predate the inbox gets the doorbell instead of the typed task. Listed beside the bump for #1049's
    // reason: `changelog.d/1666.breaking.md` exists.
    "1666-inbox-replaces-typed-delivery",
    // PRD #1666 part 2, beside the 11 -> 12 bump. Claude Code's once-waiter
    // and prompt hook become one-shot receivers on receipts: each block is
    // handed over on an attempt the deck issued, the waiter's block is
    // committed by the exact attempt a later prompt carries, a hook's by
    // writing it whole, and a lost one repeats marked or turns uncertain
    // instead of being re-sent after the ack-wait. The receiver floor refuses
    // an older hook (`hooks_too_old`), and a newer hook asks the daemon first
    // and takes nothing from one that does not serve receipts. An older
    // prompt hook beside a newer waiter still settles by the broad `ack <id>`,
    // an accepted downgrade. A new entry rather than the one above, because
    // both builds already carry that one.
    "1666-claude-one-shot-receipts",
    // PRD #1666 part 2. An explicit `ack <id>` used to settle the message's
    // newest attempt; it now settles the newest attempt that may have reached
    // the agent, and is refused (`unknown`) when every attempt is positively
    // not handed. Same request, same reply type; what moved is which acks
    // settle, for OpenCode and Pi as well as Claude Code.
    "1666-explicit-ack-requires-handed-attempt",
    // PRD #1666 part 3 (R-1), at 12 without moving it. The inbox verbs used to
    // admit only a process the deck could trace to the pane's agent through
    // the process table, so Claude Code's background session host -- which
    // runs a conversation outside the tree the deck recorded, with the pane's
    // environment -- was refused `inbox_not_agent_process` and its mail
    // queued for good. Membership is now the pane's current capability plus
    // the deck's own OS user; generation identity and the capability's
    // token -> spawn -> pane binding are unchanged, and so are the receiver
    // checks but one: under required evidence a receiver whose place above or
    // below the agent cannot be read (an unreadable parent, or a walk that
    // runs out of steps) is now refused `inbox_peer_unidentified` rather than
    // admitted (part 3, round 2). Same requests, same replies; what moved is
    // who is admitted, and the refusal codes
    // (`inbox_other_user`, `inbox_peer_unidentified`,
    // `inbox_component_not_caller`, `inbox_receiver_above_agent`,
    // `inbox_nested_agent`) that name the cause.
    // `changelog.d/1666-pane-capability.breaking.md` is its fragment.
    "1666-pane-capability-inbox-admission",
    // PRD #1666 part 3 (H4), at 12 without moving it. Codex's prompt and Stop
    // hooks and a model-run `dot-agent-deck inbox fetch` (Codex with its hooks
    // off or untrusted, Devin, any other agent) become one-shot receipt
    // receivers, as Claude Code's hooks did in part 2: each fetches on
    // `inbox_receipt_fetch` (the CLI's refusal there is lifted), commits by
    // writing its output whole, and no longer acknowledges by id, so a lost
    // hand-over repeats marked or turns uncertain instead of being re-sent
    // after the ack-wait. Each asks `inbox_receipts` first and goes on only
    // when that answer names it in the additive `one_shot_senders`: a daemon
    // answering `one_shot_receipts` 1 alone (part 2's) is handed nothing by
    // them, with no legacy fallback. Additive request fields
    // (`component`, `max_json_bytes`) and an unchanged attach wire; what moved
    // is who takes mail on receipts and what settles it.
    // `changelog.d/1666-remaining-inbox.breaking.md` is its fragment.
    "1666-remaining-inbox-one-shot-receipts",
    // PRD #1666 part 3 (H5), at 12 without moving it. The legacy delivery
    // policy is withdrawn: a plain `inbox_fetch` with no stream bound takes
    // nothing whatever it asks, `ack` included (`cli_too_old`, or for an
    // agent's hook the one-shot floor's `hooks_too_old`); a once `inbox_wait`
    // from Codex's, Devin's or an unknown component is refused `unsupported`;
    // `get_seed` hands nothing over and answers no seed with the additive
    // `refused: get_seed_removed`; and an `ack` of a message the deck never
    // handed out answers `unknown` and changes nothing, where an older daemon
    // acknowledged the queued copy. The attach wire, `ListInbox`'s nested
    // vocabulary (the legacy `ack_how` spellings included) and the
    // stream-bound fetch are unchanged; what moved is who may take mail.
    // `changelog.d/1666-legacy-inbox.breaking.md` is its fragment.
    "1666-legacy-inbox-delivery-withdrawal",
    // PRD #1666 part 3, round 5, at 12 without moving it. A worker's
    // `work-done` completes the task it names (`work_done_task`, sent only
    // after `hook_capabilities` confirms version 1 on the same connection); a
    // legacy `work_done` without `done` is a note that completes no task, and
    // a terminal report (`done`) requires attestation. Reports are retained
    // before they are acknowledged and go to a recovery row when their
    // recipient is gone; `InboxNotice` / `MessageSummary` carry report
    // provenance (an additive optional field); a unit that ends without a
    // report produces a `dispatch ended` outcome, and a terminal report from a
    // unit that already ended is refused (`task_closed`); a worker's exit
    // notice names the task ids it is about; `destination: none` only for the
    // orchestrator of a directly started orchestration (pinned at the spawn),
    // `report_pending` for a generation a publication covers; a failed respawn
    // of a unit's terminal ends the unit; a report from a forgotten or
    // replaced generation is refused (`unknown_task`, `task_closed`); an
    // attested note from a pane now in another orchestration is refused
    // (`not_a_worker`); a daemon whose report state was torn by an internal
    // panic refuses reports (`deck_unavailable`); a `dispatch` is refused
    // before anything starts when its result could not be kept; and
    // `delegate --supersede` ends the task it replaces, debt included. Nothing
    // on the attach wire moved shape: `ListOutcomes` is a new request every
    // sender withholds until the daemon advertises `CAP_DECK_OUTCOMES`.
    // `changelog.d/1666-task-scoped-completion.breaking.md` is its fragment.
    "1666-task-scoped-completion-and-recovery",
    // Issue #2260, without moving `PROTOCOL_VERSION`. A dispatched unit's
    // terminal `work-done` whose body differs from the report it already
    // sent was answered `already_accepted` with `differs` (or, on the legacy
    // `work_done` verb, refused `report_differs`) and delivered nothing. It is
    // now accepted and delivered to the dispatcher as a numbered update beside
    // the first report, up to `MAX_REPORT_UPDATES`, and refused
    // `report_updates_exhausted` after that. The reply gains the additive
    // optional `update` field; what moved is that the same request is now
    // delivered where an older daemon refused it.
    // `changelog.d/2260.breaking.md` is its fragment.
    "2260-work-done-report-updates",
    // PRD #1885, at 12 without moving it -- the #1233/#555 shape. A daemon
    // now refuses to run an orchestration whose project config (each role's
    // command, prompt text and description, as resolved) is not approved as it
    // now reads: `PrepareOrchestration` with `PROJECT_ERR_NOT_APPROVED`, the
    // prepared start's re-read, `delegate` (every delegate, since it hands the
    // worker the role's current prompt text), `pane restart`, `pane spawn`,
    // `dispatch`, and a scheduled fire or Run now. Every one of
    // those requests, and its refusal channel, is unchanged on the wire, and
    // the requests that read and grant an approval are capability-gated
    // (`CAP_PROJECT_TRUST`). What changed is which requests are refused, which
    // a version number cannot express: an older client against a newer daemon
    // meets refusals it cannot resolve in-app, and the refusal names the
    // `dot-agent-deck trust approve` command that does.
    // `changelog.d/1885.breaking.md` is its fragment.
    "1885-unapproved-project-config-refused",
    // Issue #1395, at 12 without moving it -- the #1233/#555 shape. A daemon
    // no longer refreshes the fixed `.dot-agent-deck/orchestrator-context.md`
    // after a preparation or a spawn (issue #1233's compatibility mirror), and
    // its coordination sweep removes a copy an older deck left. Nothing on the
    // wire moved; what moved is a file a client or a role command could read:
    // a pre-#1233 TUI's compaction re-arm of a hydrated tab finds no brief, or
    // a stale one, where an older daemon kept the latest.
    // `changelog.d/1395.breaking.md` is its fragment.
    "1395-fixed-path-context-mirror-retired",
    // Issue #2485 (the update limit raised from 3 to 20, with a looping note
    // from the fourth update on) is deliberately NOT listed, although it has
    // the #2260 shape. The maintainer reclassified it on 2026-11-25, before any
    // release carried an entry for it: neither pairing misbehaves. An older
    // daemon keeps refusing the fourth update, as the unit it started was told,
    // and an older client receives updates with an extra sentence. Listing it
    // would only make the desktop refuse every mixed-version connection. Its
    // fragment is `changelog.d/2485.feature.md`.
];

/// What comparing this build's [`CONTRACT_BREAKS`] against a peer's found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractComparison {
    /// The peer advertised no list at all, so there is nothing to compare.
    ///
    /// **Read as "connect", not as "refuse" — and that reading is an ASSUMPTION
    /// about a population, not a deduction.** Stated that way deliberately: this
    /// list does not ship empty, so "a build that omits the field is at this
    /// build's contract by construction" would be false, and the paragraph below
    /// would contradict it.
    ///
    /// What actually holds is narrower and is about *which* builds can reach
    /// this arm. A reply without the field comes from a build that predates the
    /// field, and [`PROTOCOL_VERSION`] has to match for the comparison to be
    /// reached at all — so the peer is a protocol-9 build older than this
    /// commit. **Every released build in that set carries #617** (`v0.40.0`
    /// onward contains `ed4e24f7`; `v0.39.4` is protocol 8 and never reaches
    /// here), so it is at this build's declared contract and merely cannot say
    /// so. Refusing the set would refuse every released daemon up to and
    /// including `v0.40.2` for staying silent, which is the false-positive class
    /// issue #801 exists to remove rather than relocate.
    ///
    /// **The residual, stated rather than implied:** an UNRELEASED protocol-9
    /// build from the window between PRD #882's bump and #617 genuinely predates
    /// a declared break, is not at this build's contract, and is connected
    /// anyway. That window is 73 minutes wide (`6932ae2a` to `ed4e24f7`, both
    /// 2026-09-10), so reaching it means running a dev build from that hour.
    /// [`PROTOCOL_VERSION`] still gates the connection, and the operator still
    /// has both build stamps in front of them.
    ///
    /// The assumption shrinks on its own: every build made from this commit
    /// onward declares, so the population that can land here is fixed and
    /// ageing rather than growing.
    Undeclared,
    /// Both builds declared a list and the two agree.
    Agreed,
    /// Both builds declared a list and the two differ, so a break somebody
    /// declared sits between them.
    Diverged {
        /// Declared here and not by the peer: the peer is older across those
        /// breaks.
        peer_lacks: Vec<String>,
        /// Declared by the peer and not here: this build is older across those
        /// breaks.
        this_build_lacks: Vec<String>,
    },
}

/// Compare a peer's declared contract breaks against this build's.
///
/// Set comparison rather than a count or an ordering, because a break is not a
/// scalar: two branches can each carry one the other does not, and naming which
/// is what lets a message say something an operator can act on.
///
/// Lives here rather than in the desktop so the one client that refuses today
/// and any that refuses later read the same implementation. A set comparison
/// is worth sharing where [`PROTOCOL_VERSION`]'s one equality, written at each
/// of its two refusal sites (issue #405), is not.
pub fn compare_contract_breaks(peer: Option<&[String]>) -> ContractComparison {
    let Some(peer) = peer else {
        return ContractComparison::Undeclared;
    };
    let peer: std::collections::BTreeSet<&str> = peer.iter().map(String::as_str).collect();
    let mine: std::collections::BTreeSet<&str> = CONTRACT_BREAKS.iter().copied().collect();
    let peer_lacks: Vec<String> = mine.difference(&peer).map(|s| (*s).to_string()).collect();
    let this_build_lacks: Vec<String> = peer.difference(&mine).map(|s| (*s).to_string()).collect();
    if peer_lacks.is_empty() && this_build_lacks.is_empty() {
        ContractComparison::Agreed
    } else {
        ContractComparison::Diverged {
            peer_lacks,
            this_build_lacks,
        }
    }
}

/// PRD #819 M2: the project verbs' refusal carries a stable machine-readable
/// code as the first token of [`AttachResponse::error`], followed by `": "` and
/// a generic human sentence.
///
/// The codes exist because the alternative is matching prose, and because the
/// text after them is deliberately uninformative: an arbitrary caller-selected
/// path gets a bounded refusal that names no path, no parser source line and no
/// raw OS error. [`crate::project_config::ProjectConfigError`]'s `Display`
/// renders the offending TOML line verbatim, so returning it for a pasted path
/// would disclose file *content*, not merely existence. Detail is reserved for
/// a path already in the daemon's known set — see the PRD's disclosure split —
/// and that half arrives with M3.
pub const PROJECT_ERR_INVALID_PATH: &str = "invalid-path";

/// The `task` on [`AttachRequest::PrepareOrchestration`] exceeded
/// [`crate::bounded_read::MAX_TASK_BYTES`], or carried a NUL. See
/// [`PROJECT_ERR_INVALID_PATH`] for the code convention.
pub const PROJECT_ERR_TASK_REJECTED: &str = "task-rejected";

/// The verb parsed and its arguments were accepted, but this build has no
/// implementation behind it yet (PRD #819 M2 landed the wire contract; M3 and
/// M4 land the behaviour).
///
/// It is a distinct code rather than a generic failure because the two are not
/// the same thing to a caller, and it is an error rather than `ok: true` with
/// an empty payload for the same reason: a client — or a test — cannot tell an
/// empty answer apart from a real one. A panic was the other option and is
/// worse; `handle_connection` serves other clients.
///
/// **No arm of this build's dispatch returns it any more.** M3 landed
/// `list-projects` and `resolve-project`, M4 landed `prepare-workflow`, and the
/// helper that produced this refusal went with the last of them. The constant
/// stays because it is the thing the behaviour tests assert an answer is *not*:
/// a refusal that comes from resolving a project and a refusal that comes from
/// there being no implementation are indistinguishable to a caller that cannot
/// name the difference, and that is exactly how an implementation gets quietly
/// reverted. Keep it, and give it back to any verb this file grows a stub for.
pub const PROJECT_ERR_UNIMPLEMENTED: &str = "unimplemented";

/// PRD #819 M4: the caller's [`AttachRequest::PrepareOrchestration::config_revision`]
/// does not match the config the daemon just read.
///
/// The client resolved against one snapshot and is asking to launch against
/// another. Refusing is what closes the TOCTOU window between the picker, the
/// write and the spawn; the remedy is to resolve again, which is what the
/// sentence says.
pub const PROJECT_ERR_STALE_REVISION: &str = "stale-revision";

/// PRD #819 M4: the project resolved, but defines no role-bearing orchestration
/// under the requested name.
///
/// A separate code from [`PROJECT_ERR_UNRESOLVED`] because it is a different
/// fact and a different remedy — the project is fine and the *name* is wrong —
/// and because it is only reachable once the path has already resolved, so it
/// discloses nothing that refusal was protecting. The sentence still names no
/// available orchestration: that is config content for a path the caller may
/// merely have pasted.
pub const PROJECT_ERR_NO_ORCHESTRATION: &str = "no-such-orchestration";

/// Issue #1233: the project resolved, but defines **more than one**
/// role-bearing orchestration under the requested name, so there is no single
/// one to prepare.
///
/// A daemon before #1233 prepared the first declaration instead, which is why
/// this is declared as a contract break (`1233-prepare-refuses-ambiguous-orchestration`
/// in [`CONTRACT_BREAKS`]): a request an older daemon accepted is now refused.
/// It is refused before anything is published or any token issued, and a
/// roleless duplicate does not count
/// ([`crate::project_resolve::find_orchestration`]). Checked after
/// [`PROJECT_ERR_STALE_REVISION`], so a caller holding a stale revision is told
/// to resolve again first.
pub const PROJECT_ERR_AMBIGUOUS_ORCHESTRATION: &str = "ambiguous-orchestration";

/// PRD #1885: the project resolved and defines the orchestration, but its
/// commands and prompts are not approved — never, or not as they now read — so
/// nothing was published and no token issued.
///
/// A client that advertises nothing new still shows the sentence after the
/// code, which names the orchestration, the project and the
/// `dot-agent-deck trust approve` command that approves it. A client that
/// recognises the code asks the user instead, through
/// [`AttachRequest::ProjectTrustState`] and [`AttachRequest::ApproveProjectTrust`]
/// (withheld unless the daemon advertises [`CAP_PROJECT_TRUST`]), and prepares
/// again once approved. Refused after [`PROJECT_ERR_STALE_REVISION`] and
/// [`PROJECT_ERR_AMBIGUOUS_ORCHESTRATION`], before anything is written.
pub const PROJECT_ERR_NOT_APPROVED: &str = "not-approved";

/// PRD #1885: an [`AttachRequest::ApproveProjectTrust`] carried the digest of
/// text that is no longer what the config says, so nothing was approved. The
/// remedy is to fetch the trust state again and show the user the new text.
pub const PROJECT_ERR_TRUST_TEXT_CHANGED: &str = "trust-text-changed";

/// Issue #824: an [`AttachRequest::SetProjectRoleCommands`] could not replace
/// the project's `.dot-agent-deck.toml`, so nothing was written: a read-only
/// file or folder, a full disk, a file that cannot be swapped in one step, or
/// a symlinked config, which is refused rather than written through. The
/// sentence after the code names the reason and never quotes file content.
pub const PROJECT_ERR_CONFIG_WRITE_FAILED: &str = "config-write-failed";

/// Issue #824: an [`AttachRequest::SetProjectRoleCommands`] named a role the
/// orchestration has but its own `[[orchestrations]]` block does not list —
/// one inherited only through `extends` — so nothing was written. The
/// sentence names the role (the client's own value). A role the block lists
/// as a patch entry is written there instead.
pub const PROJECT_ERR_ROLE_NOT_IN_BLOCK: &str = "role-not-in-block";

/// Issue #824: an [`AttachRequest::SetProjectRoleCommands`] that cannot be
/// written as asked — an empty or over-long value, a control character, too
/// many or duplicate roles, a role the orchestration does not have, or a file
/// layout the write does not edit (an inline `roles = [...]` array) — so
/// nothing was written.
pub const PROJECT_ERR_INVALID_ROLE_COMMANDS: &str = "invalid";

/// Issue #1233 item 4: the daemon did not finish a
/// [`AttachRequest::PrepareOrchestration`] within
/// [`crate::project_resolve::PREPARE_DEADLINE`], so nothing it prepared can be
/// launched: no token stays live (one minted before the last deadline check is
/// revoked), and a context file it published is withdrawn, best effort.
///
/// **Retryable**, and about the daemon's load rather than the request, the
/// [`PROJECT_ERR_BUSY`] class: the same request sent again can be answered
/// normally once the daemon's project permits free up. Not a contract break — a request
/// the daemon would have prepared is not now refused for what it asks, only
/// for how long the daemon took — so it has no [`CONTRACT_BREAKS`] entry.
pub const PROJECT_ERR_PREPARATION_EXPIRED: &str = "preparation-expired";

/// PRD #819 M4: the project and the orchestration resolved, but the
/// orchestrator context could not be published.
///
/// See [`crate::orchestrator_context::ContextPublishError::client_sentence`] for
/// what the text after it is allowed to say and why it is allowed to be more
/// specific than [`crate::project_resolve::generic_refusal`].
pub const PROJECT_ERR_PUBLISH_FAILED: &str = "publish-failed";

/// PRD #819 M4: an [`AttachRequest::StartPreparedAgent`] presented a `prep_token`
/// this daemon did not issue, or issued longer ago than
/// [`crate::prep_token::PREP_TOKEN_TTL`].
///
/// One code for both, because they are one answer: the token does not identify
/// a live preparation. Read [`crate::prep_token`]'s module doc before treating
/// this as an authorization failure — it is not one. There is no "absent token"
/// case to except any more: the token is a required field of the verb, and a
/// request without one does not decode.
pub const PROJECT_ERR_STALE_TOKEN: &str = "stale-token";

/// PRD #819 audit fix: an [`AttachRequest::StartPreparedAgent`] presented a
/// `prep_token` this daemon **did** issue and which has **not** expired, but the
/// state that preparation approved has moved — see
/// [`crate::project_resolve::revalidate_preparation`] for the five checks.
///
/// A distinct code from [`PROJECT_ERR_STALE_TOKEN`] because it is a distinct
/// fact: the token is live and the *world* changed, rather than the token being
/// unknown or aged out. The remedy is the same (prepare again), which is why the
/// sentence after each code reads alike, but a client or a test that cannot tell
/// "I presented garbage" from "another launch replaced my artifact" cannot
/// diagnose either.
///
/// One code for all five checks, and the sentence names none of them. Read
/// [`crate::prep_token`]'s module doc before treating this as an authorization
/// failure — it is a staleness and integrity refusal.
pub const PROJECT_ERR_STALE_PREPARATION: &str = "stale-preparation";

/// PRD #819 Greptile P1(a): an [`AttachRequest::StartPreparedAgent`] presented a
/// token this daemon issued, which has **not** expired and whose approved state
/// is still intact — but the request being made is not the one that preparation
/// approved.
///
/// **This is a different fact from [`PROJECT_ERR_STALE_PREPARATION`], and until
/// this code existed nothing checked it at all.** The audit fix made the record
/// carry what a preparation approved and made the spawn re-validate it against
/// the filesystem; what it did not do is compare the *submitted* spawn fields
/// against that record. So a caller could present a token prepared for project X
/// while submitting the `cwd`, orchestration and role of project Y, and the
/// daemon validated X and started Y. Making the code look validated is what made
/// that easy to miss.
///
/// `stale-preparation` means "your preparation was ours and live, but the world
/// moved"; this means "your request does not match your preparation". Those send
/// an operator in different directions — one is a race with another launch and
/// is fixed by preparing again, the other is a client that is not sending back
/// what it was handed and preparing again will not help — which is the same
/// reasoning that already separates [`PROJECT_ERR_STALE_TOKEN`] from
/// [`PROJECT_ERR_STALE_PREPARATION`].
///
/// See [`crate::project_resolve::verify_prepared_start`] for exactly which
/// fields are bound and, just as load-bearing, which are deliberately not — the
/// `command` is not, because per-launch command override is an existing,
/// documented feature.
pub const PROJECT_ERR_PREPARATION_MISMATCH: &str = "preparation-mismatch";

/// PRD #819 audit follow-up: an [`AttachRequest::StartAgent`] payload carried a
/// `prep_token` key, which that verb does not enforce.
///
/// The remedy is the verb, not the value: send
/// [`AttachRequest::StartPreparedAgent`]. It is a refusal rather than a shrug
/// because the alternative is the exact failure this code's sibling verb exists
/// to remove — serde drops unknown keys on `StartAgent`, so ignoring the token
/// would start the role *unenforced* and report success, and the caller would
/// have no way to tell that from a preparation that was honoured.
///
/// No production caller reaches it: the TUI, the desktop and dispatch all spawn
/// without a token, and the one client method that presents one
/// ([`crate::daemon_client::DaemonClient::start_agent_with_prep_token`]) sends
/// the prepared verb. The wire tests build the payload deliberately, which is
/// the point of the code existing.
pub const PROJECT_ERR_WRONG_START_VERB: &str = "wrong-start-verb";

/// Issue #555: the stable prefix of the [`AttachRequest::StartAgent`] refusal
/// a start earns when its orchestration run title is already held by a
/// different, live orchestration in the same directory. The TUI keys on it to
/// put the new-pane form back with its collision warning rather than reporting
/// a generic pane-spawn failure; any other client just shows the sentence.
pub const START_ERR_ORCHESTRATION_TITLE_IN_USE: &str = "orchestration-title-in-use";

/// Issue #463: the stable prefix of the [`AttachRequest::StartAgent`] (and
/// [`AttachRequest::StartPreparedAgent`]) refusal a start earns when it carries
/// a [`TabMembership::Orchestration`] with no `orchestration_id`. Only a client
/// predating v0.35.0 (PRD #140) sends that shape; such clients are no longer
/// supported, and a daemon before #463 routed the pane on the legacy
/// `(name, cwd)` tuple instead of refusing it.
pub const START_ERR_ORCHESTRATION_ID_REQUIRED: &str = "orchestration-id-required";

/// Issue #1396 item 2: the stable prefix of the [`AttachRequest::StartAgent`]
/// refusal a start earns when its `cwd` is not a directory — it does not exist,
/// or names a file. A daemon before #1396 started such an agent in `$HOME`
/// instead (portable-pty's fallback) while recording the requested path, which
/// is why this is declared as a contract break (`1396-start-refuses-non-directory-cwd`
/// in [`CONTRACT_BREAKS`]): a request an older daemon served is now refused.
pub const START_ERR_CWD_NOT_A_DIRECTORY: &str = "cwd-not-a-directory";

/// PRD #819 audit fix: [`AttachRequest::PrepareOrchestration`] (in either
/// spelling) is refused on this platform because the publish cannot deliver the owner-only guarantee it
/// documents.
///
/// **The premise this replaces was false.** The publish's mode bits,
/// `O_NOFOLLOW | O_DIRECTORY` open and group/other-write refusal are all Unix
/// (`crate::orchestrator_context::open_context_dir`), and the module excused
/// that by asserting the daemon is Unix-only. It is not — [`bind_attach_listener`]
/// returns a `crate::platform::ipc::IpcListener`, which on Windows is an active
/// **named pipe** listener. So a Windows daemon really can be asked to create a
/// directory and write a file at a path a *peer* named, with no protected DACL
/// applied and with path lookups rather than a reparse-safe handle.
///
/// Two honest options existed: implement the DACL half with the helpers in
/// `crate::platform::fsperm` (they exist —
/// `create_owner_only_dir` / `set_file_owner_only` / `ensure_owner_only_dir`),
/// or refuse the verb where the guarantee cannot be provided and narrow the
/// documentation to match. The second was taken: Windows desktop is out of PRD
/// #819's scope, so refusing there is consistent with what shipped, it is far
/// smaller than a correct DACL implementation, and it turns a false claim into a
/// true one. Enabling the verb on Windows later means building the DACL path
/// **and** deleting this code — not deleting this code alone.
///
/// The verb is also struck from [`DAEMON_CAPABILITIES`] on such a platform, so a
/// client learns at the handshake rather than at launch time.
pub const PROJECT_ERR_UNSUPPORTED_PLATFORM: &str = "unsupported-platform";

/// PRD #819 M3: the ONE code carried by every refusal that comes from
/// *resolving* a path against a filesystem.
///
/// It is deliberately a single code for every cause — no such directory, no
/// config there, a config that is a FIFO, a config that does not parse — because
/// the property this verb delivers is that **the wire response does not directly
/// distinguish** those cases for an arbitrary caller-supplied path. A code per
/// cause would hand that distinction back on a plate.
///
/// It is not the only code these verbs can return, and the difference matters:
/// a path that fails [`validate_project_path`]'s string check answers with
/// [`PROJECT_ERR_INVALID_PATH`] instead, before any filesystem is touched. That
/// refusal is about the caller's own request being malformed rather than about
/// what is on disk, so it discloses nothing this one is protecting.
///
/// Read the claim narrowly, and do not widen it in a comment later:
/// canonicalisation, traversal, `open(2)` and TOML parsing do observably
/// different amounts of work, so **no timing property is claimed** and the
/// concurrency bound in [`crate::project_resolve`] protects availability rather
/// than constant time. What is claimed is about the response bytes alone.
///
/// The text after the code splits by trust: a path the daemon already knows
/// carries the detailed diagnostic (`crate::project_resolve::known_path_refusal`),
/// and every other path carries one fixed generic sentence
/// (`crate::project_resolve::generic_refusal`) that names no path, no parser
/// source line and no raw OS error.
pub const PROJECT_ERR_UNRESOLVED: &str = "unresolved";

/// PRD #1223 audit A4: the daemon is already answering as many new-agent form
/// queries ([`AttachRequest::ListDirectories`], [`AttachRequest::NewAgentOptions`])
/// as it serves at once —
/// [`crate::new_agent_options::MAX_CONCURRENT_NEW_AGENT_QUERIES`] — so this one
/// was refused rather than queued, and nothing was read.
///
/// **Retryable**, and about the daemon's load rather than the request: the same
/// request sent again once an earlier one finishes is answered normally. It is a
/// code rather than prose so a client can tell it from
/// [`PROJECT_ERR_UNRESOLVED`], whose remedy is a different path, not a retry.
/// Only those two verbs return it; the project verbs still queue for their own
/// [`crate::project_resolve::MAX_CONCURRENT_PROJECT_READS`] permits.
pub const PROJECT_ERR_BUSY: &str = "busy";

/// The whole [`PROJECT_ERR_BUSY`] refusal. One fixed sentence for both verbs.
fn new_agent_query_busy_refusal() -> String {
    format!(
        "{PROJECT_ERR_BUSY}: the daemon is already answering as many new-agent queries as it \
         serves at once; try again"
    )
}

/// Bounded timeout for a single STREAM_OUT/STREAM_END write to a client. If
/// a client stops draining its socket, the OS send buffer fills and our
/// `write_all` blocks forever — which would also block lag detection (we
/// can't drain the broadcast receiver). With a per-write timeout, a wedged
/// client is dropped within this many seconds instead of pinning the output
/// task. 5s is a generous upper bound for "client can't accept a frame";
/// the client can reattach and replay scrollback.
const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Issue #717: how long the close-confirmation preview
/// ([`AttachRequest::DispatchWorktreeClosePreview`]) may spend on its
/// `git status --porcelain` before answering conditionally.
///
/// This probe is the SAME one `remove_worktree` runs, but on a very different
/// clock: there it runs detached after the pane is already gone and may take as
/// long as it needs, while here a human is holding `Ctrl+W` and waiting for a
/// dialog. So it gets a deadline, and blowing it degrades the wording rather
/// than dropping the warning (see
/// [`crate::worktree::kept_worktree_preview`]).
///
/// 300 ms against a measured 0–40 ms for `git status --porcelain` on this
/// repo's own worktree is two orders of magnitude of headroom for a cold page
/// cache, while keeping the worst-case keystroke stall under the client's own
/// 500 ms budget — which must be the larger of the two, or the client would
/// always give up first and the deadline here would never be the one that
/// mattered.
const CLOSE_PREVIEW_PROBE_TIMEOUT: Duration = Duration::from_millis(300);

/// PRD #1589 (review on PR #1681): how long the daemon waits for the request
/// that follows a `Hello { follow_on: true }` reply — header and payload both —
/// before dropping the connection. The one sender, `DaemonClient::close_agents`,
/// writes that request as soon as it has read the reply, so this is the same
/// "the peer cannot be doing its part" bound as [`CLIENT_WRITE_TIMEOUT`]; it
/// keeps a stalled peer from holding a client-count slot, and with it idle
/// shutdown. The first frame on a connection stays unbounded, as it always was.
#[cfg(not(test))]
const FOLLOW_ON_READ_TIMEOUT: Duration = Duration::from_secs(5);
/// Short under unit test, so the stall tests observe the release quickly.
#[cfg(test)]
const FOLLOW_ON_READ_TIMEOUT: Duration = Duration::from_secs(1);

// ---------------------------------------------------------------------------
// Wire I/O
// ---------------------------------------------------------------------------

/// Read a single frame. Returns `Ok(None)` on clean EOF before any header
/// bytes have been read (peer closed the connection cleanly between frames).
/// EOF *after* one or more header bytes is a truncated frame and returns
/// `Err(UnexpectedEof)` — the peer closed mid-header. Likewise EOF inside
/// the payload returns an error via `read_exact`.
pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut header = [0u8; 5];
    let mut filled = 0usize;
    while filled < header.len() {
        let n = r.read(&mut header[filled..]).await?;
        if n == 0 {
            if filled == 0 {
                return Ok(None);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("truncated frame header: {filled}/5 bytes before EOF"),
            ));
        }
        filled += n;
    }
    let kind = header[0];
    let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
    if len > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {len} exceeds {MAX_FRAME_LEN}"),
        ));
    }
    let mut payload = vec![0u8; len];
    if len > 0 {
        r.read_exact(&mut payload).await?;
    }
    Ok(Some((kind, payload)))
}

/// Try to write a single frame within `CLIENT_WRITE_TIMEOUT`. Returns
/// `true` on success and `false` if the write timed out or errored — the
/// caller should treat both as "client gone" and bail out.
async fn write_or_timeout<W: AsyncWrite + Unpin>(w: &mut W, kind: u8, payload: &[u8]) -> bool {
    matches!(
        tokio::time::timeout(CLIENT_WRITE_TIMEOUT, write_frame(w, kind, payload)).await,
        Ok(Ok(()))
    )
}

/// Write a single frame.
pub async fn write_frame<W: AsyncWrite + Unpin>(
    w: &mut W,
    kind: u8,
    payload: &[u8],
) -> io::Result<()> {
    if payload.len() > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("frame length {} exceeds {MAX_FRAME_LEN}", payload.len()),
        ));
    }
    let mut header = [0u8; 5];
    header[0] = kind;
    header[1..5].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    w.write_all(&header).await?;
    if !payload.is_empty() {
        w.write_all(payload).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Message types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum AttachRequest {
    ListAgents,
    /// Spawn an agent process attached to a PTY.
    ///
    /// **Trust boundary.** The attach socket is bound at mode `0o600` and
    /// only accepts connections from the same OS user as the daemon, so
    /// any peer reaching this request can already exec arbitrary code as
    /// that user. We deliberately do **not** sandbox `command`, `cwd`, or
    /// `env`: there is no allowlist, no policy layer, no shell-quoting
    /// validation. Adding any of those here would be security theater —
    /// the same user has equivalent local-exec capability via `sh -c`,
    /// and the daemon's job is to expose PTY plumbing, not to be a
    /// privilege boundary. Multi-tenant or remote scenarios must be
    /// handled at a different layer (separate UID, container, SSH).
    StartAgent {
        #[serde(default)]
        command: Option<String>,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default = "default_rows")]
        rows: u16,
        #[serde(default = "default_cols")]
        cols: u16,
        #[serde(default)]
        env: Vec<(String, String)>,
        /// M2.11: human-readable label captured into the daemon's per-agent
        /// state. `skip_serializing_if` keeps the on-the-wire shape
        /// backwards-compatible with daemons predating this field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        /// M2.12: which tab (mode / orchestration) the spawning UI placed
        /// this agent pane in. Stored on the daemon-side registry and
        /// echoed back via `list_agents` so the TUI can rebuild tab
        /// structure on reconnect. `None` = dashboard pane. Same
        /// `skip_serializing_if` pattern as `display_name` for forward
        /// compat with daemons that don't know about this field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_membership: Option<TabMembership>,
        /// M2.13: which AI agent the spawn command runs (inferred at the
        /// TUI spawn site via `AgentType::from_command`). Stored on the
        /// daemon-side registry and echoed back via `list_agents` so a
        /// remote reconnect can build placeholder sessions with the
        /// correct agent_type instead of "No agent". Same
        /// `skip_serializing_if` pattern as the other M2.x fields for
        /// forward compat with daemons that don't know about it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_type: Option<AgentType>,
        /// The prompt the spawned agent starts with. The daemon posts it as
        /// the pane's first inbox message, bound to the agent just spawned,
        /// for every agent type (PRD #1666 S5): nothing is typed into the PTY
        /// and nothing waits for the agent's session. A post the inbox refuses
        /// fails the start. The agent's integration takes it like any other
        /// deck message. `get-seed` remains an inbox alias, which refuses a
        /// Pi generation (PRD #1666 G10).
        /// Same `skip_serializing_if` pattern as the M2.x fields above.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seed: Option<String>,
        /// PRD #1223 M7: start an AUTHORING agent — the daemon composes that
        /// kind's seed from [`crate::authoring_seeds`] (the text the TUI types
        /// into its own `schedule` / `dispatcher` agents,
        /// with this start's `cwd` as the directory it names) and posts it to
        /// the agent's inbox. `None` is today's start, unchanged.
        ///
        /// **Withheld unless the daemon advertises [`CAP_AUTHORING_KIND`]**, by
        /// [`crate::daemon_client::DaemonClient::start_authoring_agent`], the one
        /// production sender (`DaemonClient::start_agent` always sends `None`).
        /// That is why this field is gated rather than merely optional: an older
        /// daemon drops an unknown key, so it would start the agent with **no
        /// seed and no error**.
        ///
        /// Delivery goes through the path the daemon already has rather than a
        /// new one (#528): the seed becomes the pane's first inbox message, as
        /// `seed` above does, for every agent type (PRD #1666 S5). `command`
        /// keeps its meaning — empty is the daemon's
        /// default shell — so a client resolves a blank command for an authoring
        /// agent itself, as the TUI does. Refused, with nothing started, when it
        /// is combined with `seed`, when the start names no `cwd` or one that
        /// fails [`crate::authoring_seeds::is_safe_authoring_path`] (a control
        /// character, a Unicode line separator or a bidi override would reach
        /// the agent inside its seed — PRD #1223 audits A2 and D1; a plain
        /// start's `cwd` rules are unchanged), or when it names no valid
        /// `DOT_AGENT_DECK_PANE_ID` for the delivery to route by.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authoring_kind: Option<crate::authoring_seeds::AuthoringKind>,
        /// Issue #1496: this start is an AUTHORING agent whose seed the CLIENT
        /// delivers itself — the TUI's `schedule` / `dispatcher` options, which type their own seed once the agent is
        /// ready. The daemon composes and delivers nothing for it; it only
        /// records the kind once it has accepted the start, as it does for
        /// `authoring_kind`, so [`crate::agent_pty::AgentRecord::authoring_kind`]
        /// answers for an authoring agent whichever client started it. Refused,
        /// with nothing started, when it is combined with `authoring_kind`.
        ///
        /// Not gated on a capability: an older daemon drops the key and starts
        /// the agent unchanged, which records no kind — what every daemon did
        /// before this field. No `PROTOCOL_VERSION` bump: an additive optional
        /// field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_seeded_kind: Option<crate::authoring_seeds::AuthoringKind>,
        /// Issue #1540: this start was submitted from a **New agent form** (the
        /// TUI's `Ctrl+n`, the desktop's New agent dialog), plain or authoring,
        /// so once the daemon has ACCEPTED it — the spawn succeeded — `command`
        /// becomes the deck's last command
        /// ([`crate::last_command::LastCommandStore::remember`]). A start that is
        /// refused records nothing, and so does one with no `command` (the
        /// default shell) or a command [`crate::last_command::is_recordable`]
        /// rejects.
        ///
        /// **Ignored, not refused, on an orchestration role start** — one
        /// presenting a preparation token (`start-prepared-agent`) or carrying a
        /// [`TabMembership::Orchestration`] — so a role start can never
        /// overwrite the value whatever a client sends. Scheduled runs and
        /// `dispatch` do not come through this verb with it set: neither is a
        /// form, and the one production sender of `true` is
        /// [`crate::daemon_client::DaemonClient`]'s form-start methods.
        ///
        /// **Withheld unless the daemon advertises [`CAP_LAST_COMMAND`].** An
        /// older daemon drops the key and starts the agent unchanged, so sending
        /// it would be harmless; it is gated anyway so the capability is the one
        /// thing a client reads to know whether this deck keeps the value. No
        /// `PROTOCOL_VERSION` bump: an additive optional field, omitted when
        /// `false`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        remember_command: bool,
        /// PRD #1790 review R7: this start replays a saved workspace (the
        /// TUI's daemon-empty restore). While the daemon runs an agent its
        /// automatic restore brought back with the same command in the same
        /// folder, such a start is refused for that agent's life
        /// ([`crate::interrupted_work::AUTO_RESTORE_ALREADY_BACK`]); a start
        /// without it is refused only until the restore is stable, so a
        /// person's deliberate new pane is never refused for long.
        ///
        /// Not gated: an older daemon drops the key, and its own guard is the
        /// one it had. No `PROTOCOL_VERSION` bump: an additive optional
        /// field, omitted when `false`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        from_snapshot: bool,
    },
    StopAgent {
        id: String,
        /// Issue #1958: keep the dispatched worktree the stopped agent was
        /// started in on disk, whatever its state and whatever else still runs
        /// in it, by dropping the daemon's record of the tree before the agent
        /// is stopped — so no later close, of a sibling role or of an agent
        /// restarted in the same directory, can remove it. Reported once as a
        /// `WorktreeKept` broadcast with `on_request`, by the stop that took
        /// the record.
        ///
        /// **Withheld unless the daemon advertises [`CAP_KEEP_WORKTREE`]**: an
        /// older daemon would drop the key and remove the tree. No
        /// [`PROTOCOL_VERSION`] bump: an additive optional field, omitted when
        /// `false`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        keep_worktree: bool,
    },
    /// PRD #1589: close dispatched units, one agent, or one orchestration
    /// instance — the `dot-agent-deck close` verb.
    ///
    /// Unlike [`Self::StopAgent`], which stops exactly the id it names with no
    /// questions (its contract is unchanged), this request is resolved and
    /// refused daemon-side: the caller's authority ([`CallerClaim`]), the
    /// default refusals (`not-reported`, `busy`, `strands-orchestration`,
    /// overridden by `force`), and a bulk selector that applies only as a dry
    /// run. Answered with [`AttachResponse::close_report`].
    ///
    /// **Withheld unless the daemon advertises [`CAP_CLOSE_AGENTS`]**, so no
    /// [`PROTOCOL_VERSION`] bump: every sender gates in the client library.
    /// PRD #1666 part 3, round 5 (plan D10): the deck's recovery rows.
    ///
    /// **Withheld unless the daemon advertises [`CAP_DECK_OUTCOMES`]** on the
    /// connection that carries it, so no [`PROTOCOL_VERSION`] bump.
    ListOutcomes,
    /// PRD #1790 stage 2: the interrupted work list — work a daemon restart
    /// (or a gone caller, decision D3) left behind, derived from the work
    /// journal. With `git`, each item carries live Git and pull request facts
    /// ([`crate::interrupted_work::GitFacts`]), each bounded. Answered with
    /// [`AttachResponse::interrupted_work`].
    ///
    /// **Withheld unless the daemon advertises [`CAP_INTERRUPTED_WORK`]** on
    /// the connection that carries it, so no [`PROTOCOL_VERSION`] bump.
    ListInterruptedWork {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        git: bool,
    },
    /// PRD #1790 stage 2: one interrupted item (by id, or its unique name,
    /// branch or id suffix) and the bodies of its kept reports, bounded and
    /// framed as untrusted text: the first ones, or with `report` that one of
    /// the item's reports (any of them, however many it has), or with
    /// `reports_from` one page of them. Answered with
    /// [`AttachResponse::interrupted_item`]; an id that matches no item, or a
    /// `report` that is not one of the item's, is an error response.
    ///
    /// **Withheld unless the daemon advertises [`CAP_INTERRUPTED_WORK`]** on
    /// the connection that carries it, so no [`PROTOCOL_VERSION`] bump.
    ShowInterrupted {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        report: Option<String>,
        /// A page of the item's kept reports: the entries from its
        /// `reports_from`-th report on, at most
        /// [`crate::interrupted_work::MAX_SHOWN_REPORTS`], with their bodies
        /// unless `report` names one. The answer's `next_reports_from` says
        /// where the next page starts. Additive and optional.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reports_from: Option<usize>,
    },
    /// PRD #1790 stage 2: remove an interrupted item's worktree and keep its
    /// branch, or with `dry_run` say what that would do. Refused for an agent
    /// caller (a request carrying `caller`, decision D4). Answered with
    /// [`AttachResponse::interrupted_reclaim`]; every refusal is a report on
    /// an `ok` response.
    ///
    /// **Withheld unless the daemon advertises [`CAP_INTERRUPTED_WORK`]** on
    /// the connection that carries it, so no [`PROTOCOL_VERSION`] bump.
    ReclaimInterrupted {
        id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dry_run: bool,
        /// The calling agent's pane claim. Absent: a person.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caller: Option<CallerClaim>,
    },
    /// PRD #1790 stage 2: stop listing the interrupted items `ids` name, or
    /// every listed item with `all` (exactly one of the two). Refused for an
    /// agent caller (decision D4). Answered with
    /// [`AttachResponse::interrupted_dismiss`].
    ///
    /// **Withheld unless the daemon advertises [`CAP_INTERRUPTED_WORK`]** on
    /// the connection that carries it, so no [`PROTOCOL_VERSION`] bump.
    DismissInterrupted {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ids: Vec<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        all: bool,
        /// The calling agent's pane claim. Absent: a person.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caller: Option<CallerClaim>,
    },
    /// PRD #1790 stage 3: bring an interrupted item's agents back with their
    /// conversations — `agents` names their attempts, empty for every agent
    /// of the item a restore is offered for — each posted `mode`'s restart
    /// note once it confirmed its conversation; with `dry_run`, every check
    /// and nothing started. Refused for an agent caller. Answered, once each
    /// agent confirmed or was stopped, with
    /// [`AttachResponse::interrupted_restore`]; every refusal is a report on
    /// an `ok` response. See [`crate::agent_restore`].
    ///
    /// **Withheld unless the daemon advertises [`CAP_RESTORE_AGENTS`]** on the
    /// connection that carries it, so no [`PROTOCOL_VERSION`] bump.
    RestoreInterrupted {
        id: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        agents: Vec<String>,
        mode: crate::interrupted_work::RestoreMode,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dry_run: bool,
        /// The calling agent's pane claim. Absent: a person.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caller: Option<CallerClaim>,
    },
    /// PRD #1790 stage 3: start an interrupted item's agent (`agent`, its
    /// attempt) over, without its conversation, in the folder it ran in, a
    /// dispatched unit's saved task posted as its first message; with
    /// `dry_run`, every check and nothing started. Refused for an agent
    /// caller. Answered with [`AttachResponse::interrupted_start_over`].
    ///
    /// **Withheld unless the daemon advertises [`CAP_RESTORE_AGENTS`]** on the
    /// connection that carries it, so no [`PROTOCOL_VERSION`] bump.
    StartOverInterrupted {
        id: String,
        agent: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dry_run: bool,
        /// The calling agent's pane claim. Absent: a person.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caller: Option<CallerClaim>,
    },
    /// PRD #1790 decision D4: send agent `agent` (an agent id) the saved
    /// task its dispatched unit had, once. Only an agent the daemon's
    /// automatic restore started over without its conversation holds one;
    /// the restore sent it nothing. Refused for an agent caller, for an agent
    /// holding no saved task, and a second time. Answered `ok` when the task
    /// was posted as the agent's first message, else an error carrying the
    /// sentence to show.
    ///
    /// **Withheld unless the daemon advertises [`CAP_SEND_SAVED_TASK`]** on
    /// the connection that carries it, so no [`PROTOCOL_VERSION`] bump.
    SendSavedTask {
        agent: String,
        /// The calling agent's pane claim. Absent: a person.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caller: Option<CallerClaim>,
        /// Review R6 / audit A3: the daemon process ([`daemon_instance_id`])
        /// whose list or card offered the action. Agent ids are per process,
        /// so the request is refused unless it names this one: a press from
        /// before a restart is not carried out on whichever agent now holds
        /// the id. Additive and optional on the wire; required by the daemon.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instance: Option<String>,
    },
    CloseAgents {
        selector: CloseSelector,
        /// The calling agent's pane claim. Absent: a person.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caller: Option<CallerClaim>,
        /// Override the forceable refusals. Never authority.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        force: bool,
        /// Resolve and report, stop nothing.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dry_run: bool,
        /// Issue #1958: keep the worktree each closed target owns, whatever its
        /// state and whatever else still runs in it, by dropping the daemon's
        /// record of it before anything is stopped; reported as
        /// [`WorktreeVerdictKind::KeptOnRequest`]. A dry run reports the keep
        /// it would make and drops nothing. **Withheld unless the daemon
        /// advertises [`CAP_KEEP_WORKTREE`]**, like `StopAgent`'s.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        keep_worktree: bool,
    },
    /// Issue #1947: message an orchestration's orchestrator (or a folder's
    /// one standalone agent) by address — `dot-agent-deck inbox send`.
    /// Resolved and refused daemon-side by `crate::orchestrator_address`; the
    /// caller must be an attested agent pane. Answered with
    /// [`AttachResponse::addressed_message`].
    ///
    /// **Withheld unless the daemon advertises [`CAP_ADDRESSED_MESSAGE`]** on
    /// the connection that carries it, so no [`PROTOCOL_VERSION`] bump.
    AddressedMessage {
        address: crate::orchestrator_address::MessageAddress,
        caller: CallerClaim,
        body: String,
    },
    AttachStream {
        id: String,
        /// PRD #882 — the geometry this client can draw the agent at, if it
        /// participates in the size policy.
        ///
        /// Present means "register me as a viewer": the daemon sizes the agent
        /// by its viewer policy (the last-focused client's viewer size, else
        /// the smallest viewport among attached viewers), answers with the
        /// applied geometry and a viewer token, and pushes later changes as
        /// [`KIND_GEOMETRY`] frames. Absent — the pre-#882 shape, and what a
        /// non-rendering observer should send — means the client neither
        /// constrains the size nor is told about it, which is what keeps an
        /// older client's stream safe from a frame kind it would mistake for
        /// end-of-stream.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rows: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cols: Option<u16>,
        /// PRD #882 — "I speak the size policy": mint me a viewer token and push
        /// me [`KIND_GEOMETRY`] frames.
        ///
        /// Separate from `rows`/`cols` because a client can legitimately attach
        /// before it has measured anything — the desktop attaches a tile from
        /// its shown-set effect and measures in the webview a frame later. Such
        /// a client must still become a viewer at attach time, or its first
        /// resize would arrive with no token and be applied as an unattributed
        /// override, stomping every other client's constraint. It registers now
        /// and contributes a constraint once it has one.
        ///
        /// **This flag, not the viewport, is the compatibility gate.** A client
        /// predating #882 cannot send it, so it never receives a frame kind
        /// `next_output` would read as end-of-stream.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        geometry_updates: bool,
        /// PRD #1105 (focus-driven sizing) — which CLIENT this attach belongs
        /// to, so the daemon can group a client's viewers under one identity.
        ///
        /// Viewer tokens are minted per attach, and one client holds many
        /// attaches: the TUI opens one connection per embedded pane and the
        /// desktop one per terminal session. Focus belongs to the client, so
        /// without this the daemon could not tell which viewers a
        /// [`AttachRequest::FocusGained`] claim covers. The id is generated by
        /// the client once per process ([`crate::daemon_client::generate_client_id`])
        /// and repeated on every attach; the daemon records it against the
        /// viewer token it mints here and nowhere else.
        ///
        /// Meaningful only on an attach that registers a viewer (`rows`/`cols`
        /// or `geometry_updates`); ignored on one that does not, since there is
        /// no viewer to record it against. Must satisfy [`is_valid_client_id`]
        /// or the attach is refused.
        ///
        /// Additive and optional: absent is a client that predates focus, whose
        /// viewers take part only through the per-axis-minimum fallback, and an
        /// older daemon ignores the key (this enum does not set
        /// `deny_unknown_fields`). Sending it needs no capability check.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_id: Option<String>,
    },
    Snapshot {
        id: String,
    },
    /// Propagate a TUI-side pane resize to the daemon's PTY. The daemon
    /// ioctls `TIOCSWINSZ` on the master, which the kernel mirrors to the
    /// slave and SIGWINCH's the foreground process. Without this op,
    /// stream-backed panes show width/height mismatches versus the local
    /// vt100 view (see PRD #76, M2.10).
    Resize {
        id: String,
        rows: u16,
        cols: u16,
        /// PRD #882 — the viewer token from this client's `AttachStream`
        /// response, naming which view is asking.
        ///
        /// A resize arrives on its own short-lived connection, so without this
        /// the daemon knows only which *process* asked — and one process can
        /// hold two views of the same agent (two desktop tiles, or a tile plus
        /// the Reader overlay). With the token the request updates that
        /// viewer's constraint and the daemon re-applies the minimum.
        ///
        /// Absent, or naming a viewer the daemon no longer has, takes the
        /// unattributed path: applied directly, joining no minimum, exactly as
        /// this request behaved before #882. That is the compatibility contract
        /// for an older client, and it is self-correcting — the next request
        /// from any registered viewer recomputes the minimum over it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        viewer: Option<String>,
    },
    /// M2.11: update the daemon-side display_name and cwd for an agent.
    /// Either field may be `None` to clear it. Used by the TUI's rename
    /// flow so renamed panes survive an ssh drop without a separate file
    /// on disk — the daemon's per-agent state is the source of truth.
    SetAgentLabel {
        id: String,
        #[serde(default)]
        display_name: Option<String>,
        #[serde(default)]
        cwd: Option<String>,
    },
    /// PRD #76 M2.17: long-lived subscription to the daemon's
    /// `AgentEvent` broadcast. Server replies with an OK `RESP` then
    /// streams `KIND_EVENT` frames (one per hook event) until either side
    /// closes the connection or the broadcast receiver lags. The TUI in
    /// remote mode opens exactly one of these on startup so its
    /// `AppState` mirrors the daemon's view of live agent activity (agent
    /// type, tool counts, prompts, last-activity timestamps).
    ///
    /// PRD #2374 (review B1): `agent_cards` opts this subscription into the
    /// agent-card doorbells ([`crate::event::EventType::AgentCard`]); without
    /// it the daemon forwards none. An older reader applies an unknown event
    /// to a session (activity, hook generation), so a doorbell is not inert
    /// to it, and only a subscriber that asked receives one. The flag is
    /// additive — omitted when false, so the request a client sent before it
    /// existed is byte for byte the same and still means "no doorbells" —
    /// and sent only to a daemon whose `Hello` advertised
    /// [`CAP_AGENT_CARDS`] (`DaemonClient::subscribe_events_with_agent_cards`),
    /// so no [`PROTOCOL_VERSION`] bump.
    SubscribeEvents {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        agent_cards: bool,
    },
    /// Issue #1555: [`Self::SubscribeEvents`], answered with the daemon's agents
    /// as of the instant the subscription opened — the OK `RESP` carries the
    /// same [`AttachResponse::agent_records`] a [`Self::ListAgents`] reply does,
    /// and the `KIND_EVENT` frames that follow it are the broadcasts made after
    /// that instant.
    ///
    /// What a resubscribing client needs, and what `SubscribeEvents` followed by
    /// `ListAgents` cannot give it: between those two requests the daemon keeps
    /// broadcasting, so an event sent in that window is queued on the new
    /// subscription AND already reflected in the listing, and the client
    /// replays it over the snapshot (a conversation that rolled over comes back
    /// for a moment and its closure is counted twice). Here the daemon opens the
    /// subscription and builds the listing under one read of its `AppState`
    /// lock, and the hook-event ingest path broadcasts and applies each event
    /// under that lock's write guard, so such an event is on exactly one side:
    /// in the listing and not on the stream, or the other way round. That
    /// holds for a broadcast made under the same guard as the state change it
    /// reports, which is how every hook event the daemon receives, a
    /// conversation's start and end included, reaches both; see
    /// `handle_subscribe_events_with_snapshot`.
    ///
    /// **Withheld unless the daemon advertises
    /// [`CAP_SUBSCRIBE_EVENTS_WITH_SNAPSHOT`]**, by
    /// [`crate::daemon_client::DaemonClient::subscribe_events_with_snapshot`],
    /// which a client falls back from to `SubscribeEvents` plus `ListAgents`.
    /// An older daemon refuses the unknown variant and opens nothing.
    SubscribeEventsWithSnapshot,
    /// PRD #1497: long-lived subscription to the finished-turn replies of the
    /// agent `id` names. The daemon answers an OK `RESP`, then writes one
    /// `KIND_EVENT` frame carrying a JSON [`TurnReply`] per turn of that agent
    /// that ends after the subscription opened — no reply from before it is
    /// replayed — until either side closes the connection. A turn that ended
    /// with nothing to read is a frame too, with an empty reply
    /// ([`FinalReply::is_empty`]).
    ///
    /// The replies travel only on this stream: no [`BroadcastMsg`] carries
    /// them, so a client that never subscribes never receives an agent's reply
    /// text. Refused, with nothing opened, when `id` names no agent of this
    /// daemon's or the daemon already serves its bound of such streams. When
    /// the agent's process is gone, the daemon ends the stream with
    /// `KIND_STREAM_END` carrying [`TURN_REPLIES_END_AGENT_EXITED`].
    ///
    /// **Withheld unless the daemon advertises [`CAP_TURN_REPLIES`]**, by
    /// [`crate::daemon_client::DaemonClient::subscribe_turn_replies`]. An older
    /// daemon refuses the unknown variant and opens nothing.
    SubscribeTurnReplies {
        /// The registry id of the agent whose replies to stream.
        id: String,
    },
    /// PRD #76 M2.21: protocol-version handshake. Client sends its
    /// [`PROTOCOL_VERSION`]; server replies with its own in
    /// [`AttachResponse::server_version`]. The daemon never rejects on
    /// `client_version`. On the client side, the **desktop** rejects on
    /// `server_version` — `classify_handshake` in
    /// `desktop/src-tauri/src/daemon_bridge.rs` requires exact equality and is
    /// never bypassed — and so does the TUI's startup handshake against a local
    /// daemon (issue #405). Issue #491 removed `connect`'s comparison. See the
    /// enforcement note on [`PROTOCOL_VERSION`] for what neither covers.
    ///
    /// PRD #103 M1.2: optional `client_build_version` carries the client's
    /// compiled-in `DAD_BUILD_ID`. The daemon logs it but never rejects on
    /// it — mirroring the server-policy on `client_version`. Older clients
    /// omit the field; deserialization tolerates that via
    /// `#[serde(default)]`.
    ///
    /// PRD #1589 (review on PR #1681): `follow_on` asks the daemon to keep the
    /// connection open after the reply and serve ONE more request on it, so a
    /// client can check a capability and send the verb it gates to the same
    /// daemon — a second connection could reach a daemon that replaced it.
    /// Honoured by a daemon that advertises [`CAP_HELLO_FOLLOW_ON`]; an older
    /// one ignores the field and closes after the reply, as it always did, and
    /// its reply does not advertise the capability, so a client that checks it
    /// never writes the follow-on request.
    Hello {
        client_version: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_build_version: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        follow_on: bool,
    },
    /// PRD #127 M1.3: re-read the global `schedules.toml` and diff/replace the
    /// daemon's registered scheduled-task set without a restart. The handler
    /// replies `ok = true` with the names of the now-registered ENABLED tasks
    /// in [`AttachResponse::agents`]. The CLI's mutating subcommands send this
    /// after an atomic write so a running daemon picks the change up live.
    ReloadSchedules,
    /// PRD #127 M1.5: fire a registered scheduled task's callback immediately
    /// (the `schedule run-now` CLI door). Replies `ok = true` if the run
    /// started or was skipped (prior run still active), `ok = false` if no
    /// such task is registered.
    RunNow {
        name: String,
    },
    /// Issue #717: would closing these panes leave a dispatched worktree behind?
    ///
    /// Asked by the TUI while it arms PRD #241's close-confirmation dialog, so
    /// the dialog can warn BEFORE the destructive keystroke that uncommitted
    /// work is about to be kept — and name the path it will be kept at. The
    /// answer rides back on [`AttachResponse::kept_worktree`].
    ///
    /// The daemon is the only process that can answer it. The removal POLICY
    /// lives in its in-memory `WorktreeRegistry` and nowhere on disk, and in
    /// remote mode the worktree is not on the client's filesystem at all — so a
    /// client-side `git status` would be both under-informed and, remotely,
    /// aimed at the wrong machine.
    ///
    /// `pane_ids` is every pane the confirmed close would tear down (one for a
    /// dashboard card, all of them for an orchestration tab), because a
    /// multi-role orchestration shares ONE worktree across its role panes and
    /// any of them resolves it. The reply is best-effort: the caller renders no
    /// warning on any error, which is the same way it treats a down daemon.
    DispatchWorktreeClosePreview {
        pane_ids: Vec<String>,
    },
    /// PRD #819 M2: enumerate the projects this daemon knows about. **Read-only.**
    ///
    /// A GUI cannot `cd`, and against a remote daemon it cannot browse to find
    /// out either — so this is the desktop's equivalent of the TUI's selection
    /// mechanism. The answer is derived from what the daemon already holds
    /// (its own startup cwd, live agent cwds, orchestration cwds), revalidated
    /// per candidate; nothing is persisted on either side. The reply rides back
    /// on [`AttachResponse::projects`].
    ///
    /// A struct variant with no fields rather than a unit variant, because the
    /// enumeration will grow bounds (a cap, a filter) and a unit variant cannot
    /// gain a `#[serde(default)]` field without moving the wire shape again.
    ListProjects {},
    /// PRD #819 M2: resolve one project path. **Read-only.**
    ///
    /// One path in, resolved. No directory walk, no children, no parents, and
    /// no implicit widening — resolving `/a/b` does not make `/a` or `/a/b/c`
    /// known. This is the primitive the desktop lacked, and it is deliberately
    /// narrower than a filesystem API: PRD #76's rejected Phase 6 was
    /// `ListDir` / `ReadFile` / `Stat` and this is not that.
    ///
    /// **Browsing is a separate verb now, and this one stays resolve-only.**
    /// PRD #1223 added [`AttachRequest::ListDirectories`] for the desktop's
    /// new-agent directory step: one level of subdirectory names per request,
    /// capped, time-bounded, hidden and symlinked entries left out, and each
    /// entry marked with whether it holds a project config. It reads no file
    /// content and reports no metadata beyond that, so it is not Phase 6's
    /// `ReadFile` / `Stat` either. `docs/develop/directory-listing-verb.md`
    /// records why a bounded listing was added after this verb deliberately
    /// was not one.
    ///
    /// It is **API minimisation, not authorization.** Any peer that reaches
    /// this socket already has the daemon user's local-exec authority via
    /// [`AttachRequest::StartAgent`] — see its trust-boundary note. Keeping
    /// this verb resolve-only and the listing verb bounded limits the blast
    /// radius of a compromised or buggy UI and keeps least privilege available
    /// later; neither is a privilege boundary.
    ///
    /// The reply rides back on [`AttachResponse::project`].
    ResolveProject {
        /// An absolute path. Either a path this daemon returned from
        /// [`AttachRequest::ListProjects`], or one a user supplied verbatim —
        /// never one a client derived from its own environment, because a
        /// desktop client's filesystem need not be the daemon's.
        path: String,
    },
    /// PRD #819 M2/M4: prepare an orchestration launch — resolve, compose the
    /// orchestrator context, and publish it. **The only new verb that writes.**
    ///
    /// Preparing the context is an explicit launch phase rather than an
    /// incidental side effect of resolution: enumerate and resolve stay
    /// read-only, and there is otherwise no operation at which the daemon-side
    /// write could happen ([`AttachRequest::StartAgent`] carries no task and no
    /// config revision, and is issued once per role). A failed preparation
    /// starts no roles.
    ///
    /// The reply rides back on [`AttachResponse::orchestration_prepared`].
    ///
    /// Issue #1045 renamed the op from `prepare-workflow`, which
    /// [`AttachRequest::PrepareWorkflow`] still answers. Gated on
    /// [`CAP_PREPARE_ORCHESTRATION`]: a client sends this spelling only to a
    /// daemon that advertises it, so an older daemon is never sent a variant it
    /// cannot decode.
    PrepareOrchestration {
        /// The daemon-canonical path, as returned by
        /// [`AttachRequest::ListProjects`] or [`AttachRequest::ResolveProject`].
        /// Not a client-derived path.
        path: String,
        orchestration: String,
        /// The orchestrator task. Bounded server-side at
        /// [`crate::bounded_read::MAX_TASK_BYTES`] before any filesystem work —
        /// the desktop's own 64 KiB check is a UI affordance and not a bound
        /// this daemon may rely on.
        task: String,
        /// The config revision the client believes it resolved against, as
        /// [`crate::event::ResolvedProject::config_revision`] handed it back.
        /// Stale values are refused with [`PROJECT_ERR_STALE_REVISION`], which
        /// is what closes the TOCTOU window between the picker, the write and
        /// the spawn.
        ///
        /// `#[serde(default)]`, and **absent means "no expectation" rather than
        /// "any revision"** — a client that has not resolved yet must still be
        /// able to launch, which is what keeps the field additive. It is not a
        /// degrade-to-unauthorized of the #608 kind: there is no authorization
        /// here to degrade from, only a staleness check the caller can decline
        /// to make.
        #[serde(default)]
        config_revision: Option<String>,
    },
    /// **Legacy spelling** of [`AttachRequest::PrepareOrchestration`]: op
    /// `prepare-workflow`, the name PRD #819 shipped it under. Same fields,
    /// same meaning, same dispatch; the one difference is that the reply rides
    /// back on the legacy field [`AttachResponse::workflow_prepared`], which is
    /// the only field a client that sends this op knows to read.
    ///
    /// A distinct variant rather than a serde `alias` on the new one, because
    /// the daemon has to know which spelling it was sent in order to answer
    /// under the matching response field — an alias erases exactly that. Kept
    /// for desktops built before #1045, which check [`CAP_PREPARE_WORKFLOW`]
    /// and send this op; retire it with that constant (whose doc says when).
    PrepareWorkflow {
        /// The daemon-canonical path, as returned by
        /// [`AttachRequest::ListProjects`] or [`AttachRequest::ResolveProject`].
        /// Not a client-derived path.
        path: String,
        orchestration: String,
        /// As [`AttachRequest::PrepareOrchestration`]'s `task`.
        task: String,
        /// As [`AttachRequest::PrepareOrchestration`]'s `config_revision`,
        /// including its `#[serde(default)]` and what absence means.
        #[serde(default)]
        config_revision: Option<String>,
    },
    /// PRD #819 audit follow-up: start ONE role of an orchestration this daemon
    /// prepared. [`AttachRequest::StartAgent`] plus a **required** `prep_token`.
    ///
    /// # Why a verb and not a field
    ///
    /// The token used to ride on `StartAgent` as an additive JSON key, and that
    /// shape **fails open on the wire**. `StartAgent` is a stable op every
    /// daemon back to PRD #76 accepts; an older one decodes the base variant,
    /// ignores the unknown key and starts the role with no preparation
    /// enforcement at all. Nothing on this protocol could catch that from the
    /// client side either: `DaemonClient::connect` is a bare socket connect,
    /// `issue_json_command` writes one request frame, and [`handle_connection`]
    /// decodes exactly one `KIND_REQ` per connection — so a role-start
    /// connection exchanges no [`AttachRequest::Hello`] and re-checks no
    /// [`PROTOCOL_VERSION`]. Verifying the peer on a *previous* connection
    /// narrows the window to the gap between two `connect()` calls; it cannot
    /// shut it.
    ///
    /// A distinct `op` removes the timing argument entirely. A daemon that does
    /// not know this variant fails the frame decode and answers the structured
    /// `malformed request: unknown variant …` refusal from [`handle_connection`]
    /// — `ok: false`, nothing spawned, on the very connection the spawn would
    /// have used. **The launch fails closed with no window at all.**
    ///
    /// # What it does NOT change
    ///
    /// This is not an authorization boundary and the token is not an
    /// authorization token — read [`crate::prep_token`]'s module doc. Any peer
    /// on this socket already holds the daemon user's local-exec authority
    /// through `StartAgent`, which takes arbitrary `command`, `cwd` and `env`; a
    /// peer that wants to spawn something arbitrary calls that and is not
    /// slowed down here. What the verb protects is an *orchestrator* against
    /// launching on a preparation some other launch replaced — a staleness and
    /// integrity property, and the same one the token always carried.
    ///
    /// The fields after `prep_token` are `StartAgent`'s, spelled out rather than
    /// nested so the wire shape of a role start is one flat object either way.
    /// Every one carries the same `serde` attribute it does there, so the two
    /// cannot drift in their defaults.
    StartPreparedAgent {
        /// The token [`AttachRequest::PrepareOrchestration`] handed back
        /// ([`crate::event::PreparedOrchestration::token`]).
        ///
        /// **Required, and that is the entire point.** A `#[serde(default)]`
        /// here would let a client omit it and be served anyway, which is the
        /// silent downgrade the verb exists to remove; an absent or wrongly
        /// typed value fails the decode and takes the same structured
        /// malformed-request path an older daemon takes.
        prep_token: String,
        #[serde(default)]
        command: Option<String>,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default = "default_rows")]
        rows: u16,
        #[serde(default = "default_cols")]
        cols: u16,
        #[serde(default)]
        env: Vec<(String, String)>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_membership: Option<TabMembership>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_type: Option<AgentType>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seed: Option<String>,
        /// PRD #1223 M6: start this role **from its prepared config**, the way
        /// the TUI's orchestration launch spawns it (`src/tab.rs`), rather than
        /// with a command the client supplies. `false` — and absent, which is
        /// every sender before this field — is the verb exactly as it was.
        ///
        /// When set, the daemon takes from the role the config approved — read
        /// under this preparation's staleness checks, so an edited config is
        /// refused with `stale-preparation` and nothing starts — everything the
        /// TUI takes from it at spawn: the role's `command`; its resolved agent
        /// type (a declared `agent` wins, else the type its command infers); the
        /// role name as the display name when the request names none; and, for
        /// the configured **start** role when that type is Pi, the preparation's
        /// orchestrator prompt as PRD #201's native `seed`. Every other start
        /// role's prompt is still the client's to deliver, exactly as on the
        /// unflagged verb. The identity fields (`cwd`, the membership's
        /// orchestration, role, start marker, index, title and id) are the
        /// request's, matched against the preparation as they always were.
        ///
        /// The fields the flag replaces must not also be sent: a request that
        /// sets it together with `command`, `agent_type` or `seed` is refused
        /// before anything spawns. So is one whose `env` does not carry exactly
        /// one valid `DOT_AGENT_DECK_PANE_ID` (audit F7): the role's
        /// registration and a Pi start role's seed are keyed by it, and the
        /// unflagged verb's reading — the first entry, if valid, else none —
        /// would spawn the command as an agent no orchestration knows. The
        /// flag sends no role command to a client —
        /// [`crate::event::ProjectRole`]'s note stands; the daemon reads the
        /// command where it runs it.
        ///
        /// **Withheld unless the daemon advertises
        /// [`CAP_PREPARED_ROLE_COMMAND`]**, by
        /// [`crate::daemon_client::DaemonClient::start_prepared_role`], the one
        /// production sender: an older daemon drops the key and starts the
        /// default shell.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        use_configured_command: bool,
    },
    /// PRD #1105 (focus-driven sizing): "the client `client_id` has just gained
    /// focus".
    ///
    /// The daemon records `client_id` as the **last-focused client**, replacing
    /// whatever was recorded before, and answers `ok: true` with no payload. It
    /// is a claim, not a toggle: a repeated claim by the client already recorded
    /// changes nothing. See the PRD #1105 Work Log entry of 2026-09-17 for the
    /// sizing rule this feeds and its fallback.
    ///
    /// **Claims are coalesced, and the last one accepted still wins.** The
    /// daemon re-applies sizes for claims at most once per
    /// [`crate::agent_pty::FOCUS_REAPPLY_INTERVAL`]; claims that arrive inside
    /// that window are applied together when it ends, and only the newest of
    /// them is recorded. The answer comes once this claim or a newer one has been
    /// applied, so it can take up to that interval. A client must not read the
    /// delay, or the claim in between never being recorded, as a failure.
    ///
    /// **There is deliberately no "focus lost" message.** The rule is that the
    /// *last*-focused client wins, not the currently-focused one, so losing focus
    /// changes nothing by itself: leaving both clients for a browser must reflow
    /// nothing, and losing focus to another deck client is already said by that
    /// client's own `FocusGained`. A lost message would therefore have no state to
    /// change, and would add an ordering hazard — one client's "lost" and the
    /// other's "gained" travel on separate connections and can arrive in either
    /// order. A client that goes away entirely needs no message either: its
    /// attaches end, its viewers are released, and the fallback applies.
    ///
    /// **Withheld unless the daemon advertises [`CAP_FOCUS_GAINED`].** An older
    /// daemon has no such variant and answers with the generic
    /// `malformed request: …` refusal from [`handle_connection`], changing no
    /// state; that text is not a stability contract and nothing may branch on it,
    /// which is why the capability is the gate.
    ///
    /// Its own short-lived connection, like [`AttachRequest::Resize`]: one
    /// request, one response, close.
    FocusGained {
        /// The claiming client's identity — the same value it sends as
        /// [`AttachRequest::AttachStream::client_id`]. Required: a focus claim
        /// with no identity names nothing. Must satisfy [`is_valid_client_id`];
        /// an invalid one is refused and changes no state.
        client_id: String,
    },
    /// PRD #1631: answer the question `agent_id` is waiting on
    /// ([`crate::state::SessionSnapshot::pending_question`]).
    ///
    /// The daemon refuses unless `question_id` names the question pending NOW,
    /// validates the whole answer against it
    /// ([`crate::question::PendingQuestion::validate`]), and answers through
    /// the agent's own channel: the held hook, plugin or extension decision, or
    /// the keys the agent's option table names. A refusal is answered
    /// `ok: false` and says why on [`AttachResponse::answer_refusal`].
    ///
    /// **Withheld unless the daemon advertises [`CAP_ANSWER_QUESTION`]** —
    /// [`crate::daemon_client::DaemonClient::answer_question_while`] holds that
    /// check, so no call site repeats it. An older daemon has no such variant
    /// and answers the generic `malformed request: …` refusal, changing
    /// nothing. Its own short-lived connection: one request, one response,
    /// close.
    AnswerQuestion {
        agent_id: String,
        question_id: String,
        /// One per question of the form, in any order, each question exactly
        /// once.
        answers: Vec<crate::question::QuestionAnswer>,
        /// The client asserts it showed the "always" confirmation naming the
        /// option's scope. The daemon cannot verify it; it refuses an "always"
        /// option without it, so a client that skipped the dialog has to claim
        /// otherwise explicitly rather than by omission.
        #[serde(default)]
        confirmed_always: bool,
        /// PRD #1631 (audit A4): the revision of the question the answer was
        /// worked out against ([`crate::question::PendingQuestion::revision`]
        /// on the snapshot). The daemon refuses the answer as stale unless it
        /// is the revision pending now, so a question replaced under the same
        /// id between the client's read and the request is never answered with
        /// a choice made for the old one. A request that omits it is refused
        /// the same way whenever the pending question has a revision (PR #1698
        /// review); no released client sends this request, so none relied on
        /// the id check alone. Optional on the wire only so that a pending
        /// question the daemon stamped no revision on can still be named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<u64>,
        /// PRD #1666 part 3 (Q35): the client's own name for this answer, so
        /// it can find the answer's outcome among the snapshot's
        /// [`crate::question::AnswerSettlement`]s after its request timed
        /// out. Sent only to a daemon advertising [`CAP_ANSWER_SETTLEMENT`];
        /// an older daemon drops the unknown key (this enum does not deny
        /// unknown fields). The desktop's voice answer sends it (Q35-10).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_token: Option<u64>,
    },
    /// Issue #1445: "the orchestrator in `pane_id` has just been re-armed from
    /// `context_path`" — a TUI's compaction or `/clear` re-arm published a new
    /// per-publish context file for that coordinator
    /// (`orchestrator_context::reassert_orchestrator_prompt`).
    ///
    /// The daemon records the context file each orchestration's coordinator
    /// was started with and hands it to every TUI that later hydrates the tab
    /// (`AgentRecord::orchestrator_context_path`), and deletes it when the
    /// orchestration ends. A re-arm writes a new file the daemon would
    /// otherwise never hear of, so a reattached tab was handed the startup file
    /// — gone once the retention sweep reached it, after which the next re-arm
    /// carried no task — and the re-arm files outlived the orchestration. This
    /// moves the record to the reported file and keeps the one it replaces for
    /// deletion at the end.
    ///
    /// **The daemon follows only a report it can check**, and otherwise leaves
    /// the record as it was — answering `ok: true` for a report older than the
    /// recorded file (it lost a race with a later one, so the record is already
    /// where it should be; the file is still deleted when the orchestration
    /// ends) and `ok: false` for every other refusal: `pane_id` must be the
    /// registered orchestrator seat of an orchestration the daemon records a
    /// file for; `context_path` must be `orchestrator-context-<32 hex>.md`
    /// directly in that recorded file's own `.dot-agent-deck`, recorded by no
    /// other orchestration; and it must carry the recorded file's brief — the
    /// same `## Your task` section and attendance — and not be older than it
    /// (`orchestrator_context::compare_rearmed_context`). So a report can never
    /// point an orchestration at another one's brief, nor move its record back
    /// to an older file when reports arrive out of order. A
    /// refusal is not an error the TUI acts on: its own tab keeps the file it
    /// published either way.
    ///
    /// **Withheld unless the daemon advertises [`CAP_RECORD_ORCHESTRATOR_CONTEXT`]**,
    /// by [`crate::daemon_client::DaemonClient::record_orchestrator_context`].
    /// An older daemon has no such variant and would answer `malformed
    /// request: …`, changing nothing.
    ///
    /// Its own short-lived connection: one request, one response, close.
    RecordOrchestratorContext {
        /// The coordinator's pane, as the daemon knows it
        /// ([`crate::agent_pty::AgentRecord::pane_id_env`]).
        pane_id: String,
        /// The absolute path of the context file the re-arm published.
        context_path: String,
    },
    /// Issue #1049: ask the daemon to stop ITSELF, and the first wire verb that
    /// does. The rest of this enum acts on agents; the `Stop` half of the
    /// Ctrl+C dialog reaches the deck via the header-only [`KIND_SHUTDOWN`]
    /// frame, and `dot-agent-deck daemon stop` reaches it by finding the
    /// daemon's PID through `SO_PEERCRED` and signalling it
    /// ([`crate::daemon_stop::run_daemon_stop`]).
    ///
    /// **Why the PID path was not enough.** A peer credential names a process on
    /// *this* machine. Over a forwarded socket `SO_PEERCRED` reports the local
    /// `ssh` client, so the PID path would have signalled the tunnel and
    /// reported the daemon stopped — which is why PRD #741 M2 made
    /// `run_daemon_stop` take a [`crate::daemon_client::LocalEndpoint`] and left
    /// remote decks with no stop at all. This verb has no such tie: the daemon
    /// terminates itself, so it works over any transport that can carry a frame.
    ///
    /// **Why the `KIND_SHUTDOWN` frame was not enough, which is the sharper
    /// half.** That frame already stops the deck from anywhere, and it carries
    /// *no* guard: it drains every managed agent unconditionally, with no
    /// refusal and without naming what it is about to destroy. So the gap issue
    /// #1049 describes was never only a missing verb — a remotely reachable and
    /// wholly unguarded stop was already on this wire. This verb is the guarded
    /// one: it runs the same [`crate::daemon_stop::stop_refusal`] policy the CLI
    /// runs, and answers a refusal with [`AttachResponse::stop_refusal`] so a
    /// caller that cannot see the pane list can still present the choice.
    /// `KIND_SHUTDOWN` is deliberately left alone (the TUI's `Stop` button is a
    /// user who has already made this exact decision, in front of the pane list,
    /// on the same machine). Issue #1109 settled that it stays that way: it
    /// gained a DISCLOSURE rather than a guard — its handler now calls
    /// [`crate::daemon_stop::log_teardown_inventory`], naming the agents and
    /// orchestration roles it is taking down — while the refusal stays here, on
    /// the verbs whose caller can act on one. The argument, and the shapes that
    /// were rejected, are in `docs/develop/daemon-teardown-paths.md`.
    ///
    /// **Who may ask** is unchanged by this, and deliberately so. The attach
    /// socket authenticates no peer: on Unix the trust story is mode `0o600`
    /// plus same-UID, and for a remote deck it is ssh host-key and user auth.
    /// Anyone who can already send [`Self::StartAgent`] can exec arbitrary code
    /// as the daemon's user, and anyone who can already send `KIND_SHUTDOWN` can
    /// stop the deck with no guard at all — so this verb adds no authority to
    /// this wire. It adds a *guard* to authority that was already there.
    StopDaemon {
        /// Stop even when the refusal applies. The caller is asserting it has
        /// seen [`AttachResponse::stop_refusal`] and accepted it, so the daemon
        /// does not repeat the check — exactly what `--force` means on
        /// `dot-agent-deck daemon stop`, and it abandons any orchestration the
        /// refusal named.
        ///
        /// `#[serde(default)]` so the field is optional on the wire: a caller
        /// that omits it gets the guarded behaviour, which is the safe default.
        #[serde(default)]
        force: bool,
    },
    /// PRD #1223 M1: list one directory's immediate subdirectories — the
    /// visible, non-symlink ones unless the issue #1240 fields below widen it.
    /// **Read-only.** The reply rides back on [`AttachResponse::directories`].
    ///
    /// The backing for the desktop's new-agent directory step, which cannot
    /// browse the deck's filesystem any other way — on a remote deck its own
    /// filesystem is not the one the agent will run in. The bounds are
    /// [`crate::directory_listing`]'s: one level, directories only, hidden and
    /// symlinked entries left out unless asked for, canonical absolute paths
    /// both ways, and a result cap and a time budget that set `truncated`
    /// instead of failing.
    ///
    /// **Withheld unless the daemon advertises [`CAP_LIST_DIRECTORIES`]**, which
    /// is why this variant contributes no [`PROTOCOL_VERSION`] bump: an older
    /// daemon is never sent it, and one that is sent it anyway answers with the
    /// generic `malformed request: …` refusal and lists nothing.
    ///
    /// It adds **no authority** to this wire. A peer that can send it can
    /// already send [`Self::StartAgent`] with an arbitrary command and working
    /// directory as the daemon's user, and read the output. The argument, and
    /// the condition under which it stops holding (PRD #741 admitting a peer
    /// with less than full account authority), are in
    /// `docs/develop/directory-listing-verb.md`.
    ListDirectories {
        /// An absolute path to list — one this daemon returned, or one a user
        /// typed; never one a client joined from a listed parent and a name.
        /// Absent lists the daemon user's home directory. A relative path is
        /// refused with [`PROJECT_ERR_INVALID_PATH`] before any filesystem
        /// access.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        /// Issue #1240: list `.`-named children too. **Sent only to a daemon
        /// advertising [`CAP_LIST_DIRECTORIES_OPTIONS`]**, as are the two
        /// fields below; omitted when `false`, so a request that sets none of
        /// them is PRD #1223's frame byte for byte.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_hidden: bool,
        /// Issue #1240: list a symlink to a directory too, by its canonical
        /// target and marked `is_symlink`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_symlinks: bool,
        /// Issue #1240: keep only children whose name contains this,
        /// case-insensitively, applied before the entry cap. Bounded and
        /// refused as [`crate::directory_listing::DirectoryListingOptions::filter`]
        /// describes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filter: Option<String>,
    },
    /// PRD #1223 M2: what a new-agent form needs to know about this deck — its
    /// configured default command, the agent registry it was built with and
    /// the authoring kinds it can compose.
    /// **Read-only.** The reply rides back on
    /// [`AttachResponse::new_agent_options`]; the shape is
    /// [`crate::new_agent_options::NewAgentOptions`].
    ///
    /// A struct variant with no fields rather than a unit variant, for the
    /// reason [`Self::ListProjects`] gives: a unit variant cannot later gain a
    /// `#[serde(default)]` field without moving the wire shape.
    ///
    /// **Withheld unless the daemon advertises [`CAP_NEW_AGENT_OPTIONS`]**, on
    /// the same no-bump basis as [`Self::ListDirectories`].
    NewAgentOptions {},
    /// Issue #1540: offer `command` as the deck's last command **only if the
    /// daemon has none yet** ([`crate::last_command::LastCommandStore::remember_if_empty`]) —
    /// how a client hands over a value it kept before the daemon owned one
    /// (the TUI's `session.toml`) without overwriting a newer command another
    /// client already recorded. Answers `ok` whether or not the value was
    /// taken; a blank or over-long `command` is simply not taken.
    ///
    /// **Withheld unless the daemon advertises [`CAP_LAST_COMMAND`]**, on the
    /// same no-bump basis as [`Self::FocusGained`]: an older daemon has no such
    /// variant and refuses it with the generic `malformed request: …`, changing
    /// nothing.
    SeedLastCommand {
        command: String,
    },
    /// PRD #1885: the trust state of orchestration `orchestration` of the
    /// project config in `path` — whether its commands and prompts are the
    /// approved text, the full text of every role (command, description,
    /// prompt, and the other recorded fields), which roles changed, and a
    /// SHA-256 digest of exactly that text. A client shows it to the user before
    /// it starts the orchestration, and approves with
    /// [`Self::ApproveProjectTrust`] carrying the digest.
    ///
    /// It hands back config CONTENT (the commands themselves), which
    /// [`Self::ResolveProject`] deliberately withholds; showing that text is the
    /// point of the prompt. Any peer that reaches this socket already runs as the
    /// daemon's user (see [`Self::StartAgent`]'s trust-boundary note).
    ///
    /// The reply rides back on [`AttachResponse::project_trust`]. **Withheld
    /// unless the daemon advertises [`CAP_PROJECT_TRUST`]**: an older daemon has
    /// no such variant.
    ProjectTrustState {
        /// An absolute path to the directory holding `.dot-agent-deck.toml`.
        path: String,
        orchestration: String,
    },
    /// PRD #1885: approve orchestration `orchestration` of the project config in
    /// `path`, but only if its text still hashes to `digest` — the digest of the
    /// text [`Self::ProjectTrustState`] showed — so the daemon records exactly
    /// what the user saw. A digest that no longer matches is refused with
    /// [`PROJECT_ERR_TRUST_TEXT_CHANGED`] and records nothing. On success the
    /// reply's [`AttachResponse::project_trust`] is the new state.
    ///
    /// The hook socket has no verb that approves: only a client, on a user's
    /// answer, and the `dot-agent-deck trust approve` CLI do. **Withheld unless
    /// the daemon advertises [`CAP_PROJECT_TRUST`]**.
    ApproveProjectTrust {
        path: String,
        orchestration: String,
        digest: String,
    },
    /// Issue #824: write the `command` (and, when sent, `agent`) of each of
    /// `roles` into orchestration `orchestration` of the project config in
    /// `path`, keeping every comment, blank line and key order of the file
    /// ([`crate::project_config_write`]). Role order is never written.
    ///
    /// Refused, with the file's bytes unchanged, with
    /// [`PROJECT_ERR_STALE_REVISION`] when the file no longer hashes to
    /// `expected_revision` (checked at the read and again just before the
    /// file is replaced), [`PROJECT_ERR_NOT_APPROVED`] unless the
    /// orchestration's current text is the approved text (PRD #1885: only text
    /// the user approved can be edited), [`PROJECT_ERR_ROLE_NOT_IN_BLOCK`] for
    /// a role the orchestration's own block does not list,
    /// [`PROJECT_ERR_CONFIG_WRITE_FAILED`] when the file cannot be replaced or
    /// is a symlink, [`PROJECT_ERR_INVALID_ROLE_COMMANDS`] for a request that
    /// cannot be written as asked, and [`PROJECT_ERR_UNRESOLVED`] as
    /// [`Self::ProjectTrustState`] is. On success the reply's
    /// [`AttachResponse::project_trust`] is the trust view of the new text —
    /// its `config_revision` the new revision, its state `changed` when a byte
    /// moved — which the client approves with [`Self::ApproveProjectTrust`].
    /// An `ok` reply with no `project_trust` means the file WAS written but
    /// its new text could not be read back: the client reads it again with
    /// [`Self::ProjectTrustState`] rather than reporting nothing saved.
    ///
    /// The hook socket has no such verb. **Withheld unless the daemon
    /// advertises [`CAP_PROJECT_ROLE_COMMANDS`]**: an older daemon has no such
    /// variant.
    SetProjectRoleCommands {
        /// An absolute path to the directory holding `.dot-agent-deck.toml`.
        path: String,
        orchestration: String,
        /// The [`crate::project_trust::ProjectTrustView::config_revision`] the
        /// client last read.
        expected_revision: String,
        roles: Vec<crate::project_config_write::RoleCommandEdit>,
    },
    /// Issue #2330: the user declined in-deck approval request `id`
    /// ([`TrustRequest`]), shown with text `digest`. A request with that id
    /// whose text is another (a restarted daemon numbers anew) is not declined. The daemon closes it in every client and refuses
    /// that exact text again, saying the user declined it, until it restarts.
    /// The reply carries the list as it stands after it on
    /// [`AttachResponse::trust_requests`]; a request already answered (by
    /// another client) or settled is no error.
    ///
    /// **Withheld unless the daemon advertises [`CAP_TRUST_REQUESTS`]**: an
    /// older daemon has no such variant.
    DenyTrustRequest {
        id: u64,
        digest: String,
    },
    /// PRD #1666: post a deck-generated message to `pane_id`'s inbox, bound to
    /// `expected_agent_id` (the pane's live agent when omitted). The reply
    /// carries the message id on [`AttachResponse::id`]; a refusal (no such
    /// agent, a full inbox, an oversized body) is `ok: false` with `error`.
    ///
    /// **Withheld unless the daemon advertises [`CAP_INBOX`]**, on the same
    /// no-bump basis as [`Self::SeedLastCommand`]: an older daemon has no such
    /// variant and refuses it with the generic `malformed request: …`.
    PostMessage {
        pane_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_agent_id: Option<String>,
        subject: String,
        body: String,
        /// The `.dot-agent-deck/` file that carries the full body, named when
        /// the body is too long to hand over inline.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spill_path: Option<String>,
        origin: crate::inbox_hub::PostOrigin,
    },
    /// PRD #2119: ask the daemon to generate a `.dot-agent-deck.toml` with the
    /// agent in `pane_id`. The daemon composes the request itself —
    /// [`crate::config_gen::config_gen_prompt`] for the pane's own working
    /// directory, as this daemon knows it — and posts it to the pane's inbox as
    /// [`Self::PostMessage`] would, bound to `expected_agent_id` (the pane's
    /// live agent when omitted). The reply carries the message id on
    /// [`AttachResponse::id`]; a refusal (no such agent, another agent in the
    /// pane, no known directory, a full inbox) is `ok: false` with `error`, and
    /// posts nothing.
    ///
    /// **Withheld unless the daemon advertises [`CAP_GENERATE_CONFIG`]**, on
    /// the same no-bump basis as [`Self::PostMessage`]: an older daemon has no
    /// such variant and refuses it with the generic `malformed request: …`.
    GenerateConfig {
        pane_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_agent_id: Option<String>,
    },
    /// PRD #1666 §6.4: the user's Retry on a deck message `agent_id`'s card in
    /// `pane_id` lists as uncertain, held_long or not_started (G3), at the
    /// `revision` it showed.
    /// `request_id` names the press, so a retransmission answers as before
    /// and a second client's press is told it came too late. The reply rides
    /// back on [`AttachResponse::inbox_action`].
    ///
    /// **Withheld unless the daemon advertises [`CAP_INBOX_ACTIONS`]**: an
    /// older daemon has no such variant and refuses it with the generic
    /// `malformed request: …`, changing nothing.
    InboxRetry {
        pane_id: String,
        agent_id: String,
        message_id: String,
        revision: u64,
        request_id: String,
    },
    /// PRD #1666 §6.4: the user's Cancel, as [`Self::InboxRetry`].
    InboxCancel {
        pane_id: String,
        agent_id: String,
        message_id: String,
        revision: u64,
        request_id: String,
    },
    /// PRD #1666 S3: list the inbox of `pane_id` — every message addressed to
    /// it, live and recent history — or, with no pane, of the whole deck. The
    /// reply rides back on [`AttachResponse::inbox_messages`].
    ///
    /// **Withheld unless the daemon advertises [`CAP_INBOX`]**, as
    /// [`Self::PostMessage`] is.
    ListInbox {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane_id: Option<String>,
        /// PRD #1666 S5: also answer each message rendered whole, as the agent
        /// sees it ([`crate::inbox::MessageSummary::text`]). Additive: `false`
        /// keeps the summaries-only reply.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        bodies: bool,
    },
    /// PRD #1487: restart this daemon — onto the build now installed at its own
    /// path ([`RestartSuccessor::Installed`]), or for a client that starts its
    /// own build afterwards ([`RestartSuccessor::ClientSpawns`]). The reply
    /// rides back on [`AttachResponse::restart`].
    ///
    /// The daemon applies one policy whoever asks: when nothing is live it
    /// restarts straight away; when agents or orchestration roles are live it
    /// answers [`RestartDaemonReply::NeedsConfirmation`] naming every one of
    /// them, and restarts only when a later request carries that same set in
    /// `confirm`. Before any of that, in `Installed` mode, it verifies the
    /// installed binary answers `--version` — so nobody is asked to confirm a
    /// restart that cannot happen, and a failed check leaves the old daemon
    /// running untouched. See `crate::daemon_restart` for the pieces and
    /// `docs/develop/daemon-teardown-paths.md` for where this sits among the
    /// other teardown paths.
    ///
    /// **Withheld unless the daemon advertises [`CAP_RESTART_DAEMON`]**, by its
    /// one sender, so it contributes no [`PROTOCOL_VERSION`] bump.
    ///
    /// It adds **no authority** to this wire, for the reason
    /// [`Self::StopDaemon`] gives: a peer that can send it can already stop the
    /// deck with `KIND_SHUTDOWN`. No binary path crosses the wire — the daemon
    /// resolves its successor from what it recorded at startup.
    RestartDaemon {
        /// The set the user confirmed with "Restart now". `None` on the first
        /// ask. Compared order-insensitively — see
        /// [`RestartStopSet::same_targets`].
        #[serde(default)]
        confirm: Option<RestartStopSet>,
        /// The version the client just installed (what landed — for Homebrew
        /// that may differ from the client's own). In `Installed` mode the
        /// daemon refuses with [`RestartRefusalReason::VersionMismatch`] if the
        /// binary it resolves reports something else.
        #[serde(default)]
        expected_version: Option<String>,
        /// Who starts the successor. Defaults to [`RestartSuccessor::Installed`].
        #[serde(default)]
        successor: RestartSuccessor,
    },
    /// PRD #1258: "how loaded is your host?" — disk free/total for the deck's
    /// three watched roles, load per CPU, CPU count and memory, with the
    /// sample's age. **Read-only.** The reply rides back on
    /// [`AttachResponse::host_metrics`]; the shape is
    /// [`HostMetrics`], which names roles and never a
    /// path.
    ///
    /// Answered from the daemon's [`crate::host_metrics::HostMetricsCache`],
    /// sampled on demand and reused for
    /// [`crate::host_metrics::HOST_METRICS_MAX_AGE`] — no timer drives it.
    ///
    /// **Withheld unless the daemon advertises [`CAP_HOST_METRICS`]**, by its
    /// one sender [`crate::daemon_client::DaemonClient::host_metrics`], so it
    /// contributes no [`PROTOCOL_VERSION`] bump: an older daemon is never sent
    /// it, and refuses it with the generic `malformed request: …` if a raw
    /// sender skips the check, changing nothing.
    ///
    /// Its own short-lived connection: one request, one response, close.
    HostMetrics,
    /// PRD #2374: every live agent card, as the daemon computed it, in
    /// display order. The reply rides back on [`AttachResponse::agent_cards`].
    /// **Withheld unless the daemon advertises [`CAP_AGENT_CARDS`]** on the
    /// connection that carries it, so no [`PROTOCOL_VERSION`] bump.
    ListAgentCards,
    /// PRD #2374: the resolved agent-card catalog. The reply rides back on
    /// [`AttachResponse::card_catalog`]. Withheld like
    /// [`Self::ListAgentCards`].
    AgentCardCatalog,
    /// PRD #2374: invoke one action of one card. Names the entry (`pane_id`
    /// and the `agent_id` generation it showed) and the action, never a free
    /// target, so it cannot be retargeted: the daemon refuses a pane whose
    /// current agent is another as `stale_entry`. `request_id` names the
    /// press, so a repeat within ten minutes answers as the first and sends
    /// nothing again. The reply rides back on [`AttachResponse::card_action`].
    /// Withheld like [`Self::ListAgentCards`].
    InvokeCardAction {
        pane_id: String,
        agent_id: String,
        action_id: String,
        /// The `token` of the action definition the user was shown, from
        /// the card list. The daemon refuses a definition that changed since
        /// as `stale_action` (review B2), and a request without one too.
        #[serde(default)]
        action_token: String,
        /// The `instance_id` of the daemon process that listed the card. The
        /// daemon refuses another process's as `daemon_replaced`, since its
        /// agent ids may name unrelated agents (review B3).
        #[serde(default)]
        instance_id: String,
        request_id: String,
        /// The user confirmed an action that asks for it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        confirm: bool,
        /// The text a `reply` sends.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// Issue #2399: one action on many cards. `mode` `preview` sends nothing
    /// and answers, per entry, whether it is included — with the exact text
    /// it would get, and the definition `token` and daemon `instance_id` an
    /// execution must send back — or skipped and why. `execute` sends to the
    /// entries the user confirmed, each through exactly the single press
    /// [`Self::InvokeCardAction`] performs (instance, card, token, admission
    /// caps, delivery and the card's `recent_deliveries`), so an entry whose
    /// action changed since its preview fails alone and the others still go.
    /// `request_id` names the batch; a repeat of an execution sends nothing
    /// again while the batch is remembered (up to
    /// [`crate::agent_cards::REQUEST_ID_MEMORY`], sooner when newer batches
    /// need the room), and is answered with what the first execution
    /// answered. That answer is the one the daemon kept: for an answer too
    /// large to remember whole, a shortened one (each entry's message cut
    /// short, or each entry [`crate::agent_cards::BATCH_UNKNOWN`]), which the
    /// first execution's caller is given too.
    /// The reply rides back on [`AttachResponse::card_action_batch`]. A
    /// refusal of the whole request (`ok: false`) comes only before any entry
    /// ran; an execution that started answers per entry, an entry the daemon
    /// cannot account for being [`crate::agent_cards::BATCH_UNKNOWN`].
    /// **Withheld unless the daemon advertises [`CAP_AGENT_CARDS_BATCH`]** on
    /// the connection that carries it, so no [`PROTOCOL_VERSION`] bump.
    InvokeCardActionBatch {
        mode: crate::agent_cards::CardBatchMode,
        action_id: String,
        request_id: String,
        #[serde(default)]
        entries: Vec<crate::agent_cards::CardBatchEntry>,
    },
    /// Issue #2399 (PR #2491 scope extension): the desktop's card-action
    /// editor. With no `edit` it reads the user catalog's actions with where
    /// each came from and writes nothing; with one it applies that one change
    /// to the `[catalog]` actions of **the daemon's own user config**
    /// ([`crate::config::user_config_path`]) — the request names no file and
    /// no key outside one action — and answers the catalog as it is after the
    /// write. A refused edit is `ok: false` with the reason, nothing written.
    /// The reply rides back on [`AttachResponse::card_catalog_edit`].
    /// **Withheld unless the daemon advertises
    /// [`CAP_AGENT_CARDS_CATALOG_EDIT`]** on the connection that carries it,
    /// so no [`PROTOCOL_VERSION`] bump.
    CardCatalogEdit {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edit: Option<crate::card_catalog::CatalogActionEdit>,
    },
    /// Issue #2454: the user opened the agent in `pane_id` — its pane in the
    /// desktop app's overlay or full window, or in the TUI. That deals with
    /// the `waiting`, `done` or `failed` reason its card report raised, so
    /// the card stops needing the user until the agent publishes again.
    /// `agent_id`, when given, names the generation the client showed: the
    /// daemon does nothing when the pane's current agent is another. The
    /// answer is a plain `ok`, whether or not a card changed. **Withheld
    /// unless the daemon advertises [`CAP_AGENT_OPENED`]** on the connection
    /// that carries it, so no [`PROTOCOL_VERSION`] bump.
    AgentOpened {
        pane_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
    },
    /// PRD #2557: every live dispatcher's latest fleet view, with the deck's
    /// facts for what it names, its request state and the controls pressed,
    /// and the agents that belong to no dispatcher. **Read-only: sends
    /// nothing to any agent.** The reply rides back on
    /// [`AttachResponse::fleet_views`]. **Withheld unless the daemon
    /// advertises [`CAP_FLEET_VIEW`]** on the connection that carries it, so
    /// no [`PROTOCOL_VERSION`] bump.
    ListFleetViews,
    /// PRD #2557: ask the dispatcher in `dispatcher_pane_id` for a fresh view
    /// — only if `force` (the user pressed Refresh), or it has none, or its
    /// view is older than the max age, and only when no unanswered request
    /// younger than the answer timeout is outstanding
    /// ([`crate::fleet_view_store::request`]). The reply rides back on
    /// [`AttachResponse::fleet_view_request`]. Withheld like
    /// [`Self::ListFleetViews`].
    RequestFleetView {
        dispatcher_pane_id: String,
        #[serde(default)]
        force: bool,
        /// Issue #2616: the catalog version the asking app draws. Omitted, the
        /// daemon asks for version 1. Sent only to a daemon advertising
        /// [`CAP_FLEET_VIEW_CATALOG_VERSIONS`]; additive, so no
        /// [`PROTOCOL_VERSION`] bump.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        catalog_version: Option<u32>,
    },
    /// Issue #2616: the client says the user wrote `text` in the "Message
    /// the dispatcher" field under the fleet view of the dispatcher in
    /// `dispatcher_pane_id`: send it to that dispatcher only, marked as the
    /// user's message from Fleet, and track it in its
    /// delivery ledger. `request_id` names the send, so a repeat answers the
    /// first send's message id and sends nothing again
    /// ([`crate::fleet_view_store::message`]). The reply rides back on
    /// [`AttachResponse::fleet_view_message`]. **Withheld unless the daemon
    /// advertises [`CAP_FLEET_VIEW_MESSAGE`]**, so no [`PROTOCOL_VERSION`]
    /// bump.
    SendFleetViewMessage {
        dispatcher_pane_id: String,
        /// The agent id of the dispatcher the field was drawn for (audit of
        /// issue #2616, finding S1): the daemon refuses the message unless
        /// that agent is still the dispatcher in `dispatcher_pane_id`.
        /// Required: the variant is new in the same unreleased change, so no
        /// sender predates it.
        expected_agent_id: String,
        text: String,
        request_id: String,
    },
    /// PRD #2557: the user pressed control `source_component_id` in revision
    /// `revision` of a dispatcher's view: send exactly `text` to that
    /// dispatcher's inbox. `request_id` names the press, so a repeat answers
    /// the first press's message id and sends nothing again
    /// ([`crate::fleet_view_store::control`]). The reply rides back on
    /// [`AttachResponse::fleet_control`]. Withheld like
    /// [`Self::ListFleetViews`].
    FleetControl {
        dispatcher_pane_id: String,
        revision: u64,
        /// The listing's `view_id` of the view the control was pressed in;
        /// the daemon refuses a control without it, or naming a view it no
        /// longer shows. Optional on the wire only so the field is additive.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view_id: Option<String>,
        source_component_id: String,
        text: String,
        /// What the user chose or typed, by input path, for every
        /// placeholder of a PromptButton's text; the daemon fills the
        /// template with them and requires exactly `text`
        /// ([`crate::fleet_view::ValidatedView::check_control`]).
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        values: std::collections::BTreeMap<String, crate::fleet_view::ControlValue>,
        request_id: String,
    },
    /// PRD #1666 part 3 (Q35-14b, OQ10): the `e2e` build's control of an
    /// installed generation's arm page: `operation` `publish` or `withdraw`
    /// puts up or takes back its one test liability through the records and
    /// page a probe uses, writing no byte to the agent, and only for the
    /// generation the request names while it is the pane's current one and
    /// may be armed ([`crate::composer_probe::observe::Seam::control`]).
    /// Q35-15 adds `fence`, `release` and `fence-status`: close that
    /// generation's fence gate at its output offset as of now, writing
    /// nothing; open it through the release path, which re-checks the
    /// captured target and submits what it held in order; and read its
    /// counts (`composer_fence` in the response). Each is refused for any
    /// generation but the pane's current one.
    /// A build without `e2e` neither compiles nor dispatches it, and refuses
    /// it as a request it doesn't know; it is never advertised.
    #[cfg(feature = "e2e")]
    E2eComposerControl {
        pane_id: String,
        generation: u64,
        operation: String,
    },
}

/// PRD #1487: who starts the daemon that replaces one answering
/// [`AttachRequest::RestartDaemon`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestartSuccessor {
    /// The daemon restarts onto the binary now installed at its own path,
    /// verified first. How the successor starts is the daemon's own policy: an
    /// unsupervised daemon spawns it once it has released its sockets; one a
    /// service manager supervises spawns nothing and exits for the manager to
    /// start the installed build (`SuccessorPlan::LeaveToSupervisor`).
    #[default]
    Installed,
    /// The local Replace: the daemon applies the same policy, drains and exits,
    /// and the CLIENT spawns its own build. No binary path crosses the wire.
    ClientSpawns,
}

/// PRD #1487: what a restart would stop — the agents the daemon manages and the
/// orchestration roles registered against live panes.
///
/// Compared order-insensitively by [`Self::same_targets`]: agent ids as a set,
/// roles as a set of `(pane_id, role, orchestration)`. `label`, `cwd`,
/// `pane_id` on an agent and `is_orchestrator` on a role are display only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestartStopSet {
    #[serde(default)]
    pub agents: Vec<RestartAgent>,
    #[serde(default)]
    pub roles: Vec<crate::state::OrchestrationRoleRecord>,
}

/// One agent in a [`RestartStopSet`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestartAgent {
    /// The daemon's registry id — the compared identity.
    pub id: String,
    /// `display_name`, else the id, as [`RunningAgentsSummary::from_records`]
    /// labels it.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// PRD #1790: what the restart does to this agent: back with its
    /// conversation, started over, or not back
    /// ([`crate::auto_restore::forecast`]). Display only, like `label`;
    /// absent from a daemon that does not restore agents on its own.
    /// Additive and optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comes_back: Option<crate::interrupted_work::ComesBack>,
}

impl RestartStopSet {
    /// Nothing would be stopped — the restart needs no confirmation.
    pub fn is_empty(&self) -> bool {
        self.agents.is_empty() && self.roles.is_empty()
    }

    /// Whether `other` names exactly the same agents and roles, in any order.
    pub fn same_targets(&self, other: &Self) -> bool {
        use std::collections::BTreeSet;
        let agents = |s: &Self| {
            s.agents
                .iter()
                .map(|a| a.id.clone())
                .collect::<BTreeSet<_>>()
        };
        let roles = |s: &Self| {
            s.roles
                .iter()
                .map(|r| (r.pane_id.clone(), r.role.clone(), r.orchestration.clone()))
                .collect::<BTreeSet<_>>()
        };
        agents(self) == agents(other) && roles(self) == roles(other)
    }
}

/// PRD #1487: the answer to [`AttachRequest::RestartDaemon`], carried on
/// [`AttachResponse::restart`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum RestartDaemonReply {
    /// `ok = true`. Written BEFORE any teardown; a failed write aborts the
    /// restart. `to_version` is what the verified installed binary reported
    /// (`Installed`), or the client's `expected_version` (`ClientSpawns`).
    Accepted {
        from_version: String,
        to_version: Option<String>,
        successor: RestartSuccessor,
        stopping: RestartStopSet,
    },
    /// `ok = false`. Something is live and `confirm` was absent
    /// (`stale = false`) or no longer matches (`stale = true`). Nothing was
    /// stopped; `at_stake` is the full current set.
    NeedsConfirmation {
        at_stake: RestartStopSet,
        stale: bool,
    },
    /// `ok = false`. Nothing was stopped; the old daemon keeps running.
    Refused {
        reason: RestartRefusalReason,
        message: String,
    },
}

/// Why the daemon refused an [`AttachRequest::RestartDaemon`].
///
/// `#[serde(other)]` on [`Self::Unknown`] keeps a newer daemon's next reason
/// from failing an older client's whole-response decode, as
/// [`StopRefusalReason::Unknown`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestartRefusalReason {
    /// Another restart holds the lock, one was already accepted, or the daemon
    /// is already shutting down.
    InProgress,
    /// The installed binary could not be worked out from what the daemon
    /// recorded at startup.
    TargetUnresolvable,
    /// The resolved path is absent, or not a regular executable file.
    TargetMissing,
    /// `<target> --version` failed, timed out, or printed no parsable version.
    TargetDidNotAnswer,
    /// The target answered with a version other than `expected_version`.
    VersionMismatch,
    /// A reason this build does not know, reported by a newer daemon.
    #[serde(other)]
    Unknown,
}

fn default_rows() -> u16 {
    24
}
fn default_cols() -> u16 {
    80
}

/// PRD #819 audit follow-up: the detector that keeps the *removed* token-on-
/// `StartAgent` path from coming back as a silent one.
///
/// M4 landed the preparation token as an additive `prep_token` key alongside
/// [`AttachRequest::StartAgent`], re-parsed from the same payload. That shape fails open against an older
/// peer — see [`AttachRequest::StartPreparedAgent`], which replaced it — and it
/// never shipped: `PROTOCOL_VERSION` was already 9 and unreleased when it was
/// removed, so no deployed daemon or client ever spoke it.
///
/// Removing the field would have made `start-agent` *ignore* a `prep_token`,
/// because serde drops unknown keys on the base variant — turning a caller
/// aiming at the wrong verb into an unenforced spawn, which is precisely the
/// failure being removed. So the re-parse stays, purely to notice the key and
/// refuse: a token belongs on `start-prepared-agent`, and this verb says so
/// rather than starting the role.
///
/// The field is `serde_json::Value` rather than `String` on purpose. Presence is
/// the whole question — a wrongly typed token is still a caller reaching for the
/// prepared path — and `Option<Value>` accepts any JSON, so this parse cannot
/// fail on a payload that already decoded as `StartAgent` and there is no
/// malformed branch to get wrong. JSON `null` deserializes to `None`, which is
/// the same as absent and is the right reading of it.
///
/// **An absent key still changes nothing.** The TUI, the desktop, dispatch and
/// every existing test call `start-agent` without one, and none of them may
/// break.
#[derive(Debug, Default, Deserialize)]
struct StartAgentExtras {
    /// Present iff the caller put a `prep_token` key on a plain `start-agent`.
    #[serde(default)]
    prep_token: Option<serde_json::Value>,
}

/// PRD #161 M1.1: a snapshot of the agents the daemon is currently managing,
/// carried additively on the [`AttachResponse`] reply to an
/// [`AttachRequest::Hello`]. The shared TUI↔daemon restart prompt (Part A)
/// and the remote `connect` nudge (Part B) both need to state
/// "N running agents: alpha, beta" *before* recycling the daemon, so the
/// handshake reply carries both the `count` and the human-readable `names`.
///
/// Additive + optional on the wire: an older daemon omits the enclosing
/// `running_agents` field entirely (it deserializes to `None` via
/// `#[serde(default)]`), and an older client simply ignores it. This needs
/// no `PROTOCOL_VERSION` bump. `count` and `names` are kept as separate
/// fields (rather than relying on `names.len()`) so a future option B
/// classification can advertise a count without enumerating names if it ever
/// wants to — keeping the shape forward-compatible (PRD #161 D2).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningAgentsSummary {
    /// Number of agents the daemon is currently managing.
    pub count: usize,
    /// Display names of those agents, in registry order. Each entry is the
    /// agent's `display_name` when set, falling back to its id, so the prompt
    /// always has a label to show. `#[serde(default)]` lets a payload that
    /// carried only a count decode the names as an empty `Vec`.
    #[serde(default)]
    pub names: Vec<String>,
    /// PRD #1790: each agent's restart forecast, in the order of `names`
    /// (`None` where the daemon could not tell). Empty from a daemon that
    /// does not restore agents on its own, so a client falls back to its
    /// older wording. Additive and optional.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forecast: Vec<Option<crate::interrupted_work::ComesBack>>,
}

impl RunningAgentsSummary {
    /// Build a summary from the daemon's live [`AgentRecord`]s. The label for
    /// each agent is its `display_name` when present, otherwise its id, so the
    /// restart prompt / connect nudge always has something to print.
    pub fn from_records(records: &[AgentRecord]) -> Self {
        let names = records
            .iter()
            .map(|r| r.display_name.clone().unwrap_or_else(|| r.id.clone()))
            .collect::<Vec<_>>();
        Self {
            count: records.len(),
            names,
            forecast: Vec::new(),
        }
    }
}

/// Issue #1049: why the daemon refused an [`AttachRequest::StopDaemon`], in a
/// shape a client that cannot see the deck's panes can act on.
///
/// This is the wire form of [`crate::daemon_stop::StopError::LiveOrchestrations`]
/// / [`crate::daemon_stop::StopError::LiveAgents`], which are local-only Rust
/// error values the CLI renders to a terminal. It is built by
/// [`crate::daemon_stop::wire_stop_refusal`] from the same
/// [`crate::daemon_stop::stop_refusal`] policy the CLI runs, so the two paths
/// cannot come to different verdicts.
///
/// Both a rendered [`Self::message`] and the structured lists are carried, on
/// purpose. A caller with a terminal prints the message and is done; a GUI
/// builds its own dialog from [`Self::roles`] and [`Self::agent_ids`] and would
/// otherwise have to parse prose to find out which panes are at stake. The
/// whole point of the #770 refusal is that the operator is told WHAT is being
/// destroyed, and a remote caller handed only a sentence cannot re-render that.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopDaemonRefusal {
    /// Which guard tripped. See [`StopRefusalReason`].
    pub reason: StopRefusalReason,
    /// The live orchestration role registrations at stake — empty unless
    /// [`Self::reason`] is [`StopRefusalReason::LiveOrchestrations`].
    #[serde(default)]
    pub roles: Vec<crate::state::OrchestrationRoleRecord>,
    /// The ids of the managed agents this daemon would take down with it.
    /// Populated for both reasons: a caller presenting the orchestration
    /// refusal still benefits from knowing how many agents go with it.
    #[serde(default)]
    pub agent_ids: Vec<String>,
    /// The refusal a human reads, identical to what `dot-agent-deck daemon
    /// stop` prints for the same daemon state — one rendering, from
    /// [`crate::daemon_stop::format_live_orchestrations_refusal`] or
    /// [`crate::daemon_stop::format_live_agents_refusal`]. Multi-line, and
    /// newline-terminated so a terminal caller can `eprint!` it directly.
    pub message: String,
    /// The same refusal as one line, for a caller with one line to spend — a
    /// status bar, a log, a toast. This is [`crate::daemon_stop::StopError`]'s
    /// `Display`, which is also what the daemon puts in
    /// [`AttachResponse::error`], so a client that only ever reads `error`
    /// sees exactly this string.
    ///
    /// Carried rather than derived by truncating [`Self::message`]: the first
    /// line of the multi-line form is a header that omits `--force`, so a
    /// client cutting it there would show a refusal with no way out of it.
    pub summary: String,
    /// PRD #1790 review R10: the daemon's restart forecast for each agent in
    /// [`Self::agent_ids`], in that order (`None` where it could not tell), so
    /// a client names what would become of each agent that holds the stop up,
    /// remote decks included. Empty from an older daemon, a forced stop, or a
    /// refusal that holds no agent; a client then says each one will not come
    /// back. Additive and optional.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forecast: Vec<Option<crate::interrupted_work::ComesBack>>,
}

/// Which of the two `daemon stop` guards refused (issue #1049).
///
/// The order these are checked in is the CLI's and is load-bearing, not
/// cosmetic: see [`crate::daemon_stop::stop_refusal`], which explains why the
/// orchestration guard wins when both apply.
///
/// `#[serde(other)]` on [`Self::Unknown`] is what keeps a *newer* daemon's
/// third reason from failing an older client's whole-response decode — the
/// client still gets [`StopDaemonRefusal::message`] and the structured lists,
/// which is enough to present the choice, and loses only its ability to branch
/// on the kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StopRefusalReason {
    /// Issue #770: the daemon holds orchestration role registrations whose panes
    /// still have a live agent. The consequential one — the role maps live in
    /// this process's memory and nowhere else, so an agent that survives the
    /// stop keeps running, keeps posting hooks, keeps looking healthy, and can
    /// never delegate again.
    LiveOrchestrations,
    /// PRD #103: the daemon is hosting managed agents that would be terminated
    /// with it. Bad, but bounded — the processes die, and nothing is left in a
    /// state that looks healthy but is not.
    LiveAgents,
    /// A reason this build does not know, reported by a newer daemon.
    #[serde(other)]
    Unknown,
}

// ---------------------------------------------------------------------------
// PRD #1589: the `close` verb's wire types.
// ---------------------------------------------------------------------------

/// Why a close refused a target, or the whole request. See
/// [`crate::dispatched_units::RefusalReason`]: kebab-case, with a
/// `#[serde(other)] Unknown`.
pub use crate::dispatched_units::RefusalReason as CloseRefusalReason;

/// PRD #1589: the calling agent's claim to a pane — the same
/// `(pane, token)` pair a hook-socket message presents, checked by the same
/// [`crate::hook_provenance::classify`]. A standalone struct so PRD #1590's
/// follow-up request can embed it unchanged.
///
/// **The token is a capability and never leaves this struct**: `Debug` redacts
/// it, and nothing derived from a request — a log line, an error, a report, a
/// tombstone — carries it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallerClaim {
    pub pane_id: String,
    pub token: String,
}

impl std::fmt::Debug for CallerClaim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallerClaim")
            .field("pane_id", &self.pane_id)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// PRD #1589: dispatched units by the name they were dispatched under. A
/// standalone struct so PRD #1590 can embed it unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitSelector {
    pub names: Vec<String>,
}

/// PRD #1589: what a [`AttachRequest::CloseAgents`] names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CloseSelector {
    /// Dispatched units, by dispatch name (compared by sanitized slug).
    Units(UnitSelector),
    /// Dispatched units by the daemon-issued ids a preview listed — how a bulk
    /// close applies, so a name reused between the preview and the apply
    /// cannot retarget it.
    UnitIds { ids: Vec<String> },
    /// One agent, by the pane it holds.
    Pane { pane_id: String },
    /// Every role of the orchestration instance this pane belongs to.
    OrchestrationOf { pane_id: String },
    /// Every unit the caller may close. **Dry run only**: the daemon refuses it
    /// otherwise ([`CloseRefusalReason::BulkRequiresDryRun`]), so bulk safety
    /// does not rest on a CLI convention.
    AllUnits,
}

/// PRD #1589: the answer to [`AttachRequest::CloseAgents`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseReport {
    pub dry_run: bool,
    #[serde(default)]
    pub forced: bool,
    /// The whole request was refused before any target was resolved: the
    /// caller's claim did not attest it, its generation was superseded, or a
    /// bulk selector came without `dry_run`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<CloseRefusal>,
    /// `--all` listed only the first `crate::close_agents::MAX_LISTED_TARGETS`
    /// units: more were live. Additive (auditor S4); absent means `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// One entry per resolved target, or per selector entry that did not
    /// resolve.
    #[serde(default)]
    pub targets: Vec<CloseTarget>,
}

/// A refusal and the sentence explaining it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseRefusal {
    pub reason: CloseRefusalReason,
    pub message: String,
}

/// What happened to one target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CloseOutcome {
    /// Every pane of it stopped.
    Closed,
    /// Some panes stopped and others did not; [`CloseTarget::survivors`] names
    /// them. Never reported as `Closed`.
    PartiallyClosed,
    /// Nothing was stopped; [`CloseTarget::reason`] says why.
    Refused,
    /// Nothing was stopped, or what was is in `panes`; [`CloseTarget::error`]
    /// says what went wrong.
    Failed,
    /// A dry run: listed, nothing stopped.
    Listed,
    #[serde(other)]
    Unknown,
}

/// One target of a close.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseTarget {
    /// The selector entry that reached this target, as given (a name, an id or
    /// a pane id). Producer input: escape it before showing it.
    pub selector: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<String>,
    /// The unit's dispatch name, bounded. Producer input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `single`, `orchestration`, or `pane` for a target that is not a unit.
    pub kind: String,
    #[serde(default)]
    pub panes: Vec<ClosePane>,
    pub outcome: CloseOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<CloseRefusalReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// For [`CloseOutcome::PartiallyClosed`] and [`CloseOutcome::Failed`]: pane
    /// ids whose stop failed or could not be confirmed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub survivors: Vec<String>,
    /// The refusals `force` overrode for this target.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forced_over: Vec<CloseRefusalReason>,
    /// In a preview: the forceable refusals a close without `force` would
    /// meet right now.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub would_refuse: Vec<CloseRefusalReason>,
    /// For a unit: whether it reported an attested `work-done --done`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatched_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatcher: Option<CloseDispatcher>,
    /// What became of the unit's worktree, once the close's cleanup answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_verdict: Option<WorktreeVerdict>,
    /// Units this target's agents dispatched that stay open: closing is not
    /// transitive.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_descendants: Vec<OpenDescendant>,
    /// For [`CloseRefusalReason::Ambiguous`]: the units the name matched, at
    /// most `crate::close_agents::MAX_LISTED_TARGETS` of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<AmbiguousCandidate>,
    /// One of this entry's lists — `candidates`, a candidate's `panes`,
    /// `open_descendants` or `panes` — was cut short: there was more than the
    /// report lists (auditor S3). Also set when a report too large for its
    /// size bound shortened this entry's long fields, each ending in `…`
    /// (auditor SF3). Additive; absent means `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

impl CloseTarget {
    /// A target that never resolved: refused before anything else was known.
    pub fn refused(selector: &str, reason: CloseRefusalReason, message: String) -> Self {
        Self {
            selector: selector.to_string(),
            unit_id: None,
            name: None,
            kind: "unknown".to_string(),
            panes: Vec::new(),
            outcome: CloseOutcome::Refused,
            reason: Some(reason),
            message: Some(message),
            error: None,
            survivors: Vec::new(),
            forced_over: Vec::new(),
            would_refuse: Vec::new(),
            reported: None,
            completed_at_ms: None,
            dispatched_at_ms: None,
            worktree: None,
            branch: None,
            clone: None,
            dispatcher: None,
            worktree_verdict: None,
            open_descendants: Vec::new(),
            candidates: Vec::new(),
            truncated: false,
        }
    }
}

/// One pane of a close target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosePane {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default)]
    pub is_orchestrator: bool,
    /// The card's status when the close looked, e.g. `Working`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// The agent had already exited on its own.
    #[serde(default)]
    pub exited: bool,
    /// `Some(true)` once its stop was confirmed, `Some(false)` when the stop
    /// failed, `None` when no stop was attempted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<bool>,
}

/// The pane and agent that dispatched a unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseDispatcher {
    pub pane_id: String,
    pub agent_id: String,
}

/// A unit a closed target's agents dispatched, left open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenDescendant {
    pub unit_id: String,
    pub name: String,
    pub clone: String,
}

/// One unit an ambiguous name matched — enough to close it by id instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmbiguousCandidate {
    pub unit_id: String,
    pub name: String,
    pub worktree: String,
    #[serde(default)]
    pub panes: Vec<String>,
}

/// What a close's worktree cleanup did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeVerdict {
    pub path: String,
    pub verdict: WorktreeVerdictKind,
    /// Issue #2285: with [`WorktreeVerdictKind::KeptHoldsWorktrees`], the
    /// worktrees inside it that kept it. Additive, omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nested_worktrees: Vec<String>,
}

impl WorktreeVerdict {
    /// A verdict that names no nested worktrees.
    pub fn new(path: String, verdict: WorktreeVerdictKind) -> Self {
        Self {
            path,
            verdict,
            nested_worktrees: Vec::new(),
        }
    }
}

/// PRD #1589 D6: the typed cleanup verdict a close waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorktreeVerdictKind {
    /// `git worktree remove` succeeded; the branch is kept.
    Removed,
    /// Kept: `git status` reported uncommitted changes.
    KeptDirty,
    /// Kept: whether it was dirty could not be checked.
    KeptCouldNotCheck,
    /// Kept: `git worktree remove` failed.
    RemoveFailed,
    /// Kept: something this daemon runs or is starting is still rooted in it.
    StillInUse,
    /// The daemon has no record of the worktree (it restarted since the
    /// dispatch, or an earlier close already took it) — `worktree reclaim`'s
    /// job now.
    NotRecorded,
    /// The agents are stopped, and the cleanup had not answered within the
    /// bound; it is still running and its outcome is unknown.
    TimedOut,
    /// Issue #1958: kept because the close asked to keep it, whatever its
    /// state. The daemon no longer records it, so it is `worktree reclaim`'s
    /// to find. An older CLI decodes it as [`Self::Unknown`].
    KeptOnRequest,
    /// Issue #2285: kept because other worktrees of the repository lie inside
    /// it, which removing it would delete; [`WorktreeVerdict::nested_worktrees`]
    /// names them. An older CLI decodes it as [`Self::Unknown`].
    KeptHoldsWorktrees,
    /// PRD #468: left in place: the unit was dispatched with `--dir` into a
    /// directory that already existed, and the deck holds no record of it to
    /// remove (its dispatch recorded none). An older CLI decodes it as
    /// [`Self::Unknown`].
    ExistingDirectory,
    #[serde(other)]
    Unknown,
}

/// Discriminated by the populated optional fields rather than a tag, since
/// each request type has a fixed shape and clients can decide what to read
/// based on which request they sent.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AttachResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Legacy listing field: just the ids. Always populated by current
    /// daemons so older clients (which only know about `agents`) keep
    /// working. New clients prefer `agent_records` when present so they
    /// also get the captured `DOT_AGENT_DECK_PANE_ID` per agent — see the
    /// M2.x rehydration path in `embedded_pane::hydrate_from_daemon`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<String>>,
    /// Additive companion to `agents`, carrying each agent's spawn-time
    /// `DOT_AGENT_DECK_PANE_ID`. Older daemons omit this field; newer
    /// clients fall back to `agents` when it's `None` so a stale daemon
    /// is forward-compatible (panes hydrate with freshly-allocated ids
    /// instead of preserved ones).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_records: Option<Vec<AgentRecord>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// PRD #76 M2.21: server's [`PROTOCOL_VERSION`], populated in response to
    /// a [`AttachRequest::Hello`] request. Optional so the field is omitted
    /// on unrelated responses and absent on the wire from pre-M2.21 daemons
    /// (in which case the client treats `None` as "incompatible").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_version: Option<u32>,
    /// PRD #882 — the viewer token minted for an `AttachStream` that declared a
    /// viewport, echoed so the client can name itself on later resizes.
    /// Absent for a legacy attach and on every unrelated response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer: Option<String>,
    /// PRD #882 — the geometry the daemon ACTUALLY applied, on an `AttachStream`
    /// or `Resize` response.
    ///
    /// This is the field that makes the policy honest to its clients. Under
    /// #882 a resize is a *request*: with a smaller viewer attached, the size
    /// that takes effect is not the one asked for, and a client that assumed
    /// otherwise would parse the agent's bytes at a geometry the PTY does not
    /// have. Size the local parser from these, never from the request.
    ///
    /// Additive and optional, so a daemon predating #882 simply omits them and
    /// the client falls back to its own request — which is exactly the old
    /// behaviour, and correct against a daemon that has no policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_rows: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_cols: Option<u16>,
    /// PRD #103 M1.1: daemon's compiled-in `env!("DAD_BUILD_ID")` — a
    /// finer-grained identifier than [`PROTOCOL_VERSION`] (it includes the
    /// commit hash and dirty marker) used by the laptop to detect
    /// same-tag-different-commit handler-code skew the protocol version
    /// can't catch. Optional so the field is omitted on unrelated responses
    /// and absent from pre-PRD-103 daemons (the client treats `None` as
    /// "incompatible — recycle the daemon").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_version: Option<String>,
    /// PRD #161 M1.1: snapshot of the agents the daemon is managing at
    /// handshake time (count + display names). Additive + optional — a
    /// pre-PRD-161 daemon omits it (deserializes to `None`), so the field is
    /// forward-compatible and needs no `PROTOCOL_VERSION` bump. The Part-A
    /// restart prompt and the Part-B `connect` nudge read it to say
    /// "N running agents: …" before recycling the daemon. Populated on the
    /// daemon side from the live registry in the `Hello` handler; `None` on
    /// unrelated responses and on the static `daemon hello` CLI probe (which
    /// has no registry to enumerate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_agents: Option<RunningAgentsSummary>,
    /// PRD #161 M1.1: the daemon binary's `env!("DAD_VERSION")` (e.g.
    /// `0.31.1`) — the semver tag *without* the `-g<sha>[-dirty]` build suffix
    /// that `build_version` carries. Additive + optional so a future option B
    /// version-compatibility classification (deferred — see PRD #161 D2)
    /// becomes a non-breaking add: the field is already on the wire, an older
    /// daemon omits it (`None`), and `PROTOCOL_VERSION` is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_version: Option<String>,
    /// Issue #717: the answer to
    /// [`AttachRequest::DispatchWorktreeClosePreview`] — `Some` only when the
    /// close would leave a dispatched worktree on disk holding uncommitted
    /// work. `None` on every other response, and on a close that removes
    /// everything it touches. Additive + optional, so it is the field itself
    /// that is forward-compatible; the `PROTOCOL_VERSION` bump this shipped
    /// with is owed to the new REQUEST variant beside it, not to this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_worktree: Option<crate::worktree::KeptWorktree>,
    /// Issue #1958: the other answer to
    /// [`AttachRequest::DispatchWorktreeClosePreview`] — the dispatched
    /// worktree the daemon has recorded for the panes being closed, whatever
    /// its state and whatever its removal policy, so a client knows to offer
    /// "close, keep worktree". Read from the registry alone, so it is filled
    /// even when the dirtiness probe behind [`Self::kept_worktree`] times out.
    /// `None` when the selection owns no recorded worktree, on every other
    /// response, and from a daemon older than [`CAP_KEEP_WORKTREE`]. Additive
    /// + optional, no [`PROTOCOL_VERSION`] bump.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatched_worktree: Option<String>,
    /// PRD #819 M2: the answer to [`AttachRequest::ListProjects`]. `None` on
    /// every other response. Additive + optional, so the field itself is
    /// forward-compatible in both directions; the `PROTOCOL_VERSION` bump this
    /// ships with is owed to the three new REQUEST variants beside it, not to
    /// this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<crate::event::ProjectListing>,
    /// PRD #819 M2: the answer to [`AttachRequest::ResolveProject`]. `None` on
    /// every other response, and on a refusal. Additive + optional on the same
    /// basis as [`Self::projects`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<crate::event::ResolvedProject>,
    /// PRD #1885: the answer to [`AttachRequest::ProjectTrustState`] and
    /// [`AttachRequest::ApproveProjectTrust`]. `None` on every other response
    /// and on a refusal. Additive + optional, like [`Self::project`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_trust: Option<crate::project_trust::ProjectTrustView>,
    /// PRD #819 M2 / issue #1045: the answer to
    /// [`AttachRequest::PrepareOrchestration`]. `None` on every other response,
    /// and on a preparation that failed — a failed preparation publishes
    /// nothing and starts no roles. Additive + optional on the same basis as
    /// [`Self::projects`].
    ///
    /// Filled **only** for the new op; the legacy op is answered on
    /// [`Self::workflow_prepared`] instead ([`Self::prepared`] picks the
    /// field). A reader should go through [`Self::into_prepared_orchestration`],
    /// which accepts either.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestration_prepared: Option<crate::event::PreparedOrchestration>,
    /// **Legacy** name of [`Self::orchestration_prepared`]: the answer to
    /// [`AttachRequest::PrepareWorkflow`], and the only field a client built
    /// before #1045 reads. Filled only for that op, and read by this build only
    /// as the fallback in [`Self::into_prepared_orchestration`] — which is what
    /// keeps a new client working against a daemon built before #1045. Retire
    /// it with [`CAP_PREPARE_WORKFLOW`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_prepared: Option<crate::event::PreparedOrchestration>,
    /// PRD #819 M2/M5: explicit capability advertisement on the
    /// [`AttachRequest::Hello`] reply.
    ///
    /// Each entry is a stable string naming one op this build's dispatch
    /// accepts and answers; see [`DAEMON_CAPABILITIES`]. Unknown strings are
    /// ignored by a reader, so the set can grow without a bump.
    ///
    /// **Absence means "this daemon does not tell you", which a client must
    /// treat as "withhold" — never as "proceed".** It is the only safe reading:
    /// an older daemon omits the field entirely, and it is indistinguishable
    /// from a newer one that chose to.
    ///
    /// It is **compatibility metadata, NOT authentication.** A daemon controls
    /// its own replies and can therefore claim anything; what this buys is a
    /// stable answer to "will this op parse over there", in place of
    /// string-matching serde's `unknown variant …` message — which is not a
    /// stability contract. Nothing may branch on that error text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<String>>,
    /// Issue #801: the contract breaks this build declares — [`CONTRACT_BREAKS`],
    /// verbatim — so a peer can classify compatibility from the **contract**
    /// instead of from where a git tag happens to sit in the commit graph.
    ///
    /// Populated on every [`Self::hello`], unconditionally and with nothing to
    /// withhold: unlike [`Self::capabilities`], which is a per-platform claim
    /// about which verbs this build answers, this is a flat statement of which
    /// declared breaks this build is on the far side of. There is no build for
    /// which the honest answer is "I would rather not say".
    ///
    /// **Absence is NOT "withhold" here, and that is the one place this field's
    /// rule differs from the capability set's.** A reply without it comes from a
    /// build that predates the field, and is read as being at this build's
    /// declared contract — an assumption about which builds can reach that arm,
    /// not a deduction from an empty baseline (this list does not ship empty).
    /// [`ContractComparison::Undeclared`] is the only place that reading is
    /// made; it carries the argument for it and the residual it costs.
    ///
    /// Additive and optional, so no [`PROTOCOL_VERSION`] bump: an older client
    /// ignores the extra key and an older daemon omits it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_breaks: Option<Vec<String>>,
    /// Issue #770: the orchestration ROLE registrations the daemon is holding
    /// in memory, populated on the [`AttachRequest::ListAgents`] reply.
    ///
    /// `daemon stop` reads it as a second data-loss guard beside the
    /// managed-agent one: those maps have no persistence path, so stopping the
    /// daemon destroys them, and any agent that survives the restart can never
    /// delegate again. Riding `ListAgents` rather than a new request is what
    /// keeps this compatible in both directions — a daemon predating the field
    /// omits it (`None`), and the client then applies exactly today's
    /// agent-only guard; an older client ignores the extra key. Additive and
    /// optional, so no [`PROTOCOL_VERSION`] bump.
    ///
    /// `Some(vec![])` and `None` are deliberately distinct: the first is a new
    /// daemon reporting that it holds no roles, the second is a daemon that
    /// cannot answer the question at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestration_roles: Option<Vec<crate::state::OrchestrationRoleRecord>>,
    /// Issue #1965: the orchestration roles whose agent exited on its own and
    /// whose pane nobody closed yet ([`crate::agent_pty::AgentPtyRegistry::ended_roles`]),
    /// with how each pane ended and the last lines it showed. Populated on the
    /// [`AttachRequest::ListAgents`] reply, beside the live records that no
    /// longer list them, so a client can show which role died and why instead
    /// of dropping it.
    ///
    /// Additive and optional, so no [`PROTOCOL_VERSION`] bump: an older client
    /// ignores the key, and a client reading an older daemon's reply gets
    /// `None` and shows what it showed before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_roles: Option<Vec<crate::ended_role::EndedRole>>,
    /// Issue #1637: the agents whose hooks run a `dot-agent-deck` older than
    /// this daemon (or that this deck could not install hooks for, issue
    /// #1157), with what to do about each. Set on the [`AttachRequest::Hello`]
    /// and [`AttachRequest::SubscribeEventsWithSnapshot`] replies, so a client
    /// learns it on connect and again on every reconnect; a change mid-session
    /// arrives as [`crate::event::BroadcastMsg::HookBinaryNotice`].
    ///
    /// Additive and optional, so no [`PROTOCOL_VERSION`] bump: an older client
    /// ignores the key and an older daemon omits it. `Some(vec![])` is a daemon
    /// reporting nothing to show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_binary_notices: Option<Vec<crate::hook_binary::HookBinaryNotice>>,
    /// Issue #2330: the daemon's pending in-deck approval requests. Set on the
    /// [`AttachRequest::Hello`], [`AttachRequest::SubscribeEventsWithSnapshot`]
    /// and [`AttachRequest::DenyTrustRequest`] replies of a daemon that
    /// advertises [`CAP_TRUST_REQUESTS`], so a client attaching after a refusal
    /// still shows it; a change mid-session arrives as
    /// [`crate::event::BroadcastMsg::TrustRequests`].
    ///
    /// Additive and optional, so no [`PROTOCOL_VERSION`] bump.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust_requests: Option<TrustRequestList>,
    /// Issue #887: this daemon's registered-schedule revision
    /// ([`crate::scheduler::Scheduler::revision`]), populated on the
    /// [`AttachRequest::ListAgents`] reply.
    ///
    /// **A change notice, not schedule data.** A client that keys a
    /// project-list refresh on what it can observe about the daemon's world
    /// cannot observe schedules — nothing schedule-shaped reaches the desktop —
    /// so registering a schedule in a directory the daemon has nothing else
    /// running in silently added a project no automatic re-list could catch
    /// (issue #887). One monotonic integer closes that without putting any
    /// schedule's contents on a wire that carries none.
    ///
    /// Rides `ListAgents` for the same reason [`Self::orchestration_roles`]
    /// does: the client polling that reply is exactly the client that needs
    /// this, so it costs no extra round trip. Additive and optional, so no
    /// [`PROTOCOL_VERSION`] bump — a daemon predating it omits it and the client
    /// keeps exactly today's behaviour (the manual Refresh button, which was
    /// always the remedy and stays one).
    ///
    /// **Comparable only against itself, and only within one connection.** It
    /// counts from 0 on every daemon start, so a client must read it as "differs
    /// from the last value I saw on this connection", never as an ordering
    /// between daemons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_revision: Option<u64>,
    /// Issue #1049: why an [`AttachRequest::StopDaemon`] was refused. Set only
    /// on that verb's refusal, alongside `ok = false` and an `error` carrying
    /// the same refusal as one line.
    ///
    /// Additive and optional, so it needs no `PROTOCOL_VERSION` bump of its own
    /// (the verb it answers is what moved the wire shape). `None` from a daemon
    /// that answered `StopDaemon` at all cannot happen today; a client should
    /// still treat `ok = false` with no `stop_refusal` as an ordinary error and
    /// show `error`, because that is what a future refusal for some unrelated
    /// reason would look like.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_refusal: Option<StopDaemonRefusal>,
    /// PRD #1223 M1: the answer to [`AttachRequest::ListDirectories`]. `None` on
    /// every other response, and on a refusal. Additive + optional, and the
    /// request it answers is capability-gated, so neither moves
    /// [`PROTOCOL_VERSION`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directories: Option<crate::directory_listing::DirectoryListing>,
    /// PRD #1223 M2: the answer to [`AttachRequest::NewAgentOptions`]. `None` on
    /// every other response. Additive + optional on the same basis as
    /// [`Self::directories`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_agent_options: Option<crate::new_agent_options::NewAgentOptions>,
    /// PRD #1487: the answer to [`AttachRequest::RestartDaemon`]. `None` on
    /// every other response. Set on refusals too, beside `ok = false` and a
    /// one-line `error`, so a client that knows nothing of this field still
    /// shows something true. Additive + optional, and the request it answers is
    /// capability-gated, so neither moves [`PROTOCOL_VERSION`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart: Option<RestartDaemonReply>,
    /// PRD #1487: a random identity minted once per daemon process
    /// ([`daemon_instance_id`]), on the live daemon's `Hello` reply only — the
    /// static `daemon hello` probe and the plain [`Self::hello`] constructor
    /// leave it `None`, because they are not a running daemon.
    ///
    /// An upgrade records it before asking the daemon to restart and accepts a
    /// successor only when the identity has changed, so the old daemon still
    /// answering with the same build is never mistaken for its replacement.
    /// Equal identities mean the same process; it carries no other meaning and
    /// is not an authenticator. `None` is a daemon that predates the field (or
    /// could not read OS randomness), and the upgrade then falls back to its
    /// older rule. Additive and optional, so no [`PROTOCOL_VERSION`] bump: an
    /// older client ignores the key and an older daemon omits it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// Issue #1760: a service manager started this daemon and starts it again
    /// after a failure-status exit (`crate::daemon_restart::Supervisor`), on the
    /// live daemon's `Hello` reply only. A local restart onto a new build then
    /// asks for [`RestartSuccessor::Installed`], so the daemon hands back to its
    /// service instead of stopping it. Additive: `false` is omitted, and is what
    /// an older daemon's reply reads as, so no [`PROTOCOL_VERSION`] bump.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supervised: bool,
    /// PRD #1666 S3: this deck's id, the 8-character token in every inbox
    /// address and message id (`m-<deck>-…`), on the live daemon's `Hello`
    /// reply only. It is persisted in the daemon's state directory, so it is the
    /// same across restarts and for every daemon sharing that directory.
    /// Additive and optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deck_id: Option<String>,
    /// PRD #1666 S3: the answer to [`AttachRequest::ListInbox`]. `None` on every
    /// other response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox_messages: Option<Vec<crate::inbox::MessageSummary>>,
    /// PRD #1666 §6.4: the answer to [`AttachRequest::InboxRetry`] and
    /// [`AttachRequest::InboxCancel`]. `None` on every other response.
    /// Additive and optional, and the requests it answers are
    /// capability-gated, so neither moves [`PROTOCOL_VERSION`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox_action: Option<InboxActionReply>,
    /// PRD #1631: why an [`AttachRequest::AnswerQuestion`] was refused, so a
    /// client never branches on `error` text. `None` on success and on every
    /// other response. Unlike [`Self::close_agents`], an answer refusal is
    /// answered `ok: false` with this field set: `ok: true` means the answer
    /// was delivered, and that is what
    /// [`crate::daemon_client::DaemonClient::answer_question_while`] reads
    /// first. Additive + optional, and the request it answers is
    /// capability-gated, so neither moves [`PROTOCOL_VERSION`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_refusal: Option<crate::question::AnswerRefusal>,
    /// PRD #1258: the answer to [`AttachRequest::HostMetrics`]. `None` on every
    /// other response, and on a refusal. Additive + optional, and the request
    /// it answers is capability-gated, so neither moves [`PROTOCOL_VERSION`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_metrics: Option<HostMetrics>,
    /// PRD #2374: the answer to [`AttachRequest::ListAgentCards`]. Additive
    /// and optional; the request is capability-gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_cards: Option<crate::agent_cards::AgentCardList>,
    /// PRD #2374: the answer to [`AttachRequest::AgentCardCatalog`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_catalog: Option<crate::card_catalog::ResolvedCatalog>,
    /// PRD #2374: the answer to [`AttachRequest::InvokeCardAction`]; a
    /// refusal is `ok: true` with `outcome: "refused"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_action: Option<crate::agent_cards::CardActionResult>,
    /// Issue #2399: the answer to [`AttachRequest::InvokeCardActionBatch`],
    /// one outcome per entry; an entry that fails leaves `ok` true. Additive
    /// and optional; the request is capability-gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_action_batch: Option<crate::agent_cards::CardBatchResult>,
    /// Issue #2399 (PR #2491 scope extension): the answer to
    /// [`AttachRequest::CardCatalogEdit`], the editable catalog after the
    /// edit (or as read). Additive and optional; the request is
    /// capability-gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_catalog_edit: Option<crate::card_catalog::EditableCardCatalog>,
    /// PRD #2557: the answer to [`AttachRequest::ListFleetViews`]. Additive
    /// and optional; the request is capability-gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fleet_views: Option<crate::fleet_view_store::FleetViewList>,
    /// PRD #2557: the answer to [`AttachRequest::RequestFleetView`]. Additive
    /// and optional; the request is capability-gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fleet_view_request: Option<crate::fleet_view_store::FleetViewRequestResult>,
    /// PRD #2557: the answer to [`AttachRequest::FleetControl`]; a refusal is
    /// `ok: false` with the reason. Additive and optional; the request is
    /// capability-gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fleet_control: Option<crate::fleet_view_store::FleetControlResult>,
    /// Issue #2616: the answer to [`AttachRequest::SendFleetViewMessage`]:
    /// the inbox message the user's message went in. A refusal is `ok: false` with
    /// the reason. Additive and optional; the request is capability-gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fleet_view_message: Option<crate::fleet_view_store::FleetControlResult>,
    /// PRD #1666 part 3 (Q35-15): the `e2e` build's answer to
    /// [`AttachRequest::E2eComposerControl`]'s `fence-status`. Compiled into
    /// that build alone, which is the only one that can ask for it.
    #[cfg(feature = "e2e")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer_fence: Option<ComposerFenceStatus>,
    /// PRD #1666 part 3 (Q35-20a): the `e2e` build's answer to
    /// [`AttachRequest::E2eComposerControl`]'s `frontier-enqueue` and
    /// `frontier-status`. Compiled into that build alone.
    #[cfg(feature = "e2e")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer_frontier: Option<ComposerFrontierStatus>,
    /// PRD #1666 part 3 (Q35-20): the `e2e` build's answer to
    /// [`AttachRequest::E2eComposerControl`]'s read-only `epoch`.
    #[cfg(feature = "e2e")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer_epoch: Option<ComposerEpochStatus>,
    /// PRD #1666 part 3 (Q35-20): the `e2e` build's answer to the read-only
    /// `observer-status`.
    #[cfg(feature = "e2e")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer_observer: Option<ComposerObserverStatus>,
    /// PRD #1666 part 3 (Q35-20): the `e2e` build's answer to
    /// `probe-request[:retry|:lapse]`.
    #[cfg(feature = "e2e")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer_probe: Option<ComposerProbeStatus>,
    /// PRD #1666 part 3 (Q35-22): the `e2e` build's
    /// [`AttachRequest::E2eComposerControl`] answer to `binding-status`.
    #[cfg(feature = "e2e")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer_binding: Option<ComposerBindingStatus>,
    /// PRD #1666 part 3 (Q105b.2): the `e2e` build's answer to the writer
    /// controls, `writer-hold`, `writer-go`, `writer-fault:…` and
    /// `writer-status`.
    #[cfg(feature = "e2e")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer_writer: Option<ComposerWriterStatus>,
    /// PRD #1666 part 3 (Q105b.2): the `e2e` build's answer to
    /// `schedule-advance:<ms>` and `schedule-status`.
    #[cfg(feature = "e2e")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer_schedule: Option<ComposerScheduleStatus>,
    /// PRD #1589: the answer to [`AttachRequest::CloseAgents`]. `None` on every
    /// other response. A refusal is a report, answered `ok: true`; `ok: false`
    /// is reserved for a request the daemon could not process at all. Additive
    /// and optional, and the request it answers is capability-gated, so no
    /// [`PROTOCOL_VERSION`] bump.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_report: Option<CloseReport>,
    /// PRD #1666 part 3, round 5: the answer to [`AttachRequest::ListOutcomes`].
    /// `None` on every other response, and on a refusal. Additive and
    /// optional, and its request is capability-gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deck_outcomes: Option<crate::report_recovery::DeckOutcomes>,
    /// Issue #1947: the answer to [`AttachRequest::AddressedMessage`]. `None` on
    /// every other response. A refusal is a report on an `ok` response.
    /// Additive and optional, and its request is capability-gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addressed_message: Option<crate::orchestrator_address::AddressedMessageReport>,
    /// PRD #1790 stage 2: the answer to [`AttachRequest::ListInterruptedWork`].
    /// `None` on every other response. Additive and optional, and its request
    /// is capability-gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted_work: Option<crate::interrupted_work::InterruptedList>,
    /// PRD #1790 stage 2: the answer to [`AttachRequest::ShowInterrupted`].
    /// Additive and optional, and its request is capability-gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted_item: Option<crate::interrupted_work::InterruptedShow>,
    /// PRD #1790 stage 2: the answer to [`AttachRequest::ReclaimInterrupted`].
    /// Additive and optional, and its request is capability-gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted_reclaim: Option<crate::interrupted_work::ReclaimOutcome>,
    /// PRD #1790 stage 2: the answer to [`AttachRequest::DismissInterrupted`].
    /// Additive and optional, and its request is capability-gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted_dismiss: Option<crate::interrupted_work::DismissOutcome>,
    /// PRD #1790 stage 3: the answer to [`AttachRequest::RestoreInterrupted`].
    /// Additive and optional, and its request is capability-gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted_restore: Option<crate::interrupted_work::RestoreOutcome>,
    /// PRD #1790 stage 3: the answer to
    /// [`AttachRequest::StartOverInterrupted`]. Additive and optional, and its
    /// request is capability-gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted_start_over: Option<crate::interrupted_work::StartOverOutcome>,
}

/// PRD #1487: this daemon process's identity for [`AttachResponse::instance_id`]
/// — 16 bytes of OS randomness, hex-encoded, minted on first use and fixed for
/// the life of the process. An `exec` into a successor mints a new random one;
/// the kernel fallback below does not (G-fix7: it keeps its pid and start time
/// across an `exec`).
///
/// PRD #1666 part 2 (G-fix6): when OS randomness is unavailable, the identity
/// is the kernel's own name for this process ([`process_identity`]), and where
/// there is none the process has no identity at all. The daemon checks this at
/// startup ([`try_daemon_instance_id`]) and refuses to start without one, so a
/// running daemon always names itself. This accessor is for code that runs
/// after that check, or in a test, and panics in a process that has none.
pub fn daemon_instance_id() -> &'static str {
    try_daemon_instance_id()
        .unwrap_or_else(|reason| panic!("this process has no daemon identity: {reason}"))
}

/// PRD #1790 decision D4: why [`AttachRequest::SendSavedTask`] is refused
/// before anything is looked up, or `None`: a caller claim (an agent's
/// request), and, review R6 / audit A3, a request that names no daemon
/// process or another one than `ours`.
pub(crate) fn send_saved_task_refusal(
    from_agent: bool,
    instance: Option<&str>,
    ours: Option<&str>,
) -> Option<&'static str> {
    if from_agent {
        return Some(crate::interrupted_work::restore_refusal_sentence(
            crate::interrupted_work::RestoreRefusal::AgentCaller,
        ));
    }
    match (instance, ours) {
        (Some(theirs), Some(ours)) if theirs == ours => None,
        _ => Some(crate::interrupted_work::SAVED_TASK_OTHER_PROCESS),
    }
}

/// PRD #1666 part 2 (G-fix6): [`daemon_instance_id`], or why this process
/// cannot have one — OS randomness failed, and so did the platform's process
/// identity. Minted once; every call answers the same.
pub fn try_daemon_instance_id() -> Result<&'static str, &'static str> {
    static ID: std::sync::OnceLock<Result<String, String>> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let mut bytes = [0u8; 16];
        mint_instance_id(
            getrandom::fill(&mut bytes).ok().map(|()| bytes),
            process_identity,
        )
    })
    .as_ref()
    .map(String::as_str)
    .map_err(String::as_str)
}

/// [`try_daemon_instance_id`]'s choice: the random bytes hex-encoded when there
/// are some, and `fallback` otherwise.
fn mint_instance_id(
    random: Option<[u8; 16]>,
    fallback: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    match random {
        Some(bytes) => Ok(bytes.iter().map(|b| format!("{b:02x}")).collect()),
        None => fallback(),
    }
}

/// PRD #1666 part 2 (G-fix6): this process's identity without randomness.
///
/// On Linux it is the kernel's boot id (`/proc/sys/kernel/random/boot_id`, new
/// on every boot), this process's pid, and its start time in clock ticks since
/// boot (field 22 of `/proc/self/stat`) — [`process_identity_of`]. It tells a
/// daemon from a successor started as a new process in the same pid namespace:
/// within a boot a live pid names one process, and a process given a recycled
/// pid starts at a later tick unless the pid space wraps within one tick;
/// across boots the boot id differs. No wall clock is read, so a clock step
/// cannot repeat it.
///
/// G-fix7, what it does not tell apart: an `exec` keeps the pid and the start
/// time, so a daemon that execs into a successor names the same identity; and
/// two pid namespaces on one boot can hold equal local pids started at the
/// same tick. The daemon does not re-exec itself; a daemon replaced across pid
/// namespaces behind one socket is not covered by this fallback.
///
/// Elsewhere (macOS, Windows) this build reads no such source, and answers
/// why. That is reached only when OS randomness itself has failed: the daemon
/// then refuses to start rather than name itself with a value a successor
/// could repeat, since the gated interactive clients, the TUI and the desktop
/// app, would refuse to act on its unnamed agents anyway.
fn process_identity() -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        let boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .map_err(|e| format!("OS randomness failed and the boot id is unreadable: {e}"))?;
        let stat = std::fs::read_to_string("/proc/self/stat")
            .map_err(|e| format!("OS randomness failed and /proc/self/stat is unreadable: {e}"))?;
        process_identity_of(&boot_id, std::process::id(), &stat)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(
            "OS randomness failed, and this platform offers this build no other \
             process identity"
                .to_string(),
        )
    }
}

/// [`process_identity`] from its inputs: the boot id, the pid, and the text of
/// `/proc/<pid>/stat`, whose start time is the 20th field after the
/// parenthesised command name (which may itself hold spaces and parentheses,
/// so the fields are counted from its last `)`). The `boot-` prefix keeps it
/// apart from the 32 hex characters of a random identity. Only Linux reads
/// these inputs; the tests run it on every platform.
#[cfg(any(target_os = "linux", test))]
fn process_identity_of(boot_id: &str, pid: u32, stat: &str) -> Result<String, String> {
    let boot_id = boot_id.trim();
    if boot_id.is_empty() {
        return Err("OS randomness failed and the boot id is empty".to_string());
    }
    let start_ticks = stat
        .rsplit_once(')')
        .and_then(|(_, fields)| fields.split_whitespace().nth(19))
        .and_then(|ticks| ticks.parse::<u64>().ok())
        .ok_or_else(|| {
            "OS randomness failed and this process's start time is unreadable".to_string()
        })?;
    Ok(format!("boot-{boot_id}-pid-{pid}-start-{start_ticks}"))
}

/// Issue #1045: which spelling of the prepare verb a request used, or a client
/// is about to send.
///
/// The two spellings are one verb — [`AttachRequest::PrepareOrchestration`] and
/// its legacy [`AttachRequest::PrepareWorkflow`] — and this names the three
/// things that differ between them on the wire: the op, the capability that
/// licenses it, and the response field its answer rides on. Deriving all three
/// from one value is what stops the daemon answering one spelling under the
/// other's field, and a client sending one spelling on the strength of the
/// other's capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrepareSpelling {
    /// `prepare-orchestration`, answered on
    /// [`AttachResponse::orchestration_prepared`].
    Orchestration,
    /// `prepare-workflow`, answered on [`AttachResponse::workflow_prepared`].
    /// Retire with [`CAP_PREPARE_WORKFLOW`].
    LegacyWorkflow,
}

impl PrepareSpelling {
    /// The capability a daemon advertises when it answers this spelling.
    pub fn capability(self) -> &'static str {
        match self {
            Self::Orchestration => CAP_PREPARE_ORCHESTRATION,
            Self::LegacyWorkflow => CAP_PREPARE_WORKFLOW,
        }
    }

    /// The request, in this spelling. The fields are the same for both.
    pub fn request(
        self,
        path: String,
        orchestration: String,
        task: String,
        config_revision: Option<String>,
    ) -> AttachRequest {
        match self {
            Self::Orchestration => AttachRequest::PrepareOrchestration {
                path,
                orchestration,
                task,
                config_revision,
            },
            Self::LegacyWorkflow => AttachRequest::PrepareWorkflow {
                path,
                orchestration,
                task,
                config_revision,
            },
        }
    }
}

impl AttachRequest {
    /// Issue #1045: the prepare spelling this request is, or `None` for every
    /// other verb.
    pub fn prepare_spelling(&self) -> Option<PrepareSpelling> {
        match self {
            Self::PrepareOrchestration { .. } => Some(PrepareSpelling::Orchestration),
            Self::PrepareWorkflow { .. } => Some(PrepareSpelling::LegacyWorkflow),
            _ => None,
        }
    }
}

impl AttachResponse {
    /// Issue #1045: a successful preparation, answered under the response
    /// field that matches the spelling it was asked in — so a client that sent
    /// `prepare-workflow` finds its answer on `workflow_prepared`, the only
    /// field it knows, and one that sent `prepare-orchestration` finds it on
    /// `orchestration_prepared`. Exactly one of the two is set.
    pub fn prepared(
        prepared: crate::event::PreparedOrchestration,
        spelling: PrepareSpelling,
    ) -> Self {
        let mut resp = Self::ok();
        match spelling {
            PrepareSpelling::Orchestration => resp.orchestration_prepared = Some(prepared),
            PrepareSpelling::LegacyWorkflow => resp.workflow_prepared = Some(prepared),
        }
        resp
    }

    /// Issue #1045: the preparation this reply carries, under either field
    /// name — [`Self::orchestration_prepared`] first, then the legacy
    /// [`Self::workflow_prepared`], so a reply from a daemon built before #1045
    /// reads the same as one from this build.
    pub fn into_prepared_orchestration(self) -> Option<crate::event::PreparedOrchestration> {
        self.orchestration_prepared.or(self.workflow_prepared)
    }

    pub fn ok() -> Self {
        Self {
            ok: true,
            ..Default::default()
        }
    }
    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(msg.into()),
            ..Default::default()
        }
    }
    pub fn agents(ids: Vec<String>) -> Self {
        Self {
            ok: true,
            agents: Some(ids),
            ..Default::default()
        }
    }
    /// Build a list-agents response that populates *both* the legacy
    /// `agents` field (just ids) and the new `agent_records` field (ids
    /// plus captured pane env). The dual shape is what keeps older
    /// clients reading just `agents` working alongside newer clients
    /// preferring `agent_records`.
    pub fn agent_records(records: Vec<AgentRecord>) -> Self {
        let ids = records.iter().map(|r| r.id.clone()).collect();
        Self {
            ok: true,
            agents: Some(ids),
            agent_records: Some(records),
            ..Default::default()
        }
    }
    pub fn with_id(id: String) -> Self {
        Self {
            ok: true,
            id: Some(id),
            ..Default::default()
        }
    }
    /// PRD #76 M2.21: protocol-version handshake reply. `version` is the
    /// daemon's [`PROTOCOL_VERSION`]; the client compares it against its own.
    ///
    /// PRD #103 M1.1: also carries the daemon's compiled-in `DAD_BUILD_ID`
    /// so the laptop can detect handler-code skew (same protocol version,
    /// different commit / dirty tree) the protocol version alone can't
    /// catch.
    pub fn hello(version: u32) -> Self {
        Self {
            ok: true,
            server_version: Some(version),
            // `local_build_id()` returns the compile-time
            // `env!("DAD_BUILD_ID")` in production; integration tests
            // (PRD #103 M4.2) inject a synthetic value via the
            // `DOT_AGENT_DECK_BUILD_ID_OVERRIDE` env var so they can
            // simulate same-tag / different-commit skew without
            // rebuilding the binary.
            build_version: Some(crate::build_id::local_build_id()),
            // PRD #161 M1.1: also advertise the daemon's compiled-in
            // `DAD_VERSION` (the semver tag, e.g. `0.31.1`). Always known at
            // compile time like `build_version`, so it rides every hello
            // reply — including the static `daemon hello` CLI probe. Additive
            // and optional; a future option B classifies on this field.
            daemon_version: Some(crate::build_id::local_daemon_version()),
            // Issue #801: the contract signal rides every hello reply, including
            // the static `daemon hello` CLI probe — a compile-time constant with
            // no registry to consult, exactly like the two fields above it.
            contract_breaks: Some(CONTRACT_BREAKS.iter().map(|b| (*b).to_string()).collect()),
            ..Default::default()
        }
    }

    /// PRD #161 M1.1: attach a running-agent summary to a handshake reply.
    /// The daemon's `Hello` handler calls this with a snapshot of the live
    /// registry so the client's restart prompt / connect nudge can name the
    /// agents that recycling the daemon would stop. Static probes that have
    /// no registry (the `daemon hello` CLI) leave `running_agents` as `None`.
    pub fn with_running_agents(mut self, summary: RunningAgentsSummary) -> Self {
        self.running_agents = Some(summary);
        self
    }

    /// PRD #819 M2/M5: advertise [`DAEMON_CAPABILITIES`] on a handshake reply.
    /// The live daemon's `Hello` handler calls this; the static `daemon hello`
    /// CLI probe and the plain [`Self::hello`] constructor leave the field
    /// `None`, which a client reads as "withhold" — see [`Self::capabilities`].
    pub fn with_capabilities(mut self) -> Self {
        self.capabilities = Some(DAEMON_CAPABILITIES.iter().map(|c| c.to_string()).collect());
        self
    }

    /// PRD #1487: name this daemon process on a handshake reply
    /// ([`Self::instance_id`]). Only the live daemon's `Hello` handler calls
    /// it. A process with no identity, which the daemon refuses to start as
    /// ([`try_daemon_instance_id`]), names none, and a client then sends no
    /// action aimed at an agent it listed.
    pub fn with_instance_id(mut self) -> Self {
        self.instance_id = try_daemon_instance_id().ok().map(str::to_string);
        self
    }
}

// ---------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------

/// Bind the attach socket and return the listener, ready for `serve_attach`.
/// Cleans up any stale socket file before binding. Split from `run_attach_server`
/// so callers (notably tests) can synchronously confirm the listener is ready
/// to accept connections before spawning the async serve loop — this removes
/// the bind/accept readiness race that the old probe-and-retry pattern was
/// papering over.
pub fn bind_attach_listener(path: &Path) -> io::Result<IpcListener> {
    // PRD #163 M4: only where the endpoint *is* a filesystem path. A `\\.\pipe\`
    // name has no inode to go stale, and `remove_file` on one would fail rather
    // than clean anything up — see `platform::ipc::remove_stale_endpoint`.
    // PRD #741 M3: LOCAL by construction — this binds the daemon's own listener,
    // so the address is this machine's. A remote deck's address must never reach
    // an unlink; the presence argument is what makes that a stated fact rather
    // than an assumption the platform boolean used to bury.
    crate::platform::ipc::remove_stale_endpoint(
        crate::platform::ipc::LOCAL_ENDPOINT_PRESENCE,
        path,
    )?;
    // PRD #42 M2: `IpcListener::bind` does the umask-before-bind dance and the
    // defense-in-depth 0o600 restate that used to live here as a separate
    // `set_permissions` call, so the bound endpoint is owner-only unchanged.
    IpcListener::bind(path)
}

/// Accept-loop half of the attach server. Runs until the listener errors out
/// or the future is dropped. Pairs with `bind_attach_listener`.
///
/// `event_tx` is the daemon-wide `BroadcastMsg` broadcast (PRD #76
/// M2.17 for hook events; extended in M2.19 to also carry delegate
/// signals). It is held here so each accepted connection can call
/// `subscribe()` if the client opens a `SubscribeEvents` stream. The
/// cost of holding a `Sender` with zero subscribers is negligible —
/// `send` only succeeds when at least one `Receiver` exists.
pub async fn serve_attach(
    listener: IpcListener,
    registry: Arc<AgentPtyRegistry>,
    event_tx: broadcast::Sender<BroadcastMsg>,
) -> io::Result<()> {
    // Discard counter and use an empty state so callers that don't care
    // about idle shutdown or daemon-side orchestration don't need to
    // construct either. The daemon's main path uses
    // [`serve_attach_with_counter`] with its real state.
    use std::sync::atomic::AtomicUsize;
    use tokio::sync::RwLock;
    let dummy_count = Arc::new(AtomicUsize::new(0));
    let dummy_state: SharedState = Arc::new(RwLock::new(crate::state::AppState::default()));
    // No-counter callers (tests, the local daemon_client fallback) don't drive
    // the scheduler; hand them an empty stand-in so `ReloadSchedules`/`RunNow`
    // resolve against an empty registry rather than needing a real one.
    let dummy_scheduler = Arc::new(crate::scheduler::Scheduler::with_stderr_notifier());
    let dummy_reuse = crate::spawn::new_reuse_registry();
    let dummy_worktrees = crate::worktree::new_worktree_registry();
    serve_attach_with_counter(
        listener,
        registry,
        event_tx,
        dummy_count,
        dummy_state,
        None,
        dummy_scheduler,
        dummy_reuse,
        dummy_worktrees,
    )
    .await
}

/// PRD #93 M1.2 variant of [`serve_attach`] that maintains `client_count`
/// across the lifetime of each accepted connection. The daemon's idle
/// monitor reads this count alongside the PTY registry size to decide when
/// the daemon may exit (both must be zero for the configured idle window).
///
/// The counter is incremented immediately after `accept` returns and
/// decremented in the per-connection task's exit branch (panic or not — the
/// `tokio::spawn` future is wrapped so the decrement always runs).
#[allow(clippy::too_many_arguments)]
pub async fn serve_attach_with_counter(
    listener: IpcListener,
    registry: Arc<AgentPtyRegistry>,
    event_tx: broadcast::Sender<BroadcastMsg>,
    client_count: Arc<std::sync::atomic::AtomicUsize>,
    state: SharedState,
    shutdown: Option<Arc<tokio::sync::Notify>>,
    scheduler: Arc<crate::scheduler::Scheduler>,
    reuse_registry: crate::spawn::ReuseRegistry,
    worktree_registry: crate::worktree::WorktreeRegistry,
) -> io::Result<()> {
    // PRD #1487: a server started this way records no install, so a
    // `restart-daemon` it is sent can drain (`ClientSpawns`) but never resolves
    // a successor to spawn (`Installed` is refused as `target-unresolvable`).
    // `run_daemon_with` passes the daemon's own control through
    // [`serve_attach_with_restart`].
    serve_attach_with_restart(
        listener,
        registry,
        event_tx,
        client_count,
        state,
        shutdown,
        scheduler,
        reuse_registry,
        worktree_registry,
        Arc::new(crate::daemon_restart::RestartControl::default()),
    )
    .await
}

/// [`serve_attach_with_counter`] plus the daemon's PRD #1487
/// [`crate::daemon_restart::RestartControl`], shared by every connection so
/// restart requests serialise across clients and the accepted successor reaches
/// `run_daemon_with`.
#[allow(clippy::too_many_arguments)]
pub async fn serve_attach_with_restart(
    listener: IpcListener,
    registry: Arc<AgentPtyRegistry>,
    event_tx: broadcast::Sender<BroadcastMsg>,
    client_count: Arc<std::sync::atomic::AtomicUsize>,
    state: SharedState,
    shutdown: Option<Arc<tokio::sync::Notify>>,
    scheduler: Arc<crate::scheduler::Scheduler>,
    reuse_registry: crate::spawn::ReuseRegistry,
    worktree_registry: crate::worktree::WorktreeRegistry,
    restart: Arc<crate::daemon_restart::RestartControl>,
) -> io::Result<()> {
    use std::sync::atomic::Ordering;
    use tokio::sync::Notify;
    // Issue #454: this is one of the two seams that first hold BOTH the
    // registry and the daemon's own `AppState`, so it is where the admission
    // check learns to ask the registry who this daemon owns. Without it,
    // `AppState::apply_event` falls back to the pane set alone and every
    // lifecycle report from an ordinary daemon-spawned pane is dropped as
    // unowned. Idempotent — `run_daemon_with` installs the same registry.
    //
    // Weakly — see the same call in `crate::daemon::run_daemon_with` for the
    // reference cycle a strong reference closes. `registry` is this function's
    // own argument and outlives the loop below, so the oracle stays answerable
    // for as long as the server runs.
    {
        let ownership: Arc<dyn crate::state::AgentOwnership> = registry.clone();
        state
            .write()
            .await
            .set_agent_ownership(Arc::downgrade(&ownership));
    }
    // PRD #93 round-2 reviewer REV-1: the same Notify the registry uses for
    // spawn/close/exit transitions also fires on every attach-counter
    // transition. The daemon's edge-triggered idle monitor waits on it, so
    // a brief detach+reconnect wakes the monitor before any timer can fire.
    // Cloned once per accepted connection — `notify_one` is cheap and tokio
    // Notify stores a permit if no waiter is registered, so a signal sent
    // between the monitor's loop iterations isn't lost.
    let change_notify: Arc<Notify> = registry.change_notify();
    // PRD #1258: one host sample per attach server, shared by every connection
    // so a cache hit holds across clients and reconnects.
    let host_metrics = Arc::new(crate::host_metrics::HostMetricsCache::new());
    // Issue #1794: an accept error that concerns one connection or a passing
    // shortage (EMFILE, ECONNABORTED, ...) is retried after a capped delay;
    // only an error about the listener itself ends the server.
    let mut backoff = crate::attach_recovery::AcceptBackoff::default();
    loop {
        match listener.accept().await {
            Ok(stream) => {
                backoff.after_success();
                let registry = registry.clone();
                let event_tx = event_tx.clone();
                let counter = client_count.clone();
                let state = state.clone();
                let notify = change_notify.clone();
                let shutdown = shutdown.clone();
                let scheduler = scheduler.clone();
                let reuse_registry = reuse_registry.clone();
                let worktree_registry = worktree_registry.clone();
                let restart = restart.clone();
                let host_metrics = host_metrics.clone();
                tokio::spawn(async move {
                    // RAII guard: increments on creation, decrements on drop,
                    // so a `handle_connection` task that panics or is dropped
                    // still releases its slot in the client count. Without
                    // the guard, an unwinding task would leak a slot and
                    // keep the daemon alive past the idle threshold.
                    //
                    // The guard also signals `change_notify` on drop so the
                    // edge-triggered idle monitor wakes immediately on
                    // disconnect (PRD #93 round-2 reviewer REV-1).
                    struct ClientGuard {
                        counter: Arc<std::sync::atomic::AtomicUsize>,
                        notify: Arc<Notify>,
                    }
                    impl Drop for ClientGuard {
                        fn drop(&mut self) {
                            self.counter.fetch_sub(1, Ordering::SeqCst);
                            self.notify.notify_one();
                        }
                    }
                    counter.fetch_add(1, Ordering::SeqCst);
                    // Signal the increment too so the monitor cancels any
                    // pending shutdown timer the moment a fresh client
                    // connects, not after the next decrement.
                    notify.notify_one();
                    let _guard = ClientGuard {
                        counter: counter.clone(),
                        notify: notify.clone(),
                    };
                    if let Err(e) = handle_connection(
                        stream,
                        registry,
                        event_tx,
                        state,
                        shutdown,
                        scheduler,
                        reuse_registry,
                        worktree_registry,
                        restart,
                        host_metrics,
                        None,
                    )
                    .await
                    {
                        warn!("attach protocol connection error: {e}");
                    }
                });
            }
            Err(e) => match backoff.after_error(&e) {
                Some(delay) => tokio::time::sleep(delay).await,
                None => {
                    error!("attach accept failed: {e}");
                    return Err(e);
                }
            },
        }
    }
}

/// Bind the attach socket and serve protocol connections forever. Cleans up
/// any stale socket file before binding. Runs until the listener errors out
/// or the future is dropped.
pub async fn run_attach_server(
    path: &Path,
    registry: Arc<AgentPtyRegistry>,
    event_tx: broadcast::Sender<BroadcastMsg>,
) -> io::Result<()> {
    let listener = bind_attach_listener(path)?;
    info!("Attach protocol listening on {}", path.display());
    serve_attach(listener, registry, event_tx).await
}

/// PRD #93 M1.2 counter-aware sibling of [`run_attach_server`]. The daemon
/// loop uses this so the idle monitor sees attached-client transitions in
/// real time.
pub async fn run_attach_server_with_counter(
    path: &Path,
    registry: Arc<AgentPtyRegistry>,
    event_tx: broadcast::Sender<BroadcastMsg>,
    client_count: Arc<std::sync::atomic::AtomicUsize>,
    state: SharedState,
) -> io::Result<()> {
    let listener = bind_attach_listener(path)?;
    info!("Attach protocol listening on {}", path.display());
    let dummy_scheduler = Arc::new(crate::scheduler::Scheduler::with_stderr_notifier());
    let dummy_reuse = crate::spawn::new_reuse_registry();
    let dummy_worktrees = crate::worktree::new_worktree_registry();
    serve_attach_with_counter(
        listener,
        registry,
        event_tx,
        client_count,
        state,
        None,
        dummy_scheduler,
        dummy_reuse,
        dummy_worktrees,
    )
    .await
}

/// PRD #1666 part 3 (Q35-15): a fence's counts, the `e2e` build's
/// `fence-status` answer.
#[cfg(feature = "e2e")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerFenceStatus {
    pub fenced: bool,
    pub held_ops: usize,
    pub held_bytes: usize,
    pub full_waiters: usize,
}

/// PRD #1666 part 3 (Q35-20): a generation's input epoch, the `e2e` build's
/// read-only `epoch` answer (R3 §3.1's numbers).
#[cfg(feature = "e2e")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerEpochStatus {
    pub epoch: u64,
    pub observed: u64,
    pub last_foreign: u64,
}

/// PRD #1666 part 3 (Q35-20): a generation's observer, the `e2e` build's
/// read-only `observer-status` answer, and `observer-hold`'s and
/// `observer-go`'s: its writer scope, `pending`, `closed` or `open`, and
/// (Q105b.2) its records and pass barrier. The records' fields are read in
/// one hold of their lock, the barrier's in one hold of its own.
#[cfg(feature = "e2e")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerObserverStatus {
    pub scope: String,
    /// Q105b.2: whether `observer-hold` holds the observer's passes.
    #[serde(default)]
    pub passes_held: bool,
    /// Q105b.2: how many passes the observer thread has finished.
    #[serde(default)]
    pub passes: u64,
    /// Q105b.2: whether a pass is running now. Held and not running: the
    /// observer is quiet, and no pass can start until `observer-go`.
    #[serde(default)]
    pub pass_running: bool,
    /// Q105b.2: the records' EC policy, `hold` or `authority`.
    #[serde(default)]
    pub records_policy: String,
    /// Q105b.2: the most records kept.
    #[serde(default)]
    pub records_cap: usize,
    /// Q105b.2: the records kept now.
    #[serde(default)]
    pub records_retained: usize,
    /// Q105b.2: whether any observation ever reached the records; once it
    /// has, `records-policy` and `records-cap` are refused for good.
    #[serde(default)]
    pub records_observed: bool,
    /// Q105b.2: observations the record cap dropped, by their decision.
    #[serde(default)]
    pub cap_dropped: ComposerCapDrops,
    /// How many records' exit drains have run (each record's first drain,
    /// complete or given up), read in the same hold as the records.
    #[serde(default)]
    pub drains: u64,
    /// The latest exit drains (at most `record::DRAINS_KEPT`), oldest first:
    /// a test waits for its helper's entry here, not for a finished pass,
    /// to know that record drained (the S-20e follow-up review's U2-1).
    #[serde(default)]
    pub drained: Vec<ComposerDrained>,
}

/// One record's exit drain in [`ComposerObserverStatus::drained`]: the
/// helper's pid and start ticks, whether every channel was read, its
/// decision and report as the drain read them, and whether the segments
/// read the ending as `WaitUnknown`. The drain and the segments' settlement
/// of it are one hold of the generation's lock, so an entry here is a
/// settled drain.
#[cfg(feature = "e2e")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerDrained {
    pub pid: u32,
    pub start: u64,
    pub complete: bool,
    /// `armed`, `unarmed`, `tool`, `unknown`, or `none`.
    pub decision: String,
    /// `none`, `done-clean`, `done-survivors`, `done-unknown`,
    /// `spawn-failed` or `unrecognised`.
    pub report: String,
    /// The ending reads as `WaitUnknown`; it doesn't show that a cut-off
    /// was applied to anything held.
    pub wait_unknown: bool,
}

/// PRD #1666 part 3 (Q105b.2): observations a generation's record cap
/// dropped, counted by the decision each named; `undecided` named none.
#[cfg(feature = "e2e")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerCapDrops {
    pub undecided: u64,
    pub armed: u64,
    pub unarmed: u64,
    pub tool: u64,
    pub unknown: u64,
}

/// How long `observer-hold` waits for a pass already running to finish
/// before answering that it hasn't (Q105b.2). Linux only, as its one user
/// `e2e_composer_observer_control` is: under `e2e` on macOS it was dead code
/// and failed CLAUDE.md rule 2's clippy there.
#[cfg(all(feature = "e2e", target_os = "linux"))]
const OBSERVER_HOLD_BOUND: Duration = Duration::from_secs(30);

/// PRD #1666 part 3 (Q105b.2): `agent`'s observer status, read and
/// changing nothing; `None` with no records attached or once retired.
#[cfg(feature = "e2e")]
fn composer_observer_status(
    registry: &Arc<AgentPtyRegistry>,
    agent: &str,
) -> Option<ComposerObserverStatus> {
    use crate::composer_probe::record::{Decision, EcPolicy, Report, ScopeState, Tree};
    let records = registry
        .composer_input(agent)
        .and_then(|input| input.records_for_e2e())?;
    #[cfg(target_os = "linux")]
    let passes = registry
        .composer_observer(agent)
        .map(|observer| observer.passes_for_e2e())
        .unwrap_or_default();
    #[cfg(target_os = "linux")]
    let (passes_held, pass_running, passes) = (passes.held, passes.running, passes.finished);
    #[cfg(not(target_os = "linux"))]
    let (passes_held, pass_running, passes) = (false, false, 0);
    let w = records.witness;
    Some(ComposerObserverStatus {
        scope: match records.scope {
            ScopeState::Closed => "closed",
            ScopeState::Pending => "pending",
            ScopeState::Open(_) => "open",
        }
        .to_string(),
        passes_held,
        passes,
        pass_running,
        records_policy: match records.policy {
            EcPolicy::Hold => "hold",
            EcPolicy::Authority => "authority",
        }
        .to_string(),
        records_cap: records.cap,
        records_retained: records.retained,
        records_observed: w.observed,
        cap_dropped: ComposerCapDrops {
            undecided: w.cap_dropped_undecided,
            armed: w.cap_dropped_armed,
            unarmed: w.cap_dropped_unarmed,
            tool: w.cap_dropped_tool,
            unknown: w.cap_dropped_unknown,
        },
        drains: w.drains,
        drained: w
            .drained()
            .map(|d| ComposerDrained {
                pid: d.key.pid,
                start: d.key.start,
                complete: d.complete,
                decision: match d.decision {
                    Some(Decision::Armed) => "armed",
                    Some(Decision::Unarmed) => "unarmed",
                    Some(Decision::Tool) => "tool",
                    Some(Decision::Unknown) => "unknown",
                    None => "none",
                }
                .to_string(),
                report: match d.report {
                    Report::None => "none",
                    Report::Done(Tree::Clean) => "done-clean",
                    Report::Done(Tree::Survivors) => "done-survivors",
                    Report::Done(Tree::Unknown) => "done-unknown",
                    Report::SpawnFailed { .. } => "spawn-failed",
                    Report::Unrecognised => "unrecognised",
                }
                .to_string(),
                wait_unknown: d.wait_unknown,
            })
            .collect(),
    })
}

/// The status as an `ok` answer, or the refusal.
#[cfg(feature = "e2e")]
fn composer_observer_answer(registry: &Arc<AgentPtyRegistry>, agent: &str) -> AttachResponse {
    match composer_observer_status(registry, agent) {
        Some(status) => AttachResponse {
            ok: true,
            composer_observer: Some(status),
            ..Default::default()
        },
        None => AttachResponse::err("e2e-composer-control: no observer on that pane"),
    }
}

/// PRD #1666 part 3 (Q105b.2): a generation's PTY writer thread under the
/// `e2e` build's controls. `held`: `writer-hold` is in force; `parked`: the
/// thread is waiting at it with a job dequeued; `dequeued`: jobs the thread
/// has taken off its queue; `failed_writes`: writes the fault plan failed.
#[cfg(feature = "e2e")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerWriterStatus {
    pub held: bool,
    pub parked: bool,
    pub dequeued: u64,
    pub failed_writes: usize,
}

/// PRD #1666 part 3 (Q105b.2): a generation's probe schedule, the `e2e`
/// build's `schedule-advance` and `schedule-status` answer, read at the
/// answer: whether an attempt is due, the failures in a row and `broken`.
#[cfg(feature = "e2e")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerScheduleStatus {
    pub due: bool,
    pub failures: u32,
    pub broken: bool,
}

/// PRD #1666 part 3 (Q35-20): what a probe request did, the `e2e` build's
/// `probe-request` answer: `not_due`, `refused`, `written` or `taken_back`.
#[cfg(feature = "e2e")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerProbeStatus {
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// PRD #1666 part 3 (Q35-22): a generation's binding, the `e2e` build's
/// read-only `binding-status` answer: its permission as settled so far
/// (`pending`, `armable` or `inert`) and why discovery refused its
/// candidate, if it did. Reading it settles nothing.
#[cfg(feature = "e2e")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerBindingStatus {
    pub generation: u64,
    pub permission: String,
    #[serde(default)]
    pub reason: Option<String>,
}

/// PRD #1666 part 3 (Q35-20a): a drain-frontier request, the `e2e` build's
/// `frontier-enqueue` and `frontier-status` answer. `state` is `pending`,
/// `taken` or `missing`; `offset` is set when it is `taken`.
#[cfg(feature = "e2e")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerFrontierStatus {
    pub request_id: u64,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
}

#[cfg(feature = "e2e")]
impl ComposerFrontierStatus {
    fn of(request: &crate::composer_probe::frontier::Request) -> Self {
        use crate::composer_probe::record::FrontierOutcome;
        let (state, offset) = match request.outcome() {
            None => ("pending", None),
            Some(FrontierOutcome::Taken { offset }) => ("taken", Some(offset)),
            Some(FrontierOutcome::Missing) => ("missing", None),
        };
        Self {
            request_id: request.id(),
            state: state.to_string(),
            offset,
        }
    }
}

/// PRD #1666 part 3 (Q35-14b, Q35-15): answer
/// [`AttachRequest::E2eComposerControl`] for `pane_id`'s current
/// generation. `fence` closes the generation's fence gate at its output
/// offset as of now, writing nothing; `release` re-checks the captured target
/// as a release does and submits what the fence held, in order; `fence-status`
/// reads its counts. Each is refused unless `generation` is the pane's
/// current one, so a retired generation can't release its successor.
/// `publish` and `withdraw` go to the generation's observer.
/// `frontier-enqueue` asks the generation's reader for a drain frontier
/// through the queue a `Clean` report uses, and `frontier-status:<id>` reads
/// one back, writing nothing (Q35-20a).
#[cfg(feature = "e2e")]
async fn e2e_composer_control(
    registry: &Arc<AgentPtyRegistry>,
    state: &SharedState,
    pane_id: &str,
    generation: u64,
    operation: &str,
) -> AttachResponse {
    if operation == "frontier-enqueue" || operation.starts_with("frontier-status:") {
        return e2e_composer_frontier(registry, pane_id, generation, operation);
    }
    if operation.starts_with("writer-")
        || operation.starts_with("schedule-")
        || operation.starts_with("records-")
        || operation.starts_with("attach-")
    {
        return e2e_composer_q105b_control(registry, pane_id, generation, operation);
    }
    if matches!(operation, "epoch" | "observer-status" | "binding-status")
        || operation.starts_with("probe-request")
    {
        return e2e_composer_probe_control(registry, pane_id, generation, operation).await;
    }
    if !matches!(operation, "fence" | "release" | "fence-status") {
        return e2e_composer_observer_control(registry, pane_id, generation, operation).await;
    }
    let Some(agent) = registry
        .pane_current_agent_id(pane_id)
        .filter(|agent| *agent == generation.to_string())
    else {
        return AttachResponse::err("e2e-composer-control: not the pane's current generation");
    };
    let Some((gate, writer)) = registry.composer_fence(&agent) else {
        return AttachResponse::err("e2e-composer-control: not the pane's current generation");
    };
    match operation {
        "fence" => {
            if gate.fence() {
                AttachResponse::ok()
            } else {
                AttachResponse::err("e2e-composer-control: the generation retired")
            }
        }
        "release" => {
            let w = writer.lock().await;
            // Core §8.1: the captured target is still the pane's live owner
            // and writable, checked under the writer as the attach loop's
            // re-validation is. Its exit is checked first, by
            // `release_fence` itself, for this caller and any other (Q35-15
            // fix, R-U2-02).
            let owner = registry.pane_current_agent_id(pane_id).as_deref() == Some(agent.as_str());
            let target = if !owner {
                Err("stale")
            } else if state.read().await.pane_writable(pane_id) != crate::event::Writable::Live {
                Err("history-only")
            } else {
                Ok(())
            };
            w.release_fence(target);
            AttachResponse::ok()
        }
        _ => {
            let status = gate.status();
            AttachResponse {
                ok: true,
                composer_fence: Some(ComposerFenceStatus {
                    fenced: status.fenced,
                    held_ops: status.held_ops,
                    held_bytes: status.held_bytes,
                    full_waiters: status.full_waiters,
                }),
                ..Default::default()
            }
        }
    }
}

/// PRD #1666 part 3 (Q35-20a): the frontier half of
/// [`e2e_composer_control`], refused unless `generation` is the pane's
/// current one.
#[cfg(feature = "e2e")]
fn e2e_composer_frontier(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    generation: u64,
    operation: &str,
) -> AttachResponse {
    let Some(input) = registry
        .pane_current_agent_id(pane_id)
        .filter(|agent| *agent == generation.to_string())
        .and_then(|agent| registry.composer_input(&agent))
    else {
        return AttachResponse::err("e2e-composer-control: not the pane's current generation");
    };
    let request = match operation.strip_prefix("frontier-status:") {
        None => input.request_frontier(generation, None),
        Some(id) => match id.parse().ok().and_then(|id| input.frontier().get(id)) {
            Some(request) => request,
            None => return AttachResponse::err("e2e-composer-control: no such frontier request"),
        },
    };
    AttachResponse {
        ok: true,
        composer_frontier: Some(ComposerFrontierStatus::of(&request)),
        ..Default::default()
    }
}

/// PRD #1666 part 3 (Q105b.2): the controls S-20b and S-20c asked for, each
/// refused unless `generation` is the pane's current one. None writes a byte,
/// arms, releases or completes anything itself. The writer and attach
/// controls withhold, fail or reorder what the production path does
/// ([`crate::e2e_controls`]); `schedule-advance` makes the schedule's own
/// tick due sooner, and the attempt it then starts goes through admission as
/// any does; `records-policy:authority` selects a policy production does not
/// run, so what a generation does under it is not production behaviour.
///
/// - `writer-hold` / `writer-go`: park the generation's PTY writer thread
///   before its next job, and let it go on; `writer-status` reads it.
/// - `writer-fault:jobs=<any|answer>,skip=<K>,accept=<N>`: after `K`
///   matching jobs (an answer is one job per key entry it writes), the PTY
///   takes `N` more bytes of matching jobs, counted by what it took, and then
///   fails each matching write; `writer-fault:off` clears it.
/// - `schedule-advance:<ms>`: the probe schedule's pending wait ends `ms`
///   earlier, as if that much time passed; `schedule-status` reads it.
/// - `records-policy:<hold|authority>`, `records-cap:<n>`: this generation's
///   EC policy and record cap, only before any observation ever reached its
///   records; `observer-status` reads them back.
/// - `attach-degrade-peer-watch:<client_id>`, `attach-end-output:<client_id>`:
///   that client's attach connections stop watching their peer, and their
///   output tasks end (Q15-1).
#[cfg(feature = "e2e")]
fn e2e_composer_q105b_control(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    generation: u64,
    operation: &str,
) -> AttachResponse {
    let Some(input) = registry
        .pane_current_agent_id(pane_id)
        .filter(|agent| *agent == generation.to_string())
        .and_then(|agent| registry.composer_input(&agent))
    else {
        return AttachResponse::err("e2e-composer-control: not the pane's current generation");
    };
    let writer = || {
        let w = input.writer_e2e();
        AttachResponse {
            ok: true,
            composer_writer: Some(ComposerWriterStatus {
                held: w.is_held(),
                parked: w.parked(),
                dequeued: w.dequeued(),
                failed_writes: w.failed_writes(),
            }),
            ..Default::default()
        }
    };
    let unknown = || AttachResponse::err("e2e-composer-control: unknown operation");
    let (op, arg) = operation.split_once(':').unwrap_or((operation, ""));
    match op {
        "writer-hold" => {
            input.writer_e2e().hold();
            writer()
        }
        "writer-go" => {
            input.writer_e2e().go();
            writer()
        }
        "writer-status" => writer(),
        "writer-fault" => {
            let plan = if arg == "off" {
                None
            } else {
                match crate::e2e_controls::FaultPlan::parse(arg) {
                    Some(plan) => Some(plan),
                    None => return unknown(),
                }
            };
            input.writer_e2e().set_faults(plan);
            writer()
        }
        "schedule-advance" | "schedule-status" => {
            let by = if op == "schedule-advance" {
                match arg.parse() {
                    Ok(ms) => Duration::from_millis(ms),
                    Err(_) => return unknown(),
                }
            } else {
                Duration::ZERO
            };
            match input.advance_schedule_for_e2e(by, std::time::Instant::now()) {
                Some((due, failures, broken)) => AttachResponse {
                    ok: true,
                    composer_schedule: Some(ComposerScheduleStatus {
                        due,
                        failures,
                        broken,
                    }),
                    ..Default::default()
                },
                None => AttachResponse::err("e2e-composer-control: no probe schedule"),
            }
        }
        "records-policy" | "records-cap" => {
            use crate::composer_probe::record::EcPolicy;
            let result = if op == "records-policy" {
                let policy = match arg {
                    "hold" => EcPolicy::Hold,
                    "authority" => EcPolicy::Authority,
                    _ => return unknown(),
                };
                input.configure_records_for_e2e(Some(policy), None)
            } else {
                match arg.parse() {
                    Ok(cap) => input.configure_records_for_e2e(None, Some(cap)),
                    Err(_) => return unknown(),
                }
            };
            match result {
                Ok(()) => AttachResponse::ok(),
                Err(why) => AttachResponse::err(format!("e2e-composer-control: {why}")),
            }
        }
        "attach-degrade-peer-watch" | "attach-end-output" if !arg.is_empty() => {
            let control = crate::e2e_controls::attach_control(arg);
            if op == "attach-end-output" {
                control.end_output();
            } else {
                control.degrade_peer_watch();
            }
            AttachResponse::ok()
        }
        _ => unknown(),
    }
}

/// PRD #1666 part 3 (Q35-20): the probe half of [`e2e_composer_control`],
/// refused unless `generation` is the pane's current one. `epoch` and
/// `observer-status` read and change nothing. `probe-request`, with
/// `:retry` or `:lapse`, asks the production probe path
/// ([`AgentPtyRegistry::composer_probe`]): the generation's own schedule,
/// admission when scheduled and at the writer's arm section, the claim, the
/// arm and its undo. It manufactures no record, ignores no permission and
/// publishes or fences nothing itself.
#[cfg(feature = "e2e")]
async fn e2e_composer_probe_control(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    generation: u64,
    operation: &str,
) -> AttachResponse {
    let Some(agent) = registry
        .pane_current_agent_id(pane_id)
        .filter(|agent| *agent == generation.to_string())
    else {
        return AttachResponse::err("e2e-composer-control: not the pane's current generation");
    };
    match operation {
        "epoch" => {
            let Some(input) = registry.composer_input(&agent) else {
                return AttachResponse::err(
                    "e2e-composer-control: not the pane's current generation",
                );
            };
            let epoch = input.epoch();
            AttachResponse {
                ok: true,
                composer_epoch: Some(ComposerEpochStatus {
                    epoch: epoch.epoch(),
                    observed: epoch.observed(),
                    last_foreign: epoch.last_foreign(),
                }),
                ..Default::default()
            }
        }
        "observer-status" => composer_observer_answer(registry, &agent),
        #[cfg(not(target_os = "linux"))]
        "binding-status" => AttachResponse::err("e2e-composer-control: no observer on that pane"),
        #[cfg(target_os = "linux")]
        "binding-status" => match registry.composer_observer(&agent) {
            Some(observer) => {
                use crate::composer_probe::Permission;
                let (permission, reason) = observer.binding_status_for_e2e();
                AttachResponse {
                    ok: true,
                    composer_binding: Some(ComposerBindingStatus {
                        generation,
                        permission: match permission {
                            Permission::Pending => "pending",
                            Permission::Armable => "armable",
                            Permission::Inert(_) => "inert",
                        }
                        .to_string(),
                        reason,
                    }),
                    ..Default::default()
                }
            }
            None => AttachResponse::err("e2e-composer-control: no observer on that pane"),
        },
        _ => {
            use crate::agent_pty::{ProbeAsk, ProbeOutcome};
            let ask = match operation {
                "probe-request" => ProbeAsk::First,
                "probe-request:retry" => ProbeAsk::Retry,
                "probe-request:lapse" => ProbeAsk::Lapse,
                _ => return AttachResponse::err("e2e-composer-control: unknown operation"),
            };
            let (outcome, reason) = match registry.composer_probe(pane_id, &agent, ask).await {
                ProbeOutcome::NotDue => ("not_due", None),
                ProbeOutcome::Refused(why) => ("refused", Some(why)),
                ProbeOutcome::Written => ("written", None),
                ProbeOutcome::TakenBack => ("taken_back", None),
                ProbeOutcome::Unavailable => {
                    return AttachResponse::err(
                        "e2e-composer-control: no probe-capable generation on that pane",
                    );
                }
            };
            AttachResponse {
                ok: true,
                composer_probe: Some(ComposerProbeStatus {
                    outcome: outcome.to_string(),
                    reason,
                }),
                ..Default::default()
            }
        }
    }
}

/// PRD #1666 part 3 (Q35-14b): the observer half of
/// [`e2e_composer_control`], off the executor.
#[cfg(all(feature = "e2e", target_os = "linux"))]
async fn e2e_composer_observer_control(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    generation: u64,
    operation: &str,
) -> AttachResponse {
    use crate::composer_probe::observe::ControlOp;
    let op = match operation {
        "publish" => Some(ControlOp::Publish),
        "withdraw" => Some(ControlOp::Withdraw),
        "observer-hold" | "observer-go" => None,
        _ => return AttachResponse::err("e2e-composer-control: unknown operation"),
    };
    let Some((agent, observer)) = registry
        .pane_current_agent_id(pane_id)
        .filter(|agent| op.is_some() || *agent == generation.to_string())
        .and_then(|agent| Some((agent.clone(), registry.composer_observer(&agent)?)))
    else {
        return AttachResponse::err("e2e-composer-control: no installed generation on that pane");
    };
    // Q105b.2: the observer's pass barrier, for the generation named only.
    // A hold answers once no pass is running, so none can run until a go.
    let Some(op) = op else {
        let hold = operation == "observer-hold";
        let held = tokio::task::spawn_blocking(move || {
            observer.hold_passes_for_e2e(hold, OBSERVER_HOLD_BOUND)
        })
        .await;
        return match held {
            Ok(Ok(_)) => composer_observer_answer(registry, &agent),
            Ok(Err(_)) => AttachResponse::err(
                "e2e-composer-control: a pass still running past the hold's bound",
            ),
            Err(_) => AttachResponse::err("e2e-composer-control: the control failed"),
        };
    };
    match tokio::task::spawn_blocking(move || observer.control(generation, op)).await {
        Ok(Ok(_count)) => AttachResponse::ok(),
        Ok(Err(refusal)) => AttachResponse::err(format!("e2e-composer-control: {refusal:?}")),
        Err(_) => AttachResponse::err("e2e-composer-control: the control failed"),
    }
}

#[cfg(all(feature = "e2e", not(target_os = "linux")))]
async fn e2e_composer_observer_control(
    _registry: &Arc<AgentPtyRegistry>,
    _pane_id: &str,
    _generation: u64,
    _operation: &str,
) -> AttachResponse {
    AttachResponse::err("e2e-composer-control: no editor helper on this platform")
}

/// PRD #1258: answer [`AttachRequest::HostMetrics`] from `cache`.
///
/// The cache decides on the async side whether any blocking work starts, and
/// starts at most one sample at a time, so a hung filesystem cannot pile
/// blocking jobs up behind this verb (audit A1; see
/// [`crate::host_metrics::HostMetricsCache`]). With no sample to answer from
/// within [`crate::host_metrics::HOST_METRICS_SAMPLE_WAIT`], the reply is a
/// generic error the clients show as a failed read.
#[cfg(unix)]
async fn host_metrics_response(
    cache: Arc<crate::host_metrics::HostMetricsCache>,
) -> AttachResponse {
    match cache.read().await {
        Some(metrics) => AttachResponse {
            host_metrics: Some(metrics),
            ..AttachResponse::ok()
        },
        None => AttachResponse::err("host-metrics: no host sample is available yet"),
    }
}

/// Not advertised here — see [`CAP_HOST_METRICS`] — so only a raw sender that
/// skipped the capability check reaches this.
#[cfg(not(unix))]
async fn host_metrics_response(
    _cache: Arc<crate::host_metrics::HostMetricsCache>,
) -> AttachResponse {
    AttachResponse::err("host-metrics is not supported on this platform")
}

/// The orchestration bits of a `StartAgent`'s `TabMembership`, captured before
/// the spawn moves `SpawnOptions` (PRD #93 round-5) and consumed afterwards to
/// populate the daemon-side routing maps. A named struct rather than a tuple
/// because PRD #140 added a fifth member and the positional form stopped being
/// readable at the destructuring site.
struct OrchestrationSpawnMeta {
    /// The orchestration's resolved config name.
    name: String,
    /// This pane's role within the orchestration.
    role_name: String,
    /// Whether this pane is the orchestrator (start) role.
    is_start_role: bool,
    /// Round-11 auditor #C: the tab-wide cwd. No longer part of the routing
    /// identity (issue #463), but still the directory the run-title check
    /// scopes by.
    orchestration_cwd: Option<String>,
    /// PRD #140: the per-tab instance token. Required since issue #463 — the
    /// handler refuses a membership without one before this is built.
    orchestration_id: String,
    /// Issue #555: the run title the client stamped, if any — what the
    /// daemon's uniqueness check resolves and records.
    display_title: Option<String>,
}

impl OrchestrationSpawnMeta {
    /// The routing identity this pane registers under: the per-tab instance
    /// token (PRD #140 M2.0) plus the config name.
    ///
    /// Issue #463: a client predating the token used to fall back to the
    /// round-11 `(name, orchestration_cwd)` tuple, which cannot tell two tabs
    /// of one orchestration in one directory apart. Such a client is no longer
    /// supported and its start is refused with
    /// [`START_ERR_ORCHESTRATION_ID_REQUIRED`], so the token is always there.
    ///
    /// Issue #555: computed BEFORE the spawn (it used to be built after it),
    /// because the run-title check that scopes by it has to run before the
    /// registry insert.
    fn identity(&self) -> crate::state::OrchestrationIdentity {
        crate::state::OrchestrationIdentity {
            id: self.orchestration_id.clone(),
            name: self.name.clone(),
        }
    }

    /// The tab-wide orchestration cwd, falling back to `StartAgent.cwd` for a
    /// client that sends none. The run-title check's directory.
    fn orchestration_cwd(&self, cwd: Option<&str>) -> String {
        self.orchestration_cwd
            .clone()
            .or_else(|| cwd.map(str::to_string))
            .unwrap_or_default()
    }
}

/// Issue #463 test seam: whether this daemon serves an orchestration start with
/// no `orchestration_id` the way a daemon before #463 did, instead of refusing
/// it. The only way an L2 test can put such a record in front of a real TUI —
/// the state a current TUI meets when it reattaches to an older daemon still
/// running an old client's orchestration — is a daemon that accepted the start.
///
/// `false` in every build without the `e2e` feature, whatever the environment
/// says: `cfg!` folds the read away there, so no release binary can be told to
/// serve the retired shape. Under `e2e` it is opt-in per process with
/// `DOT_AGENT_DECK_TEST_SERVE_TOKENLESS_ORCHESTRATION=1`. A start it lets
/// through registers no role (`OrchestrationSpawnMeta` needs the token), which
/// is what such a pane looks like to the routing maps of a current daemon.
fn serves_tokenless_orchestration_for_test() -> bool {
    cfg!(feature = "e2e")
        && std::env::var_os("DOT_AGENT_DECK_TEST_SERVE_TOKENLESS_ORCHESTRATION")
            .is_some_and(|v| v == "1")
}

/// Issue #1445: [`AttachRequest::RecordOrchestratorContext`]'s handling — check
/// the report and, if it holds, move the orchestration's recorded context file
/// to the one the re-arm published.
///
/// Three steps, so no file is read under the state lock: the lexical checks
/// and the recorded file come from a read lock
/// ([`crate::state::AppState::rearmed_context_target`]); the two files are
/// compared on a blocking thread — same brief, and the report not older than
/// the recorded file ([`crate::orchestrator_context::compare_rearmed_context`]);
/// and the write lock re-runs the lexical checks and records only if the
/// recorded file is still the one compared against
/// ([`crate::state::AppState::record_rearmed_orchestration_context`]),
/// otherwise the three steps run again against the new file. A report older
/// than the recorded file answers `ok`: it lost a race with a later one, and
/// the record already names the newer file. Its file is kept for deletion at
/// the end under the same write-lock checks
/// ([`crate::state::AppState::keep_older_rearmed_orchestration_context`]),
/// without moving the record. The refusal never echoes the path:
/// it is the client's value, and it failed a check.
async fn record_rearmed_context(
    state: &SharedState,
    pane_id: &str,
    context_path: &str,
) -> Result<(), String> {
    use crate::orchestrator_context::RearmComparison;
    use crate::state::RearmedContextRefusal;
    if !crate::agent_pty::is_valid_pane_id_env(pane_id)
        || !crate::agent_pty::is_valid_orchestration_cwd(context_path)
    {
        return Err("record-orchestrator-context: invalid pane id or context path".into());
    }
    let reported = std::path::PathBuf::from(context_path);
    // An orchestration the daemon holds no file for — every one a TUI opened
    // with `Ctrl+n` — is the routine refusal, so it is not worth a warning.
    let refused = |reason: &dyn std::fmt::Display, routine: bool| {
        if routine {
            tracing::debug!(pane_id, reason = %reason, "not following a re-arm publication");
        } else {
            tracing::warn!(pane_id, reason = %reason, "not following a re-arm publication");
        }
        format!("record-orchestrator-context: {reason}")
    };
    // Each pass compares against the file recorded when it started; a record
    // that moves during the comparison sends it round again, against the new
    // file. Bounded, since every move is a report or a start that won.
    for _ in 0..REARM_RECORD_ATTEMPTS {
        let current = state
            .read()
            .await
            .rearmed_context_target(pane_id, &reported)
            .map_err(|r| refused(&r, r == RearmedContextRefusal::NoRecordedContext))?;
        let mut older = false;
        if current != reported {
            let (compared, candidate) = (current.clone(), reported.clone());
            let comparison = tokio::task::spawn_blocking(move || {
                crate::orchestrator_context::compare_rearmed_context(&compared, &candidate)
            })
            .await;
            match comparison {
                Ok(Ok(RearmComparison::Follows)) => {}
                Ok(Ok(RearmComparison::DifferentBrief)) => {
                    return Err(refused(&"the file carries a different brief", false));
                }
                // A report that lost a race with a later one: the record
                // already names a newer file, which is the outcome wanted, but
                // this file is still the orchestration's own and goes with it
                // at the end (Qodo on PR #1554).
                Ok(Ok(RearmComparison::Older)) => older = true,
                Ok(Err(e)) => {
                    return Err(refused(&format!("could not compare the files: {e}"), false));
                }
                Err(e) => {
                    return Err(refused(
                        &format!("the comparison did not finish: {e}"),
                        false,
                    ));
                }
            }
        }
        if older {
            match state
                .write()
                .await
                .keep_older_rearmed_orchestration_context(pane_id, &reported, &current)
            {
                Ok(_) => {
                    refused(&"a newer file is already recorded", true);
                    return Ok(());
                }
                Err(RearmedContextRefusal::RecordMoved) => continue,
                Err(r) => return Err(refused(&r, false)),
            }
        }
        match state
            .write()
            .await
            .record_rearmed_orchestration_context(pane_id, &reported, &current)
        {
            Ok(changed) => {
                if changed {
                    tracing::info!(
                        pane_id,
                        "the orchestrator's recorded context followed a re-arm"
                    );
                }
                return Ok(());
            }
            Err(RearmedContextRefusal::RecordMoved) => continue,
            Err(r) => return Err(refused(&r, false)),
        }
    }
    Err(refused(&RearmedContextRefusal::RecordMoved, false))
}

/// Issue #1445: how many times [`record_rearmed_context`] compares again after
/// the record moved under it before giving up on the report.
const REARM_RECORD_ATTEMPTS: usize = 4;

/// PRD #82: the subject of the message that carries an orchestrator's role, as
/// the TUI posts it too.
pub(crate) const ORCHESTRATOR_REMIT_SUBJECT: &str = "your role as orchestrator";

/// PRD #82: the daemon's re-arm of an orchestration's coordinator after a
/// compaction or `/clear`, as [`crate::state::AppState::orchestrator_rearm_due`]
/// found it owed. Run off the ingest path, with no lock held on entry.
///
/// It republishes the context file the daemon records for the orchestration
/// as a new per-publish file
/// ([`crate::orchestrator_context::republish_orchestrator_context`]), moves the
/// record to it, and posts the resume line naming it to the coordinator's
/// inbox, bound to the agent generation that reported the compaction, exactly
/// as a client's [`AttachRequest::PostMessage`] with
/// [`crate::inbox_hub::PostOrigin::OrchestratorRemit`] is posted. The inbox then
/// hands it over when the agent next takes messages, which for a compaction is
/// after the summary.
///
/// **The record moves before anything is posted, and only from the file the
/// re-arm read** ([`crate::state::AppState::record_rearmed_orchestration_context`]
/// with that file as `compared`). If something else moved it in between — the
/// orchestration ended, or an older TUI re-armed the same coordinator and
/// reported its own file — this re-arm withdraws the file it published and
/// posts nothing, so it never answers a re-arm that already happened with a
/// second one. Returns the message id it posted, for tests.
pub(crate) async fn rearm_orchestrator(
    state: &SharedState,
    registry: &AgentPtyRegistry,
    rearm: crate::state::OrchestratorRearm,
) -> Option<String> {
    let recorded = rearm.recorded.clone();
    let published = crate::project_resolve::run_bounded(move || {
        crate::orchestrator_context::republish_orchestrator_context(&recorded)
    })
    .await;
    let published = match published {
        Ok(Ok(published)) => published,
        Ok(Err(e)) => {
            tracing::warn!(
                pane_id = %rearm.pane_id,
                path = %rearm.recorded.display(),
                error = %e,
                "orchestrator re-arm: could not republish the recorded context file; \
                 the coordinator's role was not re-sent"
            );
            return None;
        }
        Err(e) => {
            tracing::warn!(
                pane_id = %rearm.pane_id,
                error = %e,
                "orchestrator re-arm: the republish did not run; the coordinator's role was \
                 not re-sent"
            );
            return None;
        }
    };
    let recorded = state.write().await.record_rearmed_orchestration_context(
        &rearm.pane_id,
        &published.context_path,
        &rearm.recorded,
    );
    if let Err(refusal) = recorded {
        tracing::info!(
            pane_id = %rearm.pane_id,
            reason = %refusal,
            "orchestrator re-arm: the recorded context moved while it was republished; \
             withdrawing this re-arm"
        );
        let path = published.context_path;
        let _ = crate::project_resolve::run_bounded(move || {
            crate::orchestrator_context::remove_ended_orchestration_context(&path)
        })
        .await;
        return None;
    }
    let resp = post_message_as(
        "orchestrator-rearm",
        registry,
        &rearm.pane_id,
        Some(rearm.agent_id.as_str()),
        ORCHESTRATOR_REMIT_SUBJECT.to_string(),
        published.prompt,
        None,
        crate::inbox_hub::PostOrigin::OrchestratorRemit,
    );
    if !resp.ok {
        tracing::warn!(
            pane_id = %rearm.pane_id,
            error = resp.error.as_deref().unwrap_or(""),
            "orchestrator re-arm: the coordinator's inbox refused its role"
        );
        return None;
    }
    tracing::info!(
        pane_id = %rearm.pane_id,
        agent_id = %rearm.agent_id,
        path = %published.context_path.display(),
        "orchestrator re-arm: the coordinator's role was re-sent to its inbox"
    );
    resp.id
}

/// One refusal to an [`AttachRequest::RestartDaemon`]: `ok = false`, the
/// message in `error` for a client that knows nothing of the field, and the
/// structured reply beside it.
fn restart_refusal(reason: RestartRefusalReason, message: String) -> AttachResponse {
    let mut resp = AttachResponse::err(format!("restart-daemon refused: {message}"));
    resp.restart = Some(RestartDaemonReply::Refused { reason, message });
    resp
}

/// PRD #1487: the [`AttachRequest::RestartDaemon`] arm. Steps, in order:
///
/// 1. Take the restart lock; a held lock, an accepted restart, or a daemon
///    already shutting down is `InProgress`. Held until step 6, or until an
///    answer that accepts nothing is about to be written
///    ([`answer_without_accepting`]).
/// 2. `Installed` mode: resolve and verify the target. A failure is `Refused`
///    and nothing has been touched — before the live-set check, so nobody is
///    asked to confirm a restart that cannot happen.
/// 3. Reserve, then snapshot what is at stake from the same sources
///    `StopDaemon` reads (audit A2). The reservation is the registry's
///    [admission freeze](AgentPtyRegistry::freeze_admission), which refuses
///    every new agent — a spawn still forking included — refuses a respawn
///    before it touches the pane it would replace, and waits for respawns
///    already refilling a pane, so nothing can join what the snapshot names
///    (re-check R2). A respawn stuck past the freeze's wait is `InProgress`.
///    The snapshot is one read of the role maps beside the registry; the
///    `AppState` guard is released straight after it, never held across a
///    network write (re-check, reviewer R1). A role registered later can only
///    name an agent the snapshot already names, because registration follows
///    the agent's publication and no agent publishes past the freeze.
/// 4. Apply [`crate::daemon_restart::restart_decision`]; ask if it says so.
///    Asking releases the reservation first: what changes while the user
///    decides makes their confirmation stale, and they are asked again.
/// 5. Write `Accepted` — a failed write aborts the restart (`?`), and the
///    reservation is released with nothing stopped.
/// 6. Latch acceptance and record the successor; keep the admission freeze
///    (the drain follows), release the lock.
/// 7. Disclose (#1109): the teardown inventory, then one line naming the target.
/// 8. Drain, then signal shutdown. `run_daemon_with` spawns the successor once
///    the sockets are released.
#[allow(clippy::too_many_arguments)]
async fn handle_restart_daemon(
    stream: &mut IpcStream,
    registry: &Arc<AgentPtyRegistry>,
    state: &SharedState,
    shutdown: Option<&Arc<tokio::sync::Notify>>,
    restart: &Arc<crate::daemon_restart::RestartControl>,
    confirm: Option<RestartStopSet>,
    expected_version: Option<String>,
    mode: RestartSuccessor,
) -> io::Result<()> {
    use crate::daemon_restart::{
        RESTART_VERIFY_TIMEOUT, resolve_restart_target, restart_decision, stop_set,
        verify_restart_target_pinned,
    };

    // 1. A stop claimed after `try_begin` returned is refused with the lock
    // in hand, so that refusal releases it before answering (#1950).
    let in_progress = || {
        warn!("RestartDaemon refused: another restart or shutdown is already under way");
        restart_refusal(
            RestartRefusalReason::InProgress,
            "another restart or shutdown of this daemon is already under way".into(),
        )
    };
    let Some(guard) = restart.try_begin() else {
        return write_resp(stream, &in_progress()).await;
    };
    #[cfg(test)]
    restart
        .checkpoint(crate::daemon_restart::RestartPause::AfterBeginning)
        .await;
    if stop_under_way(registry, restart) {
        return answer_without_accepting(stream, restart, guard, None, &in_progress()).await;
    }

    // 2.
    let (target, to_version) = match mode {
        RestartSuccessor::Installed => {
            let target = match resolve_restart_target(&restart.install().startup_exe) {
                Ok(target) => target,
                Err(reason) => {
                    let message = format!(
                        "could not work out the installed build from the path this daemon \
                         started from ({})",
                        restart.install().startup_exe.display()
                    );
                    warn!(?reason, "RestartDaemon refused: {message}");
                    let resp = restart_refusal(reason, message);
                    return answer_without_accepting(stream, restart, guard, None, &resp).await;
                }
            };
            let check_target = target.clone();
            let check_expected = expected_version.clone();
            let verified = tokio::task::spawn_blocking(move || {
                verify_restart_target_pinned(
                    &check_target,
                    check_expected.as_deref(),
                    RESTART_VERIFY_TIMEOUT,
                )
            })
            .await
            .unwrap_or_else(|e| {
                Err((
                    RestartRefusalReason::TargetDidNotAnswer,
                    format!("checking the installed build failed ({e})"),
                ))
            });
            match verified {
                Ok(verified) => {
                    let version = verified.version.clone();
                    (Some(verified), Some(version))
                }
                Err((reason, message)) => {
                    warn!(?reason, target = %target.display(), "RestartDaemon refused: {message}");
                    let resp = restart_refusal(reason, message);
                    return answer_without_accepting(stream, restart, guard, None, &resp).await;
                }
            }
        }
        RestartSuccessor::ClientSpawns => (None, expected_version.clone()),
    };

    // 3. The freeze first: it waits for respawns already refilling a pane
    // (re-check R2), and nothing may be read before they have. Then one
    // consistent read of the role maps and the registry, released at once —
    // the snapshot is a value from here on, and no role-map change after it
    // can put a role on an agent outside it (re-check, reviewer R1): every
    // role registration follows its agent's publication, and none can publish
    // past the freeze.
    let admission = match registry.freeze_admission().await {
        Ok(admission) => admission,
        Err(crate::agent_pty::RespawnsInFlight) => {
            let message = "an agent of this daemon is being restarted and did not finish in time; \
                           try again once it is back"
                .to_string();
            warn!("RestartDaemon refused: {message}");
            let resp = restart_refusal(RestartRefusalReason::InProgress, message);
            return answer_without_accepting(stream, restart, guard, None, &resp).await;
        }
    };
    // A stop that arrived during the verification or the freeze wins: refuse,
    // having stopped nothing (Qodo 4201244680).
    if stop_under_way(registry, restart) {
        let resp = restart_refusal_for_stop();
        return answer_without_accepting(stream, restart, guard, Some(admission), &resp).await;
    }
    let mut at_stake = {
        let role_maps = state.read().await;
        let roles = role_maps.live_orchestration_roles(registry);
        stop_set(&roles, &registry.agent_records())
    };
    // PRD #1790: what the restart does to each agent, display only (the
    // confirmation compares ids). Read on the blocking pool: it reads the
    // journal.
    {
        let forecaster = Arc::clone(registry);
        let ids: Vec<String> = at_stake.agents.iter().map(|a| a.id.clone()).collect();
        if let Ok(forecasts) = tokio::task::spawn_blocking(move || {
            crate::auto_restore::forecast_registry(&forecaster, &ids)
        })
        .await
        {
            for agent in &mut at_stake.agents {
                agent.comes_back = forecasts.get(&agent.id).copied();
            }
        }
    }

    // 4.
    if let Some(reply) = restart_decision(&at_stake, confirm.as_ref()) {
        let stale = matches!(
            reply,
            RestartDaemonReply::NeedsConfirmation { stale: true, .. }
        );
        warn!(
            agent_count = at_stake.agents.len(),
            role_count = at_stake.roles.len(),
            stale,
            "RestartDaemon needs confirmation; daemon stays up"
        );
        let summary = format!(
            "restart-daemon needs confirmation: it would stop {} agent(s) and {} orchestration \
             role(s){}",
            at_stake.agents.len(),
            at_stake.roles.len(),
            if stale {
                "; what is at stake changed since it was confirmed"
            } else {
                ""
            }
        );
        let mut resp = AttachResponse::err(summary);
        resp.restart = Some(reply);
        return answer_without_accepting(stream, restart, guard, Some(admission), &resp).await;
    }

    #[cfg(test)]
    restart
        .checkpoint(crate::daemon_restart::RestartPause::BeforeAccepting)
        .await;

    // The last moment a stop can still be answered as a refusal.
    if stop_under_way(registry, restart) {
        let resp = restart_refusal_for_stop();
        return answer_without_accepting(stream, restart, guard, Some(admission), &resp).await;
    }

    // 5. A failed write returns here, dropping the reservation: nothing was
    // stopped, and agents may start again.
    let mut resp = AttachResponse::ok();
    resp.restart = Some(RestartDaemonReply::Accepted {
        from_version: env!("DAD_VERSION").to_string(),
        to_version: to_version.clone(),
        successor: mode,
        stopping: at_stake,
    });
    write_resp(stream, &resp).await?;

    #[cfg(test)]
    restart
        .checkpoint(crate::daemon_restart::RestartPause::AfterAccepting)
        .await;

    // 6. The latch and the stop flag share one lock, so a stop that arrived
    // after the check above leaves nothing latched and the daemon just stops:
    // the stop path tears it down and discloses what it stops. The agents this
    // reply named were confirmed by the client, so stopping them is no surprise.
    let shown_target = target
        .as_ref()
        .map(|t| t.path.display().to_string())
        .unwrap_or_default();
    let latched = match target {
        Some(verified) => restart.mark_accepted_verified(verified),
        None => restart.mark_accepted(None),
    };
    admission.keep();
    drop(guard);
    if !latched {
        warn!(
            "RestartDaemon accepted, but the daemon began stopping before the successor was \
             recorded; it stops without starting a successor, and the stop path discloses what \
             it stops"
        );
        return Ok(());
    }

    // 7.
    crate::daemon_stop::log_teardown_inventory(state, registry, "restart-daemon").await;
    match mode {
        RestartSuccessor::Installed => warn!(
            target = %shown_target,
            to_version = to_version.as_deref().unwrap_or(""),
            successor = ?mode,
            "RestartDaemon accepted — restarting onto the installed build; every agent and \
             orchestration role named above was confirmed by the client"
        ),
        RestartSuccessor::ClientSpawns => warn!(
            to_version = to_version.as_deref().unwrap_or(""),
            successor = ?mode,
            "RestartDaemon accepted — stopping so the client can start its own build; every \
             agent and orchestration role named above was confirmed by the client"
        ),
    }

    // 8.
    let registry_for_shutdown = registry.clone();
    tokio::task::spawn_blocking(move || {
        registry_for_shutdown.shutdown_all_graceful(Duration::from_secs(3));
    })
    .await
    .ok();
    if let Some(s) = shutdown {
        s.notify_one();
    } else {
        warn!("RestartDaemon handled but no daemon-shutdown notify wired (likely a test harness)");
    }
    Ok(())
}

/// Whether a stop of this daemon (`StopDaemon`, `KIND_SHUTDOWN` or a signal)
/// has begun, so a restart must not be accepted.
fn stop_under_way(
    registry: &AgentPtyRegistry,
    restart: &crate::daemon_restart::RestartControl,
) -> bool {
    registry.is_shutting_down() || restart.is_stop_requested()
}

fn restart_refusal_for_stop() -> AttachResponse {
    warn!("RestartDaemon refused: the daemon is stopping");
    restart_refusal(
        RestartRefusalReason::InProgress,
        "this daemon is stopping; nothing was restarted".into(),
    )
}

/// Write an answer to a [`AttachRequest::RestartDaemon`] that accepts no
/// restart — `NeedsConfirmation` or a refusal — releasing the reservation and
/// the lock first (#1950). A client may act on the answer the moment it reads
/// it — confirm, or try again — and that request must meet what the daemon is
/// doing, not this finished one: with the lock still held it would be refused
/// as another restart in progress. The reservation goes before the lock, so a
/// freeze the next handler takes is never lifted by this one's drop.
async fn answer_without_accepting(
    stream: &mut IpcStream,
    restart: &crate::daemon_restart::RestartControl,
    guard: tokio::sync::MutexGuard<'_, ()>,
    admission: Option<crate::agent_pty::AdmissionFreeze<'_>>,
    resp: &AttachResponse,
) -> io::Result<()> {
    drop(admission);
    drop(guard);
    let written = write_resp(stream, resp).await;
    #[cfg(test)]
    restart
        .checkpoint(crate::daemon_restart::RestartPause::AfterAnswering)
        .await;
    #[cfg(not(test))]
    let _ = restart;
    written
}

/// PRD #1589 D5: end the dispatched unit `record` belonged to, once its agent
/// is closed and no pane of the unit remains — for an orchestration, once
/// neither the registry nor the role maps in `state` hold any pane of its
/// instance.
pub(crate) async fn end_unit_if_last_pane(
    record: &AgentRecord,
    registry: &Arc<AgentPtyRegistry>,
    state: Option<&SharedState>,
    end_reason: crate::dispatched_units::EndReason,
) {
    let instance = match &record.tab_membership {
        Some(crate::agent_pty::TabMembership::Orchestration {
            orchestration_id: Some(id),
            ..
        }) => Some(id.clone()),
        _ => None,
    };
    let in_state = match (instance.as_deref(), state) {
        (Some(instance), Some(state)) => state
            .read()
            .await
            .pane_orchestration_map
            .values()
            .any(|identity| identity.id == instance),
        _ => false,
    };
    if let Some(unit_id) = registry.note_unit_member_removed(record, in_state, end_reason) {
        tracing::info!(
            unit_id = %unit_id,
            agent_id = %record.id,
            "dispatch: the unit's last pane closed; the unit has ended"
        );
        // PRD #1889: the unit's work closes with it.
        registry.work().unit_ended(&unit_id);
    }
    // PRD #1889: and an orchestration's work closes with its last role pane.
    if let Some(instance) = instance.as_deref()
        && !registry.instance_has_records(instance)
    {
        registry.work().orchestration_ended(instance);
    }
}

/// TEST: a `StartAgent` for a pane named here pauses between its spawn and its
/// seed post — signalling the first `Notify` and waiting on the second — so a
/// test can land the agent's own hook, or fill the deck, in that window. Each
/// entry is taken by the one start that reaches it.
#[cfg(test)]
pub(crate) type SeedPostPause = (String, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
#[cfg(test)]
pub(crate) static SEED_POST_PAUSES: std::sync::Mutex<Vec<SeedPostPause>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
async fn pause_before_seed_post(pane_id: &str) {
    let pause = {
        let mut pauses = SEED_POST_PAUSES.lock().unwrap_or_else(|e| e.into_inner());
        pauses
            .iter()
            .position(|(pane, _, _)| pane == pane_id)
            .map(|at| pauses.remove(at))
    };
    if let Some((_, reached, resume)) = pause {
        reached.notify_one();
        resume.notified().await;
    }
}

/// The whole of [`AttachRequest::StopAgent`] for agent `id`: its pane-scoped
/// cleanup, the stop itself and the dispatched-worktree cleanup or keep. PRD
/// #2374: shared with an agent card's close, so a card's close is the same
/// close the desktop row's Close sends. Answers the outcome — on success, the
/// worktree a keep kept — and the pane hold, which the caller drops once it
/// has answered (issue #454 round 3).
pub(crate) async fn stop_agent_request(
    id: &str,
    keep_worktree: bool,
    registry: &Arc<AgentPtyRegistry>,
    state: &SharedState,
    event_tx: &broadcast::Sender<BroadcastMsg>,
    worktree_registry: &crate::worktree::WorktreeRegistry,
) -> (
    Result<Option<String>, String>,
    Option<crate::agent_pty::PaneCleanupHold>,
) {
    let id = id.to_string();
    // PRD #93 round-5: capture the agent's `pane_id_env` BEFORE
    // close_agent removes the registry entry, so we can clean up
    // the daemon's per-pane role-map entries after a successful
    // close. Without this, a closed pane's role/cwd would linger
    // in the maps and a subsequent `handle_delegate` aimed at
    // that role would still resolve the dead pane.
    // Capture the agent's record once, BEFORE close_agent removes it.
    // `pane_id_env` cleans up the daemon's per-pane role maps; the
    // record's cwd/orchestration-cwd is how the close watcher matches a
    // dispatched agent to its worktree.
    //
    // Issue #454: read it through `agent_record_any`, NOT
    // `agent_records`. The latter filters out an agent whose child has
    // already exited — right for hydration, exactly wrong here, because
    // a common way an agent reaches `StopAgent` is that its child died
    // first and the pane is closed afterwards. Through the filtered list
    // such a record came back `None`, so `pane_id_env` was `None`, so
    // EVERY cleanup step below was skipped: the delegation sweep,
    // the role-map removal,
    // `unregister_pane` and the dispatched-worktree cleanup. And it was
    // skipped permanently — `close_agent` drops the entry in this same
    // handler, so no later call could repair it.
    //
    // Round-2 audit (blocker C): reading a DEAD agent's pane back is
    // what makes the cleanup below reachable at all, and it is also
    // what makes it dangerous — because every step after this lookup is
    // PANE-scoped while the agent being stopped is not. The registry
    // deliberately lets a live agent B reuse the pane a dead agent A
    // left; a `StopAgent(A)` arriving after that (a stale client, or
    // just ordinary lifecycle ordering) would then mark B's pane
    // closing, cancel B's prompt confirmation and every delegation
    // touching it, and `unregister_pane` B's role, cwd, orchestrator
    // marker and routing identity. That is strictly worse than the leak
    // it replaced: before the round-1 fix the filtered lookup found
    // nothing for A and cleanup was skipped, so stale state lingered but
    // no LIVE agent's state was deleted.
    //
    // So the pane travels into the cleanup only while it is still A's to
    // give up: nobody else holds it, or A itself still does. Anything
    // else and A owes the pane nothing — its successor owns it, and
    // owns the cleanup of it too. `close_agent(&id)` below is keyed by
    // registry id and is unaffected either way; it is only the
    // pane-scoped work that is gated. The dispatched-worktree cleanup
    // keeps reading the record directly: it is guarded by its own
    // `worktree_still_in_use` sweep over the live records, which is the
    // same "is anyone else using this?" question asked of a worktree
    // instead of a pane.
    //
    // Round-3 review (blocker 1): that gate is now taken from the
    // registry as a HOLD rather than as a boolean read, for two reasons
    // the first version got wrong. It was asked of
    // `pane_current_agent_id`, which sees only published, non-exited
    // agents — so a successor that had RESERVED the pane and not
    // published yet came back `None` and was read as "nobody holds it".
    // And it was check-then-act: decided here, before a `close_agent`
    // that can spend the full three-second termination grace, and acted
    // on afterwards in `unregister_pane`, so a successor could reserve,
    // spawn, publish and register its whole identity inside the gap only
    // for this handler to delete it. The hold answers both — it sees
    // reservations, and nothing may claim the pane until it is dropped
    // at the end of this arm. See `AgentPtyRegistry::hold_pane_for_cleanup`.
    let stopping_record = registry.agent_record_any(&id);
    let pane_cleanup_hold = stopping_record
        .as_ref()
        .and_then(|r| r.pane_id_env.as_deref())
        .and_then(|pane| registry.hold_pane_for_cleanup(pane, &id));
    let pane_id_env = pane_cleanup_hold
        .as_ref()
        .map(|hold| hold.pane_id().to_string());
    let dispatched_worktree = stopping_record
        .as_ref()
        .and_then(crate::worktree::worktree_of_record);
    // Issue #1958 (F1): a keep is latched HERE, before anything is
    // stopped and whatever else still runs in the tree, by taking the
    // registry entry. The deck's cleanups of a dispatched tree — a
    // stop's, a close's and a failed dispatch's rollback — remove only a
    // tree whose entry they took, so no later one — this stop's, a
    // sibling role's earlier ordinary stop's, a close of an agent started
    // in the same directory afterwards, or the rollback of a dispatch
    // this stop ended while it was starting — removes it. Left to the cleanup after the stop, the keep
    // was lost to whichever of those got there first.
    //
    // If the stop then fails, the agent keeps running in a tree the
    // daemon no longer records: no close removes it, and the user finds
    // and removes it with `dot-agent-deck worktree reclaim`. The entry is
    // not put back — that would hand the tree to the next ordinary close.
    //
    // Round 2: a latch that finds no entry is NOT a keep and is not
    // reported as one. The ordinary cleanups take the entry only once
    // they see nothing running in the tree, so for an agent they saw
    // running there it means an unrecorded tree or one another keep
    // already holds. For an agent whose process had already exited, or
    // one started in the tree after an ordinary stop's cleanup looked,
    // it can also be a tree that cleanup already took for removal; that
    // removal is not undone, and the cleanup that owns it reports what
    // it did.
    let kept_on_request = if keep_worktree {
        let kept = dispatched_worktree
            .as_deref()
            .and_then(|worktree| crate::worktree::keep_on_request(worktree_registry, worktree));
        if kept.is_none() && dispatched_worktree.is_some() {
            tracing::info!(
                agent_id = %id,
                "stop: keep requested, but the deck holds no record of the agent's worktree to keep"
            );
        }
        kept
    } else {
        None
    };
    // PRD #2374: what a card's close reports as kept.
    let kept_path = kept_on_request.as_ref().map(|kept| kept.path.clone());
    // PRD #1589: the teardown itself is shared with `CloseAgents`, which
    // takes the same steps in the same order — see
    // [`stop_agent_steps`]. The existing teardown is unchanged. What the
    // extraction added is the unit-lifecycle end: a stop that removes a
    // dispatched unit's last pane now also ends that unit, which touches
    // only the daemon's in-memory dispatched-units record — nothing a
    // client of this request, older or newer, reads.
    let close_outcome = stop_agent_steps(
        &id,
        stopping_record.as_ref(),
        pane_id_env.as_deref(),
        registry,
        state,
        event_tx,
        crate::dispatched_units::EndReason::Stopped,
    )
    .await;
    let outcome = match close_outcome {
        Ok(()) => {
            // If this agent was dispatched into a worktree, the tab close
            // is its cleanup trigger.
            // But a multi-role orchestration shares ONE worktree across
            // every role pane, so removing it on the first role's close
            // would nuke it under still-live siblings. `close_agent` has
            // already dropped the closing agent, so only when NO live
            // agent still resolves to this worktree was it the LAST one —
            // then `git worktree remove` the worktree (the clone is
            // preserved) and drop the registry entry. The child is already
            // reaped, so the worktree is no longer a live cwd. No-op for
            // ordinary agents and for earlier sibling-role closes.
            // PRD #220: a dispatched worktree that holds uncommitted work
            // is kept. See `RemovalPolicy::KeepIfDirty`.
            //
            // Cleanup runs DETACHED, and the close is answered without
            // waiting for it. The agent is already stopped by this point,
            // so the client's question ("is this pane closed?") is fully
            // answered — while the cleanup is two `git` invocations
            // against a worktree an agent has been working in, and
            // `git status --porcelain` there is seconds, not milliseconds,
            // on a real checkout. Awaiting it held the response past the
            // TUI's 5s `CTRL_W_STOP_TIMEOUT`, so the client gave up,
            // retained the pane "for retry", and the user saw a card that
            // would not go away even though its agent was gone
            // (`dispatch/close/001`).
            if let Some(worktree) = dispatched_worktree {
                let registry = registry.clone();
                let worktree_registry = worktree_registry.clone();
                // Issue #717: the cleanup's verdict is the only
                // authoritative one — it is measured with the agent
                // already reaped, so nothing can change the tree under
                // it — and it lands after the card is gone. Broadcast it
                // so attached TUIs can say what actually happened
                // instead of leaving the user with the dialog's
                // arm-time prediction.
                let event_tx = event_tx.clone();
                // Issue #1958: a keep latched above has nothing left to
                // clean up; its report is broadcast from here, after
                // the stop, once — the same place an ordinary stop's
                // verdict comes from. A stop that ASKED to keep never
                // takes the ordinary removal path, whatever its latch
                // found: a latch that found no entry means another keep
                // already holds the tree, an ordinary cleanup already
                // owns its removal, or the deck never recorded it — and
                // an entry recorded again since is not this stop's to
                // remove. Only a latched keep is reported as one.
                tokio::spawn(async move {
                    registry.pause_point("stop-worktree-cleanup").await;
                    let kept = if keep_worktree {
                        kept_on_request
                    } else {
                        crate::worktree::cleanup_after_stop(
                            &registry.agent_records_for_worktree_cleanup(),
                            &worktree_registry,
                            &worktree,
                        )
                        .await
                    };
                    if let Some(kept) = kept {
                        // Errs only when nothing is subscribed (a
                        // standalone daemon), which is not a failure.
                        let _ = event_tx.send(BroadcastMsg::WorktreeKept(kept));
                    }
                    registry.pause_point("stop-worktree-cleanup-done").await;
                });
            }
            Ok(kept_path)
        }
        Err(msg) => {
            // PRD #126: the close failed, so the agent is still live;
            // `stop_agent_steps` has already rolled the closing mark back.
            // Issue #1958: a keep latched above stands (see there), so
            // it is reported here, the one report it gets.
            if let Some(kept) = kept_on_request {
                let _ = event_tx.send(BroadcastMsg::WorktreeKept(kept));
            }
            Err(msg)
        }
    };
    (outcome, pane_cleanup_hold)
}

/// PRD #1589: the teardown `StopAgent` performs on one agent, shared with
/// `CloseAgents` so the two cannot drift: everything between taking the
/// pane-cleanup hold and answering, minus the dispatched-worktree cleanup —
/// which `StopAgent` runs detached after its quick reply and `CloseAgents`
/// awaits for its report.
///
/// `pane_id_env` is the pane the caller's [`PaneCleanupHold`] authorises
/// cleaning up, `None` when the agent no longer holds a pane it may clean up
/// (its successor owns it); the hold itself stays with the caller, which
/// releases it after this returns. On success the agent's unit, if it was one
/// and this was its last pane, ends with `end_reason`. On failure the closing
/// mark is rolled back and the error returned.
pub(crate) async fn stop_agent_steps(
    id: &str,
    stopping_record: Option<&AgentRecord>,
    pane_id_env: Option<&str>,
    registry: &Arc<AgentPtyRegistry>,
    state: &SharedState,
    event_tx: &broadcast::Sender<BroadcastMsg>,
    end_reason: crate::dispatched_units::EndReason,
) -> Result<(), String> {
    // PRD #126 M1 review (finding 1) / audit (finding 2): open the
    // race-safe close transition BEFORE terminating the child. This
    // atomically marks the pane closing and drops every outstanding
    // delegation that touches it — as the worker AND as the
    // orchestrator. Three defects close here: the old cancellation ran
    // only AFTER `close_agent`, so a timer firing during the bounded
    // SIGTERM-and-reap window injected the very nudge a deliberate close
    // exists to suppress; it was keyed by worker pane only, so closing
    // an ORCHESTRATOR left every worker's timer armed against a pane id
    // a later, unrelated agent could inherit; and it left a window in
    // which a concurrent `handle_delegate` (holding only the state read
    // guard) could arm after the cancellation, leaving a record nothing
    // would remove. Arming is refused while the mark is set.
    if let Some(pane_id) = pane_id_env {
        let dropped = registry.begin_pane_close(pane_id);
        if !dropped.is_empty() {
            tracing::debug!(
                pane_id = %pane_id,
                dropped = dropped.len(),
                "StopAgent: dropped outstanding delegations touching the closing pane"
            );
        }
    }
    // PRD #92 F8 followup (auditor #1): `close_agent` runs the
    // synchronous SIGTERM-with-grace loop in
    // `terminate_child_with_grace_and_wait`, which calls
    // `std::thread::sleep` through the graceful and bounded-reap windows while
    // polling the child's `try_wait`. Calling that from inside the async
    // attach-connection task would block a Tokio worker thread
    // for the duration of the grace window — under load this
    // can starve other connections. Mirror the
    // `KIND_SHUTDOWN` handler's pattern: hop the blocking work
    // onto a `spawn_blocking` pool task, await the
    // `JoinHandle`, and surface a join error as a failed
    // close.
    let registry_for_close = registry.clone();
    let id_for_close = id.to_string();
    let close_result =
        tokio::task::spawn_blocking(move || registry_for_close.close_agent(&id_for_close)).await;
    let close_outcome: Result<(), String> = match close_result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(join_err) => {
            tracing::warn!(
                error = %join_err,
                agent_id = %id,
                "spawn_blocking for close_agent panicked or was cancelled"
            );
            Err(format!("close_agent task failed: {join_err}"))
        }
    };
    match close_outcome {
        Ok(()) => {
            if let Some(pane_id) = pane_id_env {
                // PRD #126: a deliberately closed worker owes nothing.
                // Without this, closing a stuck worker would still
                // nag the orchestrator when its timeout expired hours
                // later, pointing at a pane that no longer exists.
                // Order matters: take the state write guard and
                // unregister the pane first, then sweep once more and
                // only then clear the closing mark, so no interleaving
                // leaves a record behind.
                state.write().await.unregister_pane(pane_id);
                registry.finish_pane_close(pane_id, true);
                // PRD #1223: tell every attached TUI the pane is gone,
                // not only the client that asked — a desktop stop was
                // otherwise invisible to an attached TUI, which kept
                // the card (and an orchestration's tab) indefinitely.
                // Here, and only here, for three reasons: it is the one
                // arm every stop route reaches; `pane_id_env` is `Some`
                // only while this agent still held the pane, so a stale
                // stop never removes a successor's pane; and the
                // cleanup hold is still held, so no successor's start
                // can be broadcast ahead of this removal. After the
                // child is reaped, so the removal describes a finished
                // stop; a hook the dying agent posted that is still in
                // flight lands on a pane the TUI has unregistered, where
                // a non-`SessionStart` frame is dropped rather than
                // redrawing the card. See
                // `crate::spawn::surface_attach_stopped_agent`.
                if let Some(record) = stopping_record {
                    crate::spawn::surface_attach_stopped_agent(event_tx, record, pane_id);
                }
                // PRD #1889: a pane's own work (or a plain fire's) closes
                // with the pane.
                registry.work().pane_closed(pane_id);
            }
            // PRD #1589 D5: the unit this agent belonged to ends once no pane
            // of it remains.
            if let Some(record) = stopping_record {
                end_unit_if_last_pane(record, registry, Some(state), end_reason).await;
            }
            Ok(())
        }
        Err(msg) => {
            // PRD #126: the close was not confirmed, so success-only pane and
            // unit cleanup must not run. Roll the transition back by clearing
            // the closing mark — future delegates to this pane can arm again.
            // A reap timeout reaches this arm after retiring the generation;
            // it does not claim the child is dead or reinsert that retired record.
            // The records swept at `begin` are
            // deliberately NOT restored: losing a watch fails safe,
            // resurrecting one could nag about a pane the user explicitly
            // asked to close.
            if let Some(pane_id) = pane_id_env {
                registry.finish_pane_close(pane_id, false);
            }
            Err(msg)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_connection(
    mut stream: IpcStream,
    registry: Arc<AgentPtyRegistry>,
    event_tx: broadcast::Sender<BroadcastMsg>,
    state: SharedState,
    shutdown: Option<Arc<tokio::sync::Notify>>,
    scheduler: Arc<crate::scheduler::Scheduler>,
    reuse_registry: crate::spawn::ReuseRegistry,
    worktree_registry: crate::worktree::WorktreeRegistry,
    restart: Arc<crate::daemon_restart::RestartControl>,
    host_metrics: Arc<crate::host_metrics::HostMetricsCache>,
    follow_on_frame: Option<(u8, Vec<u8>)>,
) -> io::Result<()> {
    // PRD #1589: `follow_on_frame` is a `Hello` follow-on's frame, already read
    // under [`FOLLOW_ON_READ_TIMEOUT`]; it is served as a fresh connection's
    // first, and may not ask for a follow-on of its own.
    let follow_on_allowed = follow_on_frame.is_none();
    let frame = match follow_on_frame {
        Some(f) => f,
        None => match read_frame(&mut stream).await? {
            Some(f) => f,
            None => return Ok(()),
        },
    };
    // PRD #92 F1: client → server `KIND_SHUTDOWN` is a header-only frame
    // that means "shut the daemon down now." It comes before any
    // `KIND_REQ`, so handle it before the usual request-decoding path.
    //
    // PRD #92 F1 followup hardening:
    //   (a) Reject any non-empty payload — `KIND_SHUTDOWN` is contractually
    //       header-only, and an attacker (or an upgrade-mismatch peer)
    //       smuggling bytes alongside the kind byte must not be able to
    //       trigger daemon teardown by mistake. Drop the frame silently
    //       (close the connection, do not initiate shutdown).
    //   (b) Send a `KIND_SHUTDOWN_ACK` **before** initiating teardown so
    //       the client can distinguish "daemon acknowledged" from
    //       "old daemon closed the connection on an unknown frame."
    //       Teardown can take ≥3 seconds (SIGTERM grace + SIGKILL), so
    //       the ack must be on the wire first.
    if frame.0 == KIND_SHUTDOWN {
        if !frame.1.is_empty() {
            warn!(
                payload_len = frame.1.len(),
                "KIND_SHUTDOWN rejected — frame is contractually header-only"
            );
            return Ok(());
        }
        // PRD #1487: a stop wins over a restart under way or already accepted.
        // Once the daemon has committed to a restart it cannot stop instead, so
        // the frame is refused rather than acknowledged (audit A1): the reply
        // is a `KIND_RESP` error, which `DaemonClient::send_shutdown` reports
        // as a failed Stop with this message — and which a client predating
        // the refusal also treats as a failure, since it accepts nothing but
        // `KIND_SHUTDOWN_ACK`. Nothing is drained: the restart already did.
        if !restart.stop_wins("shutdown-frame") {
            let resp = AttachResponse::err(
                crate::daemon_restart::STOP_REFUSED_RESTART_COMMITTED.to_string(),
            );
            if let Err(e) = write_resp(&mut stream, &resp).await {
                warn!(error = %e, "failed to write the KIND_SHUTDOWN refusal");
            }
            return Ok(());
        }
        info!("KIND_SHUTDOWN received — sending ack and beginning graceful daemon shutdown");
        // Ack first: the client's `send_shutdown` waits up to 1s for this
        // frame and treats absence as a hard error. Writing the ack
        // before kicking off the registry drain keeps the wire ordering
        // honest even if the teardown itself takes the full 3-second
        // SIGTERM grace.
        if let Err(e) = write_frame(&mut stream, KIND_SHUTDOWN_ACK, &[]).await {
            warn!(error = %e, "failed to write KIND_SHUTDOWN_ACK before shutdown — proceeding anyway");
        }
        // Issue #1109: this frame carries no guard — it is the TUI's `Stop`
        // button, a user who has already made this decision in front of the
        // pane list — but it named nothing it destroyed, exactly as the signal
        // path did. It gets the same disclosure, and for the same reason: the
        // in-memory orchestration role maps die with this process and no later
        // reader can reconstruct what they held. Before the drain, because
        // `agent_records` filters to live agents and the drain empties the map.
        // Ordered after the ack deliberately — the client waits 1 s for that
        // frame, and this read is bounded but not free.
        crate::daemon_stop::log_teardown_inventory(&state, &registry, "shutdown-frame").await;
        // Drop the registry's children with a 3-second grace window for
        // SIGTERM to take effect; survivors get SIGKILL via the existing
        // teardown.
        let registry_for_shutdown = registry.clone();
        tokio::task::spawn_blocking(move || {
            registry_for_shutdown.shutdown_all_graceful(Duration::from_secs(3));
        })
        .await
        .ok();
        if let Some(s) = shutdown.as_ref() {
            s.notify_one();
        } else {
            // `serve_attach` (test/harness path) doesn't pass a shutdown
            // notify because tests don't run the production hook loop.
            // The registry was still drained, so the test can assert on
            // that side effect.
            warn!(
                "KIND_SHUTDOWN handled but no daemon-shutdown notify wired (likely a test harness)"
            );
        }
        return Ok(());
    }
    if frame.0 != KIND_REQ {
        let resp = AttachResponse::err(format!("expected REQ frame, got kind 0x{:02x}", frame.0));
        write_resp(&mut stream, &resp).await?;
        return Ok(());
    }
    let req: AttachRequest = match serde_json::from_slice(&frame.1) {
        Ok(r) => r,
        Err(e) => {
            let resp = AttachResponse::err(format!("malformed request: {e}"));
            write_resp(&mut stream, &resp).await?;
            return Ok(());
        }
    };

    // PRD #819 audit follow-up: `StartPreparedAgent` is `StartAgent` plus a
    // REQUIRED token, so it is normalised into the base shape and an explicit
    // token here. Everything downstream is then ONE spawn arm — the prepared and
    // unprepared starts cannot drift apart in what they register, what they
    // seed, or what they clean up, which is the failure mode a second copy of
    // that 200-line arm would have.
    //
    // Note what this normalisation does NOT do: it does not put the token back
    // on the wire's `start-agent`. The `op` a peer sent has already decided
    // whether this connection is a prepared start, which is the whole property
    // the verb buys — a daemon that lacks the variant never reaches this line.
    let (req, prepared_token, use_configured_command) = match req {
        AttachRequest::StartPreparedAgent {
            prep_token,
            command,
            cwd,
            rows,
            cols,
            env,
            display_name,
            tab_membership,
            agent_type,
            seed,
            use_configured_command,
        } => {
            // Refused where `PrepareOrchestration` is refused, and for its reason
            // rather than a reason of its own: no preparation can exist on this
            // platform, so nothing can be started against one. Saying so beats
            // the `stale-token` this would otherwise produce — that answer is
            // true but sends an operator looking for a client bug — and it keeps
            // `DAEMON_CAPABILITIES`'s promise honest, since the verb is withheld
            // there and a withheld verb this build still answered would make the
            // advertised set mean less than it says.
            if let Err(message) = refuse_prepared_start_where_unsupported() {
                write_resp(&mut stream, &AttachResponse::err(message)).await?;
                return Ok(());
            }
            // PRD #1223 M6: an opted-in start takes its command, agent type and
            // seed from the role's config, so a request that also supplies any
            // of them is asking for two things at once. Refused before anything
            // spawns rather than resolved by a precedence rule the caller would
            // have to know.
            if use_configured_command
                && (command.is_some() || agent_type.is_some() || seed.is_some())
            {
                write_resp(
                    &mut stream,
                    &AttachResponse::err(
                        "start-prepared-agent: use_configured_command starts the role with its \
                         configured command, agent and seed, so the request must not also \
                         carry `command`, `agent_type` or `seed`; nothing was started",
                    ),
                )
                .await?;
                return Ok(());
            }
            // PRD #1223 audit F7: the role's registration and a Pi start role's
            // native seed are both keyed by the pane id, so an opted-in start
            // without exactly one valid id would run the configured command as
            // an agent no orchestration knows and no prompt reaches. The same
            // rule `authoring_kind` applies, and refused just as early.
            if use_configured_command && sole_valid_pane_id(&env).is_none() {
                write_resp(
                    &mut stream,
                    &AttachResponse::err(
                        "start-prepared-agent: use_configured_command needs exactly one valid \
                         DOT_AGENT_DECK_PANE_ID in env to register the role and seed it by; \
                         nothing was started",
                    ),
                )
                .await?;
                return Ok(());
            }
            (
                AttachRequest::StartAgent {
                    command,
                    cwd,
                    rows,
                    cols,
                    env,
                    display_name,
                    tab_membership,
                    agent_type,
                    seed,
                    // PRD #1223 M7: an orchestration role is not an authoring
                    // agent, and `start-prepared-agent` has no such field.
                    authoring_kind: None,
                    client_seeded_kind: None,
                    // Issue #1540: a role start is not a form start, so it
                    // never records the deck's last command.
                    remember_command: false,
                    from_snapshot: false,
                },
                Some(prep_token),
                use_configured_command,
            )
        }
        other => (other, None, false),
    };

    // Issue #1045: read before `req` is moved into the dispatch, so the one
    // prepare arm below can answer under the field the sender reads.
    let prepare_spelling = req.prepare_spelling();

    match req {
        AttachRequest::ListAgents => {
            #[cfg(feature = "e2e")]
            crate::doorbell::record_for_test("list-agents");
            let mut records = registry.agent_records();
            // PRD #162: enrich each registry record with the daemon's live,
            // event-derived session state so a reconnecting TUI restores the
            // real status / agent type / active tool / tool count / prompt
            // context instead of minting a bare `Idle` / "No agent"
            // placeholder. Match the live `SessionState` on BOTH the agent id
            // (registry `record.id` == `SessionState.agent_id`) AND the pane
            // id (`record.pane_id_env` == `SessionState.pane_id`); a `/clear`
            // restart can leave a stale session on the same keys, so break ties
            // by the most-recent `last_activity` (newest-wins). The dummy-state
            // `serve_attach` path carries an empty `AppState`, so this loop
            // attaches nothing and `live` stays `None` — today's behavior.
            //
            // The pick must be total/deterministic: `HashMap::values()` yields
            // sessions in an unspecified order, so two sessions tying on an
            // identical `last_activity` would otherwise resolve by hash order.
            // Break that tie on the (unique) `session_id` so the same input
            // always selects the same snapshot.
            //
            // PRD #741 M4(b): the join itself lives on `AppState` as
            // [`crate::state::AppState::attach_live_sessions`], because the
            // desktop now runs the same fold against its own copy of this state
            // and a second spelling of the pick is how the two would drift.
            {
                let guard = state.read().await;
                guard.attach_live_sessions(&mut records);
                // Issue #1395 item 1: the start role's own context file, so a
                // hydrating TUI re-arms from it.
                guard.attach_orchestrator_context_paths(&mut records);
            }
            // Issue #770: report the orchestration role registrations whose pane
            // still has a live agent, so `daemon stop` can refuse to destroy
            // them. Read under its own short guard rather than inside the join
            // loop above — it is one snapshot of the whole map, not a per-record
            // lookup.
            let orchestration_roles = state.read().await.live_orchestration_roles(&registry);
            // Issue #856: the binary name each record reports, resolved from
            // THIS daemon's `agent_registry`. After the live join above, not
            // before — `attach_cli_names` reads the identity the reply carries
            // (`AgentRecord::reported_agent_type`), so running it first would
            // resolve from the registry's spawn-time type while the record
            // travels with the live one beside it.
            crate::agent_pty::attach_cli_names(&mut records);
            // PRD #1541: the keys that interrupt and edit each agent's prompt,
            // from the same registry and the same reported identity, after the
            // live join for the same reason.
            crate::agent_pty::attach_prompt_keys(&mut records);
            // PRD #1666 S3: each agent's inbox, after the live join, which
            // decides whether the doorbell can reach it.
            crate::agent_pty::attach_inbox_summaries(&registry, &mut records);
            // PRD #1666 part 3 (Q35-20): held typing, after the live join,
            // whose snapshot carries it too.
            crate::agent_pty::attach_input_held(&registry, &mut records);
            // PRD #2119: whether each agent's project already has a config,
            // off the runtime and bounded; no lock is held here.
            crate::agent_pty::attach_project_config_exists(&mut records).await;
            let mut resp = AttachResponse::agent_records(records);
            resp.orchestration_roles = Some(orchestration_roles);
            // Issue #1965: the roles the live records above no longer list.
            resp.ended_roles = Some(registry.ended_roles());
            // Issue #887: the client's only observable of the schedule seed the
            // daemon's project list draws on. See `AttachResponse::schedule_revision`.
            resp.schedule_revision = Some(scheduler.revision());
            write_resp(&mut stream, &resp).await?;
        }
        // Issue #1049: the guarded wire stop. `AttachRequest::StopDaemon`'s own
        // docs say why this exists beside BOTH the PID path and `KIND_SHUTDOWN`.
        AttachRequest::StopDaemon { force } => {
            // PRD #1790 review N6: the same admission freeze `RestartDaemon`
            // takes, from before the agents are listed to the drain, so an
            // agent that starts while the forecast is read is not stopped
            // unasked. Dropped by any answer that stops nothing. A forced stop
            // is not refused for a respawn that does not settle: it was asked
            // to stop whatever runs.
            let admission = match registry.freeze_admission_for_stop().await {
                Ok(admission) => Some(admission),
                Err(crate::agent_pty::RespawnsInFlight) if force => None,
                Err(crate::agent_pty::RespawnsInFlight) => {
                    warn!("StopDaemon refused: an agent is being restarted");
                    let resp = AttachResponse::err(
                        "stop-daemon refused: an agent of this daemon is being restarted and did \
                         not finish in time; try again once it is back",
                    );
                    write_resp(&mut stream, &resp).await?;
                    return Ok(());
                }
            };
            #[cfg(test)]
            restart
                .checkpoint(crate::daemon_restart::RestartPause::StopFrozen)
                .await;
            // The two inputs the refusal reads, from the same sources the
            // `ListAgents` arm above reads them from. Deliberately not a second
            // derivation of either: if these drifted from that arm, the wire
            // stop and the CLI's pid path — which reads exactly that reply —
            // would start disagreeing about whether a deck is safe to stop, and a
            // guard that disagrees with the guard beside it is worse than
            // either alone.
            let agent_ids: Vec<String> =
                registry.agent_records().into_iter().map(|r| r.id).collect();
            let roles = state.read().await.live_orchestration_roles(&registry);
            // PRD #1790 decision D5: an agent that comes back with its
            // conversation after the restart does not hold the stop up; the
            // others still do, named.
            let (agent_ids, forecast) = if force || agent_ids.is_empty() {
                (agent_ids, Vec::new())
            } else {
                let forecaster = Arc::clone(&registry);
                let ids = agent_ids.clone();
                tokio::task::spawn_blocking(move || {
                    crate::auto_restore::not_coming_back_forecast(&forecaster, &ids)
                })
                .await
                .unwrap_or((agent_ids, Vec::new()))
            };
            if let Some(mut refusal) =
                crate::daemon_stop::wire_stop_refusal(&roles, &agent_ids, force)
            {
                // PRD #1790 review R10: what would become of each agent that
                // holds the stop up, for the client's refusal to say.
                refusal.forecast = forecast;
                warn!(
                    reason = ?refusal.reason,
                    role_count = refusal.roles.len(),
                    agent_count = refusal.agent_ids.len(),
                    "StopDaemon refused; daemon stays up"
                );
                // `ok = false` plus the one-line form in `error`, so a client
                // that knows nothing about this field still surfaces something
                // true; the structured refusal rides beside it for one that does.
                let mut resp = AttachResponse::err(refusal.summary.clone());
                resp.orchestration_roles = Some(roles);
                resp.agents = Some(agent_ids);
                resp.stop_refusal = Some(refusal);
                drop(admission);
                write_resp(&mut stream, &resp).await?;
                return Ok(());
            }
            info!(
                force,
                agent_count = agent_ids.len(),
                role_count = roles.len(),
                "StopDaemon accepted — acknowledging, then shutting down"
            );
            // Answer BEFORE tearing anything down, for the reason the
            // `KIND_SHUTDOWN_ACK` path above documents: the drain below can take
            // the full agent grace window, and a caller whose socket simply
            // closes cannot tell "stopped" from "this daemon is too old to know
            // the verb". A remote caller needs that distinction MORE, not less —
            // over a tunnel a dropped connection has several other causes.
            //
            // **And the `?` here is load-bearing: a failed ack ABORTS the stop.**
            // This deliberately differs from the `KIND_SHUTDOWN` handler above,
            // which logs a failed ack and proceeds. That frame is a local user at
            // the Ctrl+C dialog, on this machine, who has already decided; the
            // worst case there is a stop they asked for happening unobserved.
            // This verb is reachable over a tunnel, where a dropped connection is
            // routine and has causes that have nothing to do with intent — so
            // proceeding would let a flaky network stop somebody's deck and tell
            // no one why. Not stopping costs a retry; stopping costs the run.
            //
            // PRD #1487: a stop wins over a restart under way or already
            // accepted, so it is claimed before the ack — never acknowledged
            // once the daemon has committed to a restart, when it is refused
            // instead — and confirmed only once the ack is written; a failed
            // ack withdraws this claim alone (Qodo 4201540983, 4201633116).
            let Some(claim) = restart.claim_stop() else {
                warn!("StopDaemon refused: the daemon already committed to a restart");
                let resp = AttachResponse::err(
                    crate::daemon_restart::STOP_REFUSED_RESTART_COMMITTED.to_string(),
                );
                drop(admission);
                write_resp(&mut stream, &resp).await?;
                return Ok(());
            };
            // A failed write returns here and drops `claim` and `admission`,
            // withdrawing both.
            write_resp(&mut stream, &AttachResponse::ok()).await?;
            claim.confirm("stop-daemon");
            if let Some(admission) = admission {
                admission.keep();
            }
            // Issue #1109's disclosure, which this path lacked (PRD #1487
            // audit D1): `--force` stops live agents and roles, and the
            // acceptance log above carries only their counts. After the ack —
            // the client is waiting on it — and before the drain, which
            // empties what this reads.
            crate::daemon_stop::log_teardown_inventory(&state, &registry, "stop-daemon").await;
            // The same graceful drain, with the same grace, as the
            // `KIND_SHUTDOWN` handler: one audited teardown path, not a second
            // one. Idempotent via the registry's `shutting_down` latch.
            let registry_for_shutdown = registry.clone();
            tokio::task::spawn_blocking(move || {
                registry_for_shutdown.shutdown_all_graceful(Duration::from_secs(3));
            })
            .await
            .ok();
            if let Some(s) = shutdown.as_ref() {
                s.notify_one();
            } else {
                // Same harness case the `KIND_SHUTDOWN` arm notes: `serve_attach`
                // wires no notify because tests do not run the production hook
                // loop. The registry was still drained, so a test can assert on
                // that side effect.
                warn!(
                    "StopDaemon handled but no daemon-shutdown notify wired (likely a test harness)"
                );
            }
            return Ok(());
        }
        // PRD #1487: restart onto the installed build (or for a client that
        // spawns its own), under the D6 policy. Step order is load-bearing and
        // documented in `docs/develop/daemon-teardown-paths.md`.
        AttachRequest::RestartDaemon {
            confirm,
            expected_version,
            successor,
        } => {
            handle_restart_daemon(
                &mut stream,
                &registry,
                &state,
                shutdown.as_ref(),
                &restart,
                confirm,
                expected_version,
                successor,
            )
            .await?;
            return Ok(());
        }
        AttachRequest::StartAgent {
            command,
            cwd,
            rows,
            cols,
            env,
            display_name,
            tab_membership,
            agent_type,
            seed,
            authoring_kind,
            client_seeded_kind,
            remember_command,
            from_snapshot,
        } => {
            #[cfg(feature = "e2e")]
            crate::doorbell::record_for_test("start-agent");
            // PRD #92 F1 followup hardening: refuse to start a new agent
            // while the registry's `shutting_down` latch is set. The
            // latch is flipped at the start of `shutdown_all_graceful`
            // so a race between an in-flight `StartAgent` and a
            // `KIND_SHUTDOWN` cannot spawn a new child the teardown is
            // about to miss. Reply with a clean error rather than
            // letting the spawn race the drain.
            if registry.is_shutting_down() {
                write_resp(
                    &mut stream,
                    &AttachResponse::err("start-agent: daemon is shutting down"),
                )
                .await?;
                return Ok(());
            }
            // PRD #1487 audit A2: a restart is deciding, or draining, and its
            // reservation refuses new agents. The spawn path checks the same
            // flag under its publishing lock; this answers early and plainly.
            if registry.is_admission_frozen() {
                write_resp(
                    &mut stream,
                    &AttachResponse::err(format!(
                        "start-agent: {}",
                        crate::agent_pty::ADMISSION_FROZEN_REASON
                    )),
                )
                .await?;
                return Ok(());
            }
            // Trust boundary: same OS user, same exec capability — see the
            // `AttachRequest::StartAgent` docs. We forward `command`/`cwd`/
            // `env` to the spawn path verbatim. The only check here is a
            // sanity guard against an empty/whitespace-only `command`,
            // which is almost certainly a client bug rather than an
            // attack: it would otherwise resolve to a binary named "" or
            // " " and fail with a confusing OS error. This is *not* an
            // allowlist.
            if let Some(c) = command.as_deref()
                && c.trim().is_empty()
            {
                write_resp(
                    &mut stream,
                    &AttachResponse::err("start-agent: command is empty or whitespace-only"),
                )
                .await?;
                return Ok(());
            }
            // Issue #463: an orchestration membership must carry the per-tab
            // `orchestration_id`. Every client since v0.35.0 (PRD #140) stamps
            // one; a pane without it used to be routed on the `(name, cwd)`
            // tuple, which cannot keep two tabs of one orchestration in one
            // directory apart. Clients that old are no longer supported
            // (`docs/develop/versioning.md`), and the daemon ignores
            // `client_version`, so it is this refusal — not a client-side check
            // — that stops an older TUI from registering a pane under an
            // identity it shares with a sibling tab. Refused before anything
            // spawns, so nothing is started.
            if let Some(TabMembership::Orchestration {
                name,
                orchestration_id: None,
                ..
            }) = tab_membership.as_ref()
                && !serves_tokenless_orchestration_for_test()
            {
                info!(
                    orchestration = %crate::config_validation::escape_id_for_log(name),
                    "start-agent refused: the orchestration membership carries no \
                     orchestration_id (a client predating v0.35.0)"
                );
                write_resp(
                    &mut stream,
                    &AttachResponse::err(format!(
                        "{START_ERR_ORCHESTRATION_ID_REQUIRED}: the orchestration membership \
                         carries no orchestration_id. This daemon no longer accepts \
                         orchestration panes from clients older than v0.35.0; upgrade the \
                         client to this daemon's version. Nothing was started."
                    )),
                )
                .await?;
                return Ok(());
            }

            // PRD #819 audit follow-up: a token reaches this arm ONLY by having
            // arrived on `start-prepared-agent`, which the normalisation above
            // turned into the base shape plus `prepared_token`. A plain
            // `start-agent` that spells a `prep_token` key is a caller aiming at
            // the wrong verb, and it is refused rather than served: serde drops
            // unknown keys on the base variant, so serving it would start the
            // role UNENFORCED and report success — the fail-open the verb exists
            // to remove, reintroduced by silence. See `StartAgentExtras`.
            //
            // `Option<serde_json::Value>` accepts any JSON, and this payload has
            // already decoded as `StartAgent`, so the re-parse cannot fail; the
            // `Err` arm is refused anyway rather than defaulted, because the one
            // thing that must never happen here is a token being downgraded into
            // an absent one.
            if prepared_token.is_none() {
                let carries_token = match serde_json::from_slice::<StartAgentExtras>(&frame.1) {
                    Ok(extras) => extras.prep_token.is_some(),
                    Err(_) => true,
                };
                if carries_token {
                    write_resp(
                        &mut stream,
                        &AttachResponse::err(format!(
                            "{PROJECT_ERR_WRONG_START_VERB}: a preparation token does not belong \
                             on `start-agent`, which enforces none; send `start-prepared-agent` \
                             instead. Nothing was started."
                        )),
                    )
                    .await?;
                    return Ok(());
                }
            }
            // PRD #819 audit fix: "the token exists and is young" was the WHOLE
            // check here, and it binds nothing. The record now carries the state
            // its preparation approved, so a presented token is resolved to that
            // record and the record is re-validated against the filesystem
            // before anything spawns.
            //
            // PRD #819 Greptile P1(a): re-validating the record was only half of
            // it. The record was checked against the FILESYSTEM and never against
            // the REQUEST, so a caller could present a token prepared for project
            // X while submitting the `cwd`, orchestration and role of project Y —
            // and the daemon validated X and started Y. The submitted identity is
            // now matched against the binding too
            // (`project_resolve::verify_prepared_start`), which is where the list
            // of what is bound and what deliberately is not (the `command`, so
            // per-launch overrides keep working) lives.
            //
            // Three refusals, deliberately distinct, because they send an
            // operator in three directions: the token is not ours or has aged out
            // (`stale-token`); it is ours and live but the world moved under it
            // (`stale-preparation`); or it is ours, live and intact and this is
            // not the launch it approved (`preparation-mismatch`).
            let mut configured_role: Option<(crate::project_resolve::PreparedRoleConfig, String)> =
                None;
            // Issue #1233 item 2: the project directory the check below verified,
            // HELD OPEN from the verification until `spawn_agent_in` returns, so
            // the child starts in the object that was checked rather than in
            // whatever the pathname names by the time the PTY forks.
            #[cfg(unix)]
            let mut prepared_dir: Option<crate::project_resolve::VerifiedProjectDir> = None;
            // Issue #1395: the per-publish context file this preparation bound,
            // taken from the daemon's own binding (never from the request) so
            // the start role's `ListAgents` record can name it and the file can
            // be removed when the orchestration ends.
            let mut prepared_context_path: Option<std::path::PathBuf> = None;
            if let Some(token) = prepared_token.as_deref() {
                let Some(binding) = crate::prep_token::binding(token) else {
                    write_resp(
                        &mut stream,
                        &AttachResponse::err(format!(
                            "{PROJECT_ERR_STALE_TOKEN}: that preparation is unknown or has \
                             expired; prepare the orchestration again"
                        )),
                    )
                    .await?;
                    return Ok(());
                };
                // The submitted identity, lifted out of the request as it stands
                // rather than re-derived from the token — comparing the token to
                // itself is what the previous round did.
                let request = crate::project_resolve::PreparedStartRequest {
                    cwd: cwd.clone(),
                    membership: tab_membership.as_ref().and_then(|tm| match tm {
                        TabMembership::Orchestration {
                            name,
                            role_name,
                            is_start_role,
                            orchestration_cwd,
                            ..
                        } => Some(crate::project_resolve::PreparedStartMembership {
                            orchestration: name.clone(),
                            orchestration_cwd: orchestration_cwd.clone(),
                            role: role_name.clone(),
                            is_start_role: *is_start_role,
                        }),
                        TabMembership::Mode { .. } => None,
                    }),
                };
                // PRD #1223 M6: the line a Pi start role is seeded with when
                // the start runs its configured command. Taken before the
                // binding moves into the check below.
                let coordinator_prompt = binding.coordinator_prompt.clone();
                let bound_context_path = binding.context_path.clone();
                // Filesystem work, so it goes through the same bounded blocking
                // pool every other project verb uses — one call, one permit, and
                // never from inside a task that already holds one.
                let outcome = crate::project_resolve::run_bounded(move || {
                    crate::project_resolve::verify_prepared_start_role(&binding, &request)
                })
                .await;
                let refusal = match outcome {
                    Ok(Ok(verified)) => {
                        #[cfg(unix)]
                        {
                            prepared_dir = Some(verified.project_dir);
                        }
                        configured_role = Some((verified.role, coordinator_prompt));
                        prepared_context_path = Some(bound_context_path);
                        None
                    }
                    Ok(Err(refusal)) => {
                        // The cause is named here and nowhere else: the wire gets
                        // one sentence per category, so the daemon log is the
                        // only place an operator can learn which check fired.
                        warn!(
                            reason = %refusal,
                            "start-prepared-agent refused: the preparation does not cover this start"
                        );
                        Some(refusal.wire_refusal())
                    }
                    Err(e) => {
                        // The pool could not run the check. Refusing is the only
                        // safe answer: "we could not verify" is not "it is
                        // fine", and the caller's remedy — prepare again — is
                        // the same either way. It is reported as a STALENESS
                        // refusal rather than a mismatch, because an unrun check
                        // has found no disagreement — it has found nothing.
                        warn!(reason = %e, "start-prepared-agent refused: the preparation could not be re-validated");
                        Some(crate::project_resolve::stale_preparation_refusal())
                    }
                };
                if let Some(refusal) = refusal {
                    write_resp(&mut stream, &AttachResponse::err(refusal)).await?;
                    return Ok(());
                }
            }

            // PRD #1223 M6: an opted-in prepared start runs the role the way the
            // TUI's orchestration launch does (`src/tab.rs`), from the role the
            // check above matched in the config read it passed — so the command
            // that runs is the one this preparation approved. The normalisation
            // already refused a request that supplied `command`, `agent_type` or
            // `seed` alongside the flag, so nothing here overrides a caller's
            // value. Only the configured START role, and only when it resolves
            // to Pi, is seeded natively with the coordinator prompt (the TUI's
            // PRD #201 rule); any other start role's prompt stays the client's to
            // deliver, as on the unflagged verb.
            let (command, agent_type, display_name, seed) = match configured_role {
                Some((role, coordinator_prompt)) if use_configured_command => {
                    if role.command.trim().is_empty() {
                        write_resp(
                            &mut stream,
                            &AttachResponse::err(
                                "start-prepared-agent: the configured role command is empty; \
                                 nothing was started",
                            ),
                        )
                        .await?;
                        return Ok(());
                    }
                    let seed = (role.start && role.agent_type == Some(AgentType::Pi))
                        .then_some(coordinator_prompt);
                    (
                        Some(role.command),
                        role.agent_type,
                        display_name.or(Some(role.name)),
                        seed,
                    )
                }
                _ => (command, agent_type, display_name, seed),
            };

            // PRD #1790 §1.5, review R7: while the daemon's automatic restore
            // is bringing back an agent with this command in this folder, or
            // runs one it brought back, a client's start of the same agent (a
            // TUI replaying its saved workspace, say) would duplicate it, and
            // during the restore make it refuse `directory-in-use`. Refused
            // with a sentence instead; any other start goes through.
            // Review N2: and whatever its phase, a saved workspace's start of
            // an agent it lists as interrupted and did not bring back.
            // PR #2646 review: `admission` is held until the spawn below is
            // done, so a restore of the same agent waits for it. Audit A3:
            // taken over the launch as it will run, so after a configured
            // role's command replaced the request's, and in the folder the
            // child will start in (its `HOME` when the request names none).
            let (admission, mut refused) = match registry
                .auto_restore()
                .admit(
                    command.as_deref(),
                    cwd.as_deref(),
                    &env,
                    from_snapshot,
                    |agent| {
                        // Live only: an exited successor no longer blocks a start.
                        registry
                            .agent_records()
                            .iter()
                            .any(|record| record.id == agent)
                    },
                )
                .await
            {
                Ok(admission) => (Some(admission), None),
                Err(sentence) => (None, Some(sentence)),
            };
            if refused.is_none() && from_snapshot {
                refused = crate::auto_restore::snapshot_refusal(
                    &registry,
                    command.as_deref(),
                    agent_type.as_ref(),
                    cwd.as_deref(),
                )
                .await;
            }
            if let Some(sentence) = refused {
                info!(from_snapshot, "start-agent refused: {sentence}");
                write_resp(
                    &mut stream,
                    &AttachResponse::err(format!("start-agent: {sentence}")),
                )
                .await?;
                return Ok(());
            }
            // PRD #93 round-5: capture the bits we need to populate the
            // daemon's `AppState` role map BEFORE the spawn (we'll need
            // the pane id from env and the orchestration metadata from
            // tab_membership). The spawn moves `opts`, so we clone what
            // we need first.
            // Audit V6: the key is matched under the target platform's own
            // equivalence, the same rule `sole_valid_pane_id` validates with —
            // on Windows a differently-cased spelling IS this variable for the
            // child, so reading it exactly would register a role under no pane
            // id while the agent has one. Byte-identical on Unix.
            let pane_id_env: Option<String> = env
                .iter()
                .find(|(key, _)| is_pane_id_key(key, ENV_KEYS_ARE_CASE_INSENSITIVE))
                .map(|(_, v)| v.clone())
                .filter(|v| is_valid_pane_id_env(v));
            // Round-11 auditor #C: also pull `orchestration_cwd` out of
            // the membership — the shared orchestration cwd, not
            // StartAgent.cwd, which may diverge per pane (round-9 #2). Since
            // issue #463 it no longer keys `pane_orchestration_map`; the
            // run-title check below scopes by it.
            // PRD #140 M2.0: also pull the per-tab `orchestration_id`, which
            // the identity keys on (see below).
            let orchestration_meta: Option<OrchestrationSpawnMeta> =
                tab_membership.as_ref().and_then(|tm| match tm {
                    // Issue #463: a token-less membership was refused above
                    // (outside `serves_tokenless_orchestration_for_test`), and
                    // one let through registers no role, as below.
                    TabMembership::Orchestration {
                        name,
                        role_name,
                        is_start_role,
                        orchestration_cwd,
                        orchestration_id: Some(orchestration_id),
                        display_title,
                        ..
                    } if !role_name.is_empty() => Some(OrchestrationSpawnMeta {
                        name: name.clone(),
                        role_name: role_name.clone(),
                        is_start_role: *is_start_role,
                        orchestration_cwd: orchestration_cwd.clone(),
                        orchestration_id: orchestration_id.clone(),
                        // Greptile, PR #1336: the title the registry will
                        // actually STORE — `validate_tab_membership` nulls a
                        // title carrying control bytes and the tab then shows
                        // its canonical name, so that is the name to claim.
                        display_title: display_title
                            .clone()
                            .filter(|t| crate::agent_pty::is_valid_display_name(t)),
                    }),
                    _ => None,
                });
            let cwd_for_state = cwd.clone();
            // Issue #1540: whether an accepted start becomes the deck's last
            // command. Decided here, from the request as it stands, because
            // `tab_membership` moves into the spawn. A role start — a prepared
            // one, or one carrying an orchestration membership — never records,
            // whatever the marker says (see `StartAgent::remember_command`).
            let last_command_to_record: Option<String> = (remember_command
                && prepared_token.is_none()
                && !matches!(tab_membership, Some(TabMembership::Orchestration { .. })))
            .then(|| command.clone())
            .flatten();

            // Issue #1496: one start names one kind, whoever delivers its seed.
            if authoring_kind.is_some() && client_seeded_kind.is_some() {
                write_resp(
                    &mut stream,
                    &AttachResponse::err(
                        "start-agent: authoring_kind and client_seeded_kind are mutually \
                         exclusive; nothing was started",
                    ),
                )
                .await?;
                return Ok(());
            }
            // PRD #1223 M7: an authoring start's seed is composed — and its
            // preconditions checked — before anything spawns, so a refusal
            // starts nothing. See `AttachRequest::StartAgent::authoring_kind`.
            let authoring_seed = match authoring_kind {
                None => None,
                // Audit F7: exactly one valid pane id, not `pane_id_env`'s
                // first-entry reading — see `sole_valid_pane_id`.
                Some(kind) => match crate::authoring_seeds::seed_for_start(
                    kind,
                    cwd.as_deref(),
                    sole_valid_pane_id(&env),
                    seed.as_deref(),
                ) {
                    Ok(composed) => Some(composed),
                    Err(refusal) => {
                        write_resp(
                            &mut stream,
                            &AttachResponse::err(format!("start-agent: {refusal}")),
                        )
                        .await?;
                        return Ok(());
                    }
                },
            };
            // PR #1735 review: a seed the agent's inbox would refuse starts
            // nothing, rather than an agent without the task it was started for.
            if pane_id_env.is_some()
                && let Some(first) = authoring_seed.as_deref().or(seed.as_deref())
                && let Err(error) = crate::spawn::admit_seed(&registry, "seed", first)
            {
                write_resp(
                    &mut stream,
                    &AttachResponse::err(format!(
                        "start-agent: the agent's inbox would refuse its first prompt: {error}. \
                         Nothing was started."
                    )),
                )
                .await?;
                return Ok(());
            }

            // Issue #555: the orchestration run title is decided HERE, by the
            // daemon, and not by the form. The `Ctrl+n` form refuses a title a
            // live orchestration holds, but from one `ListAgents` snapshot taken
            // when it opened, so two clients whose forms were open at once both
            // saw the title free and both started — two tabs with
            // indistinguishable labels. Checked and claimed in one step under
            // the state write lock, before the registry insert, so a refusal
            // starts nothing and two concurrent starts cannot both pass. Scoped
            // by the per-tab identity, so roles 1..N of a tab never collide with
            // the title its role 0 just took. The same condition gates the claim
            // as gates the role registration below — a pane with no valid pane
            // id or no role registers nothing, so it has nothing to hold — and
            // every claim taken here is released on both arms of the spawn.
            //
            // A refusal rather than an auto-suffix, deliberately: `delegate` and
            // `work-done` routing is by a name, and a silently renamed run is one
            // the user no longer knows the name of. See
            // `AppState::claim_orchestration_title` for the key, the liveness
            // rule and what is not covered.
            //
            // Only a membership the registry will actually KEEP is claimed:
            // `spawn_agent` stores `validate_tab_membership`'s verdict, and a
            // membership it rejects (a relative orchestration cwd, a control
            // byte in the name or token) leaves the pane with no orchestration
            // membership at all — no tab, no title, and nothing the liveness
            // check could ever see holding one (Qodo, PR #1336). Role
            // registration below is unaffected either way.
            let membership_is_kept = tab_membership
                .clone()
                .and_then(crate::agent_pty::validate_tab_membership)
                .is_some();
            let title_claim: Option<crate::state::OrchestrationIdentity> =
                match (pane_id_env.as_deref(), orchestration_meta.as_ref()) {
                    (Some(_), Some(meta)) if membership_is_kept => {
                        let identity = meta.identity();
                        let orch_cwd = crate::state::orchestration_title_cwd_key(
                            &meta.orchestration_cwd(cwd_for_state.as_deref()),
                        )
                        .await;
                        let claimed = state.write().await.claim_orchestration_title(
                            &identity,
                            meta.display_title.as_deref(),
                            &orch_cwd,
                            &registry,
                        );
                        if let Err(in_use) = claimed {
                            info!(
                                title = %in_use.title,
                                cwd = %in_use.cwd,
                                orchestration = %meta.name,
                                "start-agent refused: the orchestration run title is held by \
                                 another live orchestration in this directory"
                            );
                            write_resp(
                                &mut stream,
                                &AttachResponse::err(format!(
                                    "{START_ERR_ORCHESTRATION_TITLE_IN_USE}: the name `{}` is \
                                     already in use by a live orchestration in {}; choose \
                                     another name. Nothing was started.",
                                    in_use.title, in_use.cwd
                                )),
                            )
                            .await?;
                            return Ok(());
                        }
                        Some(identity)
                    }
                    _ => None,
                };

            let opts = SpawnOptions {
                command: command.as_deref(),
                cwd: cwd.as_deref(),
                display_name: display_name.as_deref(),
                rows,
                cols,
                env,
                tab_membership,
                agent_type,
                // PRD #1666 part 3, round 5 (plan D7): a client's start is an
                // orchestration nobody dispatched.
                origin: Some(crate::hook_provenance::InstanceOrigin::Direct),
                // PRD #1889: a client's start is a pane of its own (a fresh
                // pane work, minted by the spawn), or a role of its
                // orchestration's work.
                work_id: None,
            };
            #[cfg(unix)]
            let spawned = match prepared_dir.as_ref() {
                Some(dir) => registry.spawn_agent_in(opts, dir),
                None => registry.spawn_agent(opts),
            };
            #[cfg(not(unix))]
            let spawned = registry.spawn_agent(opts);
            // Published or failed. Audit A4: a published agent stays admitted
            // while the automatic restore may still bring one back, so the
            // restore does not depend on its launch record having been
            // written.
            if let (Some(admission), Ok(id)) = (admission, spawned.as_ref()) {
                admission.published(id);
            }
            // The child has entered its directory (or the spawn failed), so the
            // held descriptor has done its job; it is `CLOEXEC` and never reached
            // the agent.
            #[cfg(unix)]
            drop(prepared_dir);
            match spawned {
                Ok(id) => {
                    // Issue #1496: the start is accepted, so the record says
                    // what kind of authoring agent it is, before the seed below
                    // is posted.
                    if let Some(kind) = authoring_kind.or(client_seeded_kind) {
                        let _ = registry.set_authoring_kind(&id, kind);
                    }
                    // PRD #1666 S5: the seed — the client's, or the authoring
                    // seed composed for this kind — is the pane's first inbox
                    // message, for EVERY agent type, posted now and bound to the
                    // agent just spawned. Nothing waits for the agent to start a
                    // session and nothing is typed: a component takes it, the
                    // doorbell names it, and a Pi extension that still pulls
                    // with `get-seed` is served it from the inbox.
                    let seed = authoring_seed.or(seed);
                    #[cfg(test)]
                    if let Some(pane_id) = pane_id_env.as_deref() {
                        pause_before_seed_post(pane_id).await;
                    }
                    if let (Some(pane_id), Some(seed)) = (pane_id_env.as_deref(), seed.as_deref())
                        && let Err(error) =
                            crate::spawn::post_seed(&registry, pane_id, &id, "seed", seed)
                    {
                        // PR #1735 second review: admitted before the spawn
                        // above, and refused now all the same (the deck filled
                        // up meanwhile, or the long seed could not be saved).
                        // An agent without the task it was started for is a
                        // failed start, and the start answers the refusal.
                        //
                        // Third review: this handler has registered nothing
                        // yet, but the agent itself may have — its
                        // `SessionStart` hook can land, and be broadcast as a
                        // card, before the seed is refused. So the rollback
                        // closes it as `StopAgent` would, generation-safely,
                        // taking its sessions and announcing the pane closed.
                        crate::spawn::close_started_agents(
                            &registry,
                            Some(&state),
                            Some(&event_tx),
                            &[crate::spawn::SpawnedAgent {
                                id: id.clone(),
                                pane_id: pane_id.to_string(),
                                role_name: None,
                            }],
                        )
                        .await;
                        if let Some(identity) = title_claim.as_ref() {
                            state
                                .write()
                                .await
                                .release_orchestration_title_claim(identity);
                        }
                        write_resp(
                            &mut stream,
                            &AttachResponse::err(format!(
                                "start-agent: the agent's inbox refused its first prompt: \
                                 {error}. The agent was closed."
                            )),
                        )
                        .await?;
                        return Ok(());
                    }
                    // Issue #454: NOTHING is registered in the daemon's
                    // `AppState` here, deliberately.
                    //
                    // `AppState::apply_event` admits a non-`SessionStart`
                    // event only for an agent this process owns (admission
                    // control: an arbitrary same-user process must not be
                    // able to drive daemon session state for an agent the
                    // daemon does not own), and the daemon used to be unable
                    // to answer that for an ordinary pane — it owned one in
                    // `AgentPtyRegistry` and nowhere else, so the real
                    // `dot-agent-deck agent-event` CLI (which emits
                    // `Thinking`/`Idle`/`Working`, never `SessionStart`) had
                    // every one of its reports dropped, `ListAgents` joined
                    // `live = None`, `daemon status` printed
                    // `STATUS=- TOOL=-`, and a TUI reconnect rebuilt the card
                    // as `Idle` (PRD #162).
                    //
                    // The first fix for that inserted `pane_id_env` into
                    // `managed_pane_ids` right here. It was wrong in three
                    // ways, all of them about LIFETIME rather than about this
                    // line: the child can report before this line runs (it is
                    // two `.await`s past the spawn); a child that simply dies
                    // revokes nothing, because the registry marks it `exited`
                    // and `agent_records` then filters it out of the very
                    // lookup `StopAgent` uses to clean up; and every
                    // short-lived pane therefore left an id behind that kept
                    // admitting forged reports. The daemon now installs
                    // `crate::state::AgentOwnership` once at startup and the
                    // registry answers each question as it is asked — from
                    // before the child exists (the spawn reservation) until
                    // its record is reaped. See
                    // `AgentPtyRegistry::owns_generation`.
                    //
                    // WHAT IS ACTUALLY GUARANTEED, stated narrowly because the
                    // wider claim this comment used to make was false. A
                    // NON-`SessionStart` event is admitted only when one of
                    // these holds:
                    //
                    // * it names an `agent_id`, and that GENERATION holds the
                    //   pane it names — live, or retired with the pane not yet
                    //   claimed by anyone else (round 2: pane-scoped was not
                    //   enough, because a pane id is a reusable slot);
                    // * it names NO `agent_id` and some generation holds the
                    //   pane. There is nothing to bind such an event to, and
                    //   PRD #110 / issue #398 keep the shape working
                    //   deliberately, so a same-uid process that omits the id
                    //   can still drive a card on a pane this daemon owns.
                    //   Unchanged by round 2 and stated because it is the
                    //   residual;
                    // * the pane was explicitly registered by this process (an
                    //   orchestration role below). Registration is pane-scoped
                    //   by design — the registrant is asserting the pane, not a
                    //   generation.
                    //
                    // A `SessionStart` is weaker on purpose — `apply_event`
                    // admits one naming a pane id the registry holds no
                    // generation for, unless the id is the synthetic
                    // `__dead-slot__-…` shape, so an outside agent still gets a
                    // card. So a same-uid process CAN mint a card for a pane
                    // NOBODY spawned by forging one. Since issue #601 that card
                    // is recorded as UNPROVEN, never in `managed_pane_ids`, so
                    // it confers no ownership of the pane, and since #697 such
                    // cards are bounded (`MAX_UNPROVEN_SESSIONS`). A pane this
                    // daemon DID spawn cannot be named that way at all: the hook
                    // gate refuses a token-less event for it (#318).
                    // PRD #93 round-5: populate daemon-side role maps so
                    // `handle_delegate` / `handle_work_done` can resolve
                    // the worker pane and orchestrator pane purely from
                    // daemon state — no TUI round-trip, no broadcast hop.
                    // We do this only for orchestration panes; dashboard
                    // panes (and a legacy `TabMembership::Mode` pane)
                    // don't participate in delegate dispatch.
                    //
                    // PRD #1589 (auditor S1): registration and the start's
                    // broadcast run under ONE state write guard, and only for a
                    // generation still in the registry. A `close` that took this
                    // generation down in the window since it was published
                    // removed its record before taking this guard to unregister
                    // the pane, so a start that sees the record registers and
                    // announces ahead of that unregister and its removal
                    // broadcast, and one that does not see it registers and
                    // announces nothing — it would re-create a role and a card
                    // for a pane already closed.
                    registry.before_role_registration().await;
                    {
                        let mut state = state.write().await;
                        if !registry.generation_registered(&id) {
                            if let Some(identity) = title_claim.as_ref() {
                                state.release_orchestration_title_claim(identity);
                            }
                            info!(
                                agent_id = %id,
                                "start: the agent was closed before its start was registered; \
                                 registering and announcing nothing for it"
                            );
                        } else {
                            if let (Some(pane_id), Some(meta)) =
                                (pane_id_env.as_deref(), orchestration_meta)
                            {
                                // Shared with the daemon-internal spawn path
                                // (`crate::spawn::spawn`) — see
                                // [`crate::state::AppState::register_orchestration_role`]
                                // for why this must not be inlined again. The
                                // identity is the one the title check above
                                // scoped by (`OrchestrationSpawnMeta::identity`).
                                let identity = meta.identity();
                                state.register_orchestration_role(
                                    pane_id,
                                    &meta.role_name,
                                    meta.is_start_role,
                                    identity.clone(),
                                    cwd_for_state.as_deref(),
                                );
                                // Issue #697: outside cards the registration
                                // dropped leave every attached client's view too.
                                state.announce_unproven_evictions(&event_tx);
                                // Issue #555: the registered pane holds the title
                                // from here on, so this start's in-flight claim
                                // ends — under the same guard, so there is no
                                // instant in which neither holds it.
                                if title_claim.is_some() {
                                    state.release_orchestration_title_claim(&identity);
                                }
                                // Issue #1395: only the start role carries the
                                // coordinator's context, so only it records the
                                // file.
                                if meta.is_start_role
                                    && let Some(path) = prepared_context_path
                                {
                                    state.record_orchestration_context(&identity, path);
                                }
                            }
                            // PRD #1223: announce the start to every attached
                            // TUI, not only to the client that sent it — a
                            // desktop start was otherwise invisible to an
                            // already-attached TUI. After the record is published
                            // and the role registered, before the reply. See
                            // `crate::spawn::surface_attach_started_agent` for
                            // what is emitted and why the sending TUI is
                            // unaffected.
                            if let Some(mut record) = registry.agent_record_any(&id) {
                                // Issue #1395 item 1: the start role's surface
                                // carries the context file recorded just above,
                                // so a live tab re-arms from its own file.
                                // Stamped from daemon state only — the
                                // `ListAgents` rule — never from the request.
                                state.attach_orchestrator_context_paths(std::slice::from_mut(
                                    &mut record,
                                ));
                                crate::spawn::surface_attach_started_agent(
                                    &event_tx,
                                    &record,
                                    command.as_deref(),
                                    Some(registry.inbox()),
                                );
                            }
                        }
                    }
                    // Issue #1540: the start is accepted, so a form start's
                    // command becomes the deck's last command — in memory
                    // before the reply, so a form that reopens on the reply
                    // already sees it, and on disk after, on a detached task,
                    // so the reply never waits for the state directory. A
                    // failed write is logged and does not fail the start.
                    if let Some(command) = last_command_to_record {
                        record_last_command(&state, &command).await;
                    }
                    write_resp(&mut stream, &AttachResponse::with_id(id)).await?
                }
                Err(e) => {
                    // Issue #555: a start that spawned nothing holds no title.
                    if let Some(identity) = title_claim.as_ref() {
                        state
                            .write()
                            .await
                            .release_orchestration_title_claim(identity);
                    }
                    // Issue #1233 item 2: the verified directory moved between the
                    // check and the fork. That is a staleness finding like every
                    // other, so it gets the same one wire sentence and its cause
                    // stays in this log.
                    let message = match &e {
                        crate::agent_pty::AgentPtyError::PreparedDirChanged(detail) => {
                            warn!(
                                reason = %detail,
                                "start-prepared-agent refused: the prepared project directory \
                                 changed before the spawn"
                            );
                            crate::project_resolve::stale_preparation_refusal()
                        }
                        // Issue #1396 item 2: a plain start whose cwd is not a
                        // directory, refused before the PTY was opened.
                        crate::agent_pty::AgentPtyError::CwdNotADirectory(_) => {
                            format!("{START_ERR_CWD_NOT_A_DIRECTORY}: {e}. Nothing was started.")
                        }
                        _ => e.to_string(),
                    };
                    write_resp(&mut stream, &AttachResponse::err(message)).await?
                }
            }
        }
        AttachRequest::StopAgent { id, keep_worktree } => {
            let (outcome, pane_cleanup_hold) = stop_agent_request(
                &id,
                keep_worktree,
                &registry,
                &state,
                &event_tx,
                &worktree_registry,
            )
            .await;
            match outcome {
                Ok(_) => write_resp(&mut stream, &AttachResponse::ok()).await?,
                Err(msg) => write_resp(&mut stream, &AttachResponse::err(msg)).await?,
            };
            // Issue #454 round 3: released HERE and not one line earlier —
            // everything from the authorisation above through `unregister_pane`
            // and `finish_pane_close` is the pane-scoped cleanup the hold exists
            // to keep valid. Every `?` above releases it too, via `Drop`.
            //
            // Issue #1218: that puts the release AFTER the reply, and the order
            // is incidental, not a promise. The reply says the agent is stopped,
            // not that its pane id is free for a new spawn; a caller reusing the
            // pane waits on `pane_close_in_flight`. Releasing before the reply
            // would be just as sound — the cleanup is complete by then — but no
            // in-tree client reuses a pane id after a stop (the TUI and the
            // desktop both mint fresh ones), and one that relied on the stronger
            // order would still race older daemons.
            drop(pane_cleanup_hold);
        }
        AttachRequest::ListOutcomes => {
            // PRD #1666 part 3, round 5 (plan D15 rule 4): never a listing
            // read from torn report state.
            let resp = match registry.inbox().deck_outcomes() {
                Ok(outcomes) => AttachResponse {
                    deck_outcomes: Some(outcomes),
                    ..AttachResponse::ok()
                },
                Err(_) => AttachResponse::err(
                    "the deck daemon hit an internal error and has stopped recording results \
                     (its log has the details); restart the deck daemon to list them again"
                        .to_string(),
                ),
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::ListInterruptedWork { git } => {
            // PRD #1790 stage 2: a fresh, complete read every time, on the
            // blocking pool — see `crate::interrupted_work_daemon`.
            let resp = match crate::interrupted_work_daemon::list(&registry, git).await {
                Ok(list) => AttachResponse {
                    interrupted_work: Some(list),
                    ..AttachResponse::ok()
                },
                Err(message) => AttachResponse::err(message),
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::ShowInterrupted {
            id,
            report,
            reports_from,
        } => {
            let resp = match crate::interrupted_work_daemon::show_page(
                &registry,
                id,
                report,
                reports_from,
            )
            .await
            {
                Ok(shown) => AttachResponse {
                    interrupted_item: Some(shown),
                    ..AttachResponse::ok()
                },
                Err(message) => AttachResponse::err(message),
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::ReclaimInterrupted {
            id,
            dry_run,
            caller,
        } => {
            // Every refusal, an agent caller's included, is a report on an
            // `ok` response, as `CloseAgents`' are.
            let outcome =
                crate::interrupted_work_daemon::reclaim(&registry, id, dry_run, caller.as_ref())
                    .await;
            let resp = AttachResponse {
                interrupted_reclaim: Some(outcome),
                ..AttachResponse::ok()
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::DismissInterrupted { ids, all, caller } => {
            let outcome =
                crate::interrupted_work_daemon::dismiss(&registry, ids, all, caller.as_ref()).await;
            let resp = AttachResponse {
                interrupted_dismiss: Some(outcome),
                ..AttachResponse::ok()
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::RestoreInterrupted {
            id,
            agents,
            mode,
            dry_run,
            caller,
        } => {
            // PRD #1790 stage 3: every check again, then start, confirm and
            // deliver, or stop and refuse — see `crate::agent_restore`.
            let outcome = crate::agent_restore::restore(
                crate::agent_restore::Daemon {
                    registry: &registry,
                    state: &state,
                    event_tx: &event_tx,
                },
                id,
                agents,
                mode,
                dry_run,
                caller.as_ref(),
            )
            .await;
            let resp = AttachResponse {
                interrupted_restore: Some(outcome),
                ..AttachResponse::ok()
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::StartOverInterrupted {
            id,
            agent,
            dry_run,
            caller,
        } => {
            let outcome = crate::agent_restore::start_over(
                crate::agent_restore::Daemon {
                    registry: &registry,
                    state: &state,
                    event_tx: &event_tx,
                },
                id,
                agent,
                dry_run,
                caller.as_ref(),
            )
            .await;
            let resp = AttachResponse {
                interrupted_start_over: Some(outcome),
                ..AttachResponse::ok()
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::SendSavedTask {
            agent,
            caller,
            instance,
        } => {
            // PRD #1790 decision D4: a person's request only, like a restore,
            // and only for this daemon process's agent (review R6).
            let resp = if let Some(refused) = send_saved_task_refusal(
                caller.is_some(),
                instance.as_deref(),
                try_daemon_instance_id().ok(),
            ) {
                AttachResponse::err(refused.to_string())
            } else {
                match crate::agent_restore::send_saved_task(&registry, &agent).await {
                    Ok(_) => AttachResponse::ok(),
                    Err(sentence) => AttachResponse::err(sentence.to_string()),
                }
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::CloseAgents {
            selector,
            caller,
            force,
            dry_run,
            keep_worktree,
        } => {
            // PRD #1589: resolve, authorize, refuse or close — see
            // `crate::close_agents`. Every outcome, refusals included, is a
            // report on an `ok` response.
            let report = crate::close_agents::handle_close_agents(
                selector,
                caller,
                force,
                dry_run,
                keep_worktree,
                &registry,
                &state,
                &event_tx,
                &worktree_registry,
            )
            .await;
            let resp = AttachResponse {
                close_report: Some(report),
                ..AttachResponse::ok()
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::AddressedMessage {
            address,
            caller,
            body,
        } => {
            // Issue #1947: resolve, authorize and post, or refuse — see
            // `crate::orchestrator_address`.
            let report = crate::orchestrator_address::handle_addressed_message(
                address, caller, body, &registry,
            )
            .await;
            let resp = AttachResponse {
                addressed_message: Some(report),
                ..AttachResponse::ok()
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::SetAgentLabel {
            id,
            display_name,
            cwd,
        } => match registry.set_agent_label(&id, display_name, cwd) {
            Ok(()) => write_resp(&mut stream, &AttachResponse::ok()).await?,
            Err(e) => write_resp(&mut stream, &AttachResponse::err(e.to_string())).await?,
        },
        AttachRequest::Snapshot { id } => match registry.snapshot(&id) {
            Ok(bytes) => {
                write_resp(&mut stream, &AttachResponse::ok()).await?;
                // Mirror the attach-stream / subscribe-events policy: bound the
                // body and STREAM_END writes with `CLIENT_WRITE_TIMEOUT`. A
                // client that opened a `Snapshot` connection and stopped
                // reading after the OK response could otherwise park this task
                // forever on `write_all` (kernel send buffer fills, the write
                // never completes). On timeout, best-effort STREAM_END with a
                // typed reason and return Ok(()) — a stuck client doesn't
                // justify failing the dispatcher task.
                if !bytes.is_empty()
                    && !write_or_timeout(&mut stream, KIND_STREAM_OUT, &bytes).await
                {
                    let _ = write_or_timeout(&mut stream, KIND_STREAM_END, b"timeout").await;
                    return Ok(());
                }
                if !write_or_timeout(&mut stream, KIND_STREAM_END, &[]).await {
                    return Ok(());
                }
            }
            Err(e) => write_resp(&mut stream, &AttachResponse::err(e.to_string())).await?,
        },
        AttachRequest::AttachStream {
            id,
            rows,
            cols,
            geometry_updates,
            client_id,
        } => {
            #[cfg(feature = "e2e")]
            crate::doorbell::record_for_test(&format!("attach-stream {id}"));
            // PRD #882: both axes or neither. A half-declared viewport is a
            // client bug, and guessing the missing axis would register a
            // constraint the client never asked for — which under a
            // smallest-wins policy would shrink the agent for everybody.
            let viewport = match (rows, cols) {
                (Some(rows), Some(cols)) => Some((rows, cols)),
                (None, None) => None,
                _ => {
                    write_resp(
                        &mut stream,
                        &AttachResponse::err(
                            "attach-stream viewport needs both rows and cols, or neither"
                                .to_string(),
                        ),
                    )
                    .await?;
                    return Ok(());
                }
            };
            // PRD #1105: refuse a malformed identity rather than dropping it.
            // Every client that sends one generates it itself, so an invalid id
            // is a client bug — and registering the viewer anonymously instead
            // would hide that bug behind a sizing rule that silently never
            // applies to this client.
            if let Some(client_id) = client_id.as_deref()
                && !is_valid_client_id(client_id)
            {
                write_resp(
                    &mut stream,
                    &AttachResponse::err(invalid_client_id_message()),
                )
                .await?;
                return Ok(());
            }
            handle_attach_stream(
                stream,
                registry,
                id,
                state.clone(),
                viewport,
                geometry_updates,
                client_id,
            )
            .await?;
        }
        AttachRequest::Resize {
            id,
            rows,
            cols,
            viewer,
            // PRD #882: the request is a REQUEST — the daemon answers with the
            // geometry it actually applied, which differs from the one asked for
            // whenever a smaller viewer is attached. The client sizes its parser
            // from the answer.
        } => match registry.resize_for_viewer(&id, rows, cols, viewer.as_deref()) {
            Ok((applied_rows, applied_cols)) => {
                let mut resp = AttachResponse::ok();
                resp.applied_rows = Some(applied_rows);
                resp.applied_cols = Some(applied_cols);
                write_resp(&mut stream, &resp).await?
            }
            Err(e) => write_resp(&mut stream, &AttachResponse::err(e.to_string())).await?,
        },
        AttachRequest::FocusGained { client_id } => {
            // PRD #1105: accept the claim through the registry's coalescing
            // gate, which bounds how often claims re-apply sizes, and answer
            // once a focus pass has recorded it or a newer claim and re-applied
            // every agent that moves. So a client that reads `ok` knows the
            // sizes the newest claim decides are in force. The wait is at most
            // `FOCUS_REAPPLY_INTERVAL`, and only for a claim that landed within
            // one of the previous pass; the pass itself does not depend on this
            // connection staying open.
            if is_valid_client_id(&client_id) {
                registry.accept_focus_claim(&client_id).applied().await;
                write_resp(&mut stream, &AttachResponse::ok()).await?
            } else {
                write_resp(
                    &mut stream,
                    &AttachResponse::err(invalid_client_id_message()),
                )
                .await?
            }
        }
        AttachRequest::AnswerQuestion {
            agent_id,
            question_id,
            answers,
            confirmed_always,
            revision,
            client_token,
        } => {
            // PRD #1666 part 3 (Q35-17): on a task of its own, so an answer a
            // fence holds settles, and its settlement is recorded, even when
            // this connection goes before it does.
            let answering = {
                let (registry, state, event_tx) =
                    (Arc::clone(&registry), state.clone(), event_tx.clone());
                tokio::spawn(async move {
                    answer_question_tokened_at(
                        &registry,
                        &state,
                        &event_tx,
                        &agent_id,
                        &question_id,
                        revision,
                        &answers,
                        confirmed_always,
                        client_token,
                    )
                    .await
                })
            };
            let resp = match answering.await.unwrap_or_else(|_| {
                Err(crate::question::AnswerRefusal::WriteFailed {
                    detail: "the deck's answer task ended".into(),
                })
            }) {
                Ok(()) => AttachResponse::ok(),
                Err(refusal) => AttachResponse {
                    ok: false,
                    error: Some(refusal.to_string()),
                    answer_refusal: Some(refusal),
                    ..Default::default()
                },
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::HostMetrics => {
            write_resp(&mut stream, &host_metrics_response(host_metrics).await).await?
        }
        AttachRequest::ListAgentCards => {
            let list = crate::agent_cards::refresh(&registry, &state).await;
            let resp = AttachResponse {
                agent_cards: Some(list),
                ..AttachResponse::ok()
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::AgentOpened { pane_id, agent_id } => {
            crate::agent_cards::agent_opened(&registry, &state, &pane_id, agent_id.as_deref())
                .await;
            write_resp(&mut stream, &AttachResponse::ok()).await?
        }
        AttachRequest::ListFleetViews => {
            let resp = match crate::fleet_view_store::list(&registry, &state).await {
                Ok(list) => AttachResponse {
                    fleet_views: Some(list),
                    ..AttachResponse::ok()
                },
                Err(stalled) => AttachResponse::err(format!("list-fleet-views: {stalled}")),
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::RequestFleetView {
            dispatcher_pane_id,
            force,
            catalog_version,
        } => {
            let resp = match crate::fleet_view_store::request(
                &registry,
                &state,
                &dispatcher_pane_id,
                force,
                catalog_version,
            )
            .await
            {
                Ok(result) => AttachResponse {
                    fleet_view_request: Some(result),
                    ..AttachResponse::ok()
                },
                Err(reason) => AttachResponse::err(format!("request-fleet-view: {reason}")),
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::FleetControl {
            dispatcher_pane_id,
            revision,
            view_id,
            source_component_id,
            text,
            values,
            request_id,
        } => {
            let request = crate::fleet_view_store::FleetControlRequest {
                dispatcher_pane_id,
                revision,
                view_id,
                source_component_id,
                text,
                values,
                request_id,
            };
            let resp = match crate::fleet_view_store::control(&registry, &state, request).await {
                Ok(result) => AttachResponse {
                    fleet_control: Some(result),
                    ..AttachResponse::ok()
                },
                Err(reason) => AttachResponse::err(format!("fleet-control: {reason}")),
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::SendFleetViewMessage {
            dispatcher_pane_id,
            expected_agent_id,
            text,
            request_id,
        } => {
            let request = crate::fleet_view_store::FleetMessageRequest {
                dispatcher_pane_id,
                expected_agent_id,
                text,
                request_id,
            };
            let resp = match crate::fleet_view_store::message(&registry, &state, request).await {
                Ok(result) => AttachResponse {
                    fleet_view_message: Some(result),
                    ..AttachResponse::ok()
                },
                Err(reason) => AttachResponse::err(format!("send-fleet-view-message: {reason}")),
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::AgentCardCatalog => {
            let catalog = registry.agent_cards().catalog();
            let resp = AttachResponse {
                card_catalog: Some((*catalog).clone()),
                ..AttachResponse::ok()
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::InvokeCardAction {
            pane_id,
            agent_id,
            action_id,
            action_token,
            instance_id,
            request_id,
            confirm,
            text,
        } => {
            let request = crate::agent_cards::CardActionRequest {
                pane_id,
                agent_id,
                action_id,
                action_token,
                instance_id,
                request_id,
                confirm,
                text,
            };
            // A card's close is the same stop the desktop row's Close sends.
            let close = {
                let registry = Arc::clone(&registry);
                let state = state.clone();
                let event_tx = event_tx.clone();
                let worktree_registry = worktree_registry.clone();
                move |id: String, keep: bool| async move {
                    let (outcome, hold) = stop_agent_request(
                        &id,
                        keep,
                        &registry,
                        &state,
                        &event_tx,
                        &worktree_registry,
                    )
                    .await;
                    drop(hold);
                    outcome
                }
            };
            let result = crate::agent_cards::invoke(&registry, &state, request, close).await;
            let resp = AttachResponse {
                card_action: Some(result),
                ..AttachResponse::ok()
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::CardCatalogEdit { edit } => {
            // The daemon's own user config, never a path from the client.
            let path = crate::config::user_config_path();
            let edits = edit.is_some();
            let result = tokio::task::spawn_blocking(move || {
                crate::card_catalog::edit_user_catalog_at(&path, edit.as_ref())
            })
            .await;
            let resp = match result {
                Ok(Ok(catalog)) => {
                    if edits {
                        // The next card read resolves the file just written.
                        registry.agent_cards().forget_catalog();
                    }
                    AttachResponse {
                        card_catalog_edit: Some(catalog),
                        ..AttachResponse::ok()
                    }
                }
                Ok(Err(reason)) => AttachResponse::err(reason),
                Err(_) => AttachResponse::err("the catalog edit did not finish"),
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::InvokeCardActionBatch {
            mode,
            action_id,
            request_id,
            entries,
        } => {
            // Each close entry is the same stop a single press's close sends.
            // The batch runs on a task of its own, so the maker owns its
            // handles.
            let close = {
                let registry = Arc::clone(&registry);
                let state = state.clone();
                let event_tx = event_tx.clone();
                let worktree_registry = worktree_registry.clone();
                move || {
                    let registry = Arc::clone(&registry);
                    let state = state.clone();
                    let event_tx = event_tx.clone();
                    let worktree_registry = worktree_registry.clone();
                    move |id: String, keep: bool| async move {
                        let (outcome, hold) = stop_agent_request(
                            &id,
                            keep,
                            &registry,
                            &state,
                            &event_tx,
                            &worktree_registry,
                        )
                        .await;
                        drop(hold);
                        outcome
                    }
                }
            };
            let resp = match crate::agent_cards::invoke_batch(
                &registry,
                &state,
                mode,
                &request_id,
                &action_id,
                &entries,
                close,
            )
            .await
            {
                Ok(result) => AttachResponse {
                    card_action_batch: Some(result),
                    ..AttachResponse::ok()
                },
                Err(refusal) => AttachResponse::err(format!("invoke-card-action-batch: {refusal}")),
            };
            write_resp(&mut stream, &resp).await?
        }
        #[cfg(feature = "e2e")]
        AttachRequest::E2eComposerControl {
            pane_id,
            generation,
            operation,
        } => {
            let resp =
                e2e_composer_control(&registry, &state, &pane_id, generation, &operation).await;
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::RecordOrchestratorContext {
            pane_id,
            context_path,
        } => {
            let resp = match record_rearmed_context(&state, &pane_id, &context_path).await {
                Ok(()) => AttachResponse::ok(),
                Err(refusal) => AttachResponse::err(refusal),
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::SubscribeEvents { agent_cards } => {
            #[cfg(feature = "e2e")]
            crate::doorbell::record_for_test("subscribe-events");
            handle_subscribe_events(stream, event_tx, agent_cards).await?;
        }
        AttachRequest::SubscribeEventsWithSnapshot => {
            #[cfg(feature = "e2e")]
            crate::doorbell::record_for_test("subscribe-events-with-snapshot");
            handle_subscribe_events_with_snapshot(stream, event_tx, &registry, &state).await?;
        }
        AttachRequest::SubscribeTurnReplies { id } => {
            handle_subscribe_turn_replies(stream, &registry, id).await?;
        }
        AttachRequest::Hello {
            client_version: _,
            client_build_version,
            follow_on,
        } => {
            // PRD #76 M2.21: the daemon never enforces or rejects on
            // `client_version` — we always reply with our own
            // `PROTOCOL_VERSION` and let the caller decide. Centralizing the
            // policy on the client side means a newer client talking to an
            // older daemon (the upgrade-skew direction the daemon can't
            // detect anyway) still gets a sensible mismatch error instead of
            // the daemon rejecting what *would* be its own future shape.
            //
            // PRD #103 M1.2: log the client's build_version when present
            // for post-hoc debugging of mismatch reports. Same server
            // policy — never reject; the laptop decides.
            //
            // `client_build_version` is advisory, not trust-bearing: a
            // hostile or buggy client could embed newlines / ANSI escapes
            // that would corrupt log files or terminal display when an
            // operator tails the log. Pass through `escape_debug` to
            // render any control bytes as printable escapes before
            // formatting. The daemon-side `local_build_id()` is from our
            // own compile-time env and doesn't need the same treatment,
            // but escaping both keeps the log line consistently quoted.
            if let Some(cbv) = client_build_version.as_deref() {
                let daemon_build = crate::build_id::local_build_id();
                let cbv_safe = cbv.escape_debug().to_string();
                let daemon_build_safe = daemon_build.escape_debug().to_string();
                info!(
                    target: "daemon_protocol",
                    "Hello from client build_version=\"{cbv_safe}\" (daemon build_version=\"{daemon_build_safe}\")",
                );
            }
            // PRD #161 M1.1: enumerate the live registry so the reply carries
            // the running-agent summary (count + display names). The Part-A
            // restart prompt and Part-B connect nudge read it to say
            // "N running agents: …" before recycling the daemon. Additive and
            // optional — an older daemon omits it and the client tolerates
            // its absence.
            //
            // PRD #161 FIX 1 test knob: `DOT_AGENT_DECK_TEST_OMIT_RUNNING_AGENTS`
            // makes the reply OMIT `running_agents` (leave it `None`),
            // simulating a pre-#161 daemon so the cross-version None-agents
            // fallback (handshake FIX 1) can be exercised at L2. Gated behind
            // the same `cfg(any(test, debug_assertions))` as
            // `DOT_AGENT_DECK_BUILD_ID_OVERRIDE`, so a shipped release binary
            // compiles the hook out and can never be tricked into hiding its
            // live agents.
            #[cfg(any(test, debug_assertions))]
            let omit_running_agents =
                std::env::var_os("DOT_AGENT_DECK_TEST_OMIT_RUNNING_AGENTS").is_some();
            #[cfg(not(any(test, debug_assertions)))]
            let omit_running_agents = false;
            // PRD #819 M2/M5: advertise the project verbs explicitly, so a
            // client asks a stable question ("do you know this op?") instead
            // of string-matching serde's `unknown variant` message. Absence
            // means withhold — see `AttachResponse::capabilities`.
            // PRD #1487: and name this process, so an upgrade can tell its
            // successor from it.
            let mut resp = AttachResponse::hello(advertised_protocol_version())
                .with_capabilities()
                .with_instance_id();
            // PRD #1666 S3: the deck token every inbox address and message id
            // carries.
            resp.deck_id = Some(registry.inbox().deck().to_string());
            // Issue #1760: say whether a service manager restarts this daemon.
            resp.supervised =
                restart.install().supervisor != crate::daemon_restart::Supervisor::None;
            if !omit_running_agents {
                let records = registry.agent_records();
                let mut summary = RunningAgentsSummary::from_records(&records);
                // PRD #1790: a client of another build is about to ask
                // whether to restart this daemon, so say what the restart
                // does to each agent. Only then: the forecast reads the
                // journal, and every gated request opens with a `Hello`.
                let other_build = client_build_version
                    .as_deref()
                    .is_some_and(|theirs| theirs != crate::build_id::local_build_id());
                if other_build && !records.is_empty() {
                    let ids: Vec<String> = records.iter().map(|r| r.id.clone()).collect();
                    let forecaster = Arc::clone(&registry);
                    if let Ok(forecasts) = tokio::task::spawn_blocking(move || {
                        crate::auto_restore::forecast_registry(&forecaster, &ids)
                    })
                    .await
                    {
                        summary.forecast = records
                            .iter()
                            .map(|r| forecasts.get(&r.id).copied())
                            .collect();
                    }
                }
                resp = resp.with_running_agents(summary);
            }
            resp.hook_binary_notices = Some(state.read().await.hook_binaries.notices());
            // Issue #2330: the requests pending now, so a client that attaches
            // after a refusal shows it.
            resp.trust_requests = crate::trust_requests::list();
            write_resp(&mut stream, &resp).await?;
            // PRD #1589 (review on PR #1681): serve one more request on this
            // connection, so the verb a client gates on this reply reaches
            // this daemon and no other. One only: the follow-on request is
            // served as a fresh connection's first, without a follow-on of
            // its own.
            if follow_on && follow_on_allowed {
                // Bounded (review on PR #1681): a peer that goes silent here,
                // or sends a header and withholds the payload, would otherwise
                // hold this connection's client-count slot — deferring idle
                // shutdown — and the frame's allocation. Only the read is
                // bounded; serving the request may legitimately take longer.
                let frame =
                    match tokio::time::timeout(FOLLOW_ON_READ_TIMEOUT, read_frame(&mut stream))
                        .await
                    {
                        Ok(Ok(Some(frame))) => frame,
                        Ok(Ok(None)) => return Ok(()),
                        Ok(Err(e)) => return Err(e),
                        Err(_) => {
                            warn!(
                                timeout = ?FOLLOW_ON_READ_TIMEOUT,
                                "no follow-on request arrived after Hello; dropping the connection"
                            );
                            return Ok(());
                        }
                    };
                return Box::pin(handle_connection(
                    stream,
                    registry,
                    event_tx,
                    state,
                    shutdown,
                    scheduler,
                    reuse_registry,
                    worktree_registry,
                    restart,
                    host_metrics,
                    Some(frame),
                ))
                .await;
            }
        }
        AttachRequest::ReloadSchedules => {
            // PRD #127 M1.3: re-read the global config and diff/replace the
            // registered task set. A bad entry is surfaced via the notifier
            // and skipped; it never fails the reload. Then wake the idle
            // monitor (via the registry's change_notify) so a reload that
            // dropped the last enabled schedule lets the idle gate fire, and
            // one that added a schedule re-arms the carve-out.
            let loaded = crate::config::LoadedSchedules::load();
            scheduler.report_config_errors(&loaded.errors);
            scheduler.reload_apply(
                &loaded.tasks,
                crate::daemon::schedule_callback_factory(
                    registry.clone(),
                    reuse_registry.clone(),
                    event_tx.clone(),
                    state.clone(),
                ),
            );
            registry.change_notify().notify_one();
            let names = scheduler.registered_names();
            let mut resp = AttachResponse::ok();
            resp.agents = Some(names);
            write_resp(&mut stream, &resp).await?;
        }
        AttachRequest::RunNow { name } => {
            #[cfg(feature = "e2e")]
            crate::doorbell::record_for_test("run-now");
            // PRD #127 M1.5: fire the task now (the `schedule run-now` door).
            // Both started and skipped-still-running mean the task IS
            // registered → ok=true (so `wait_for_schedule_registered` and the
            // CLI treat it as success). PRD #127 C5: surface the started-vs-
            // skipped outcome in `agents` so the caller can report it
            // distinctly; an unknown task → ok=false.
            match scheduler.run_now(&name) {
                Ok(started) => {
                    let token = if started { "started" } else { "skipped" };
                    let mut resp = AttachResponse::ok();
                    resp.agents = Some(vec![token.to_string()]);
                    write_resp(&mut stream, &resp).await?
                }
                Err(e) => write_resp(&mut stream, &AttachResponse::err(e.to_string())).await?,
            }
        }
        // Issue #717: read-only preview of what a confirmed close would LEAVE
        // BEHIND, for the close-confirmation dialog. Peeks at the worktree
        // registry and probes `git status --porcelain`; removes nothing, takes
        // no registry entry, and answers `ok = true` with `kept_worktree: None`
        // when the close would leave nothing.
        AttachRequest::DispatchWorktreeClosePreview { pane_ids } => {
            let kept = crate::worktree::kept_worktree_preview(
                &registry.agent_records(),
                &worktree_registry,
                &pane_ids,
                CLOSE_PREVIEW_PROBE_TIMEOUT,
            )
            .await;
            let mut resp = AttachResponse::ok();
            resp.kept_worktree = kept;
            // Issue #1958: from the registry alone, after the probe and
            // whatever it answered. F3: each pane's owner is resolved the way
            // `StopAgent` resolves the agent it cleans up after — an exited
            // generation still holding its pane counts, since closing that pane
            // is what removes its tree — and through `agent_id_for_pane_any`,
            // which skips a generation a successor has since been published
            // over, so a retired agent does not answer for a reused pane.
            let owners: Vec<crate::agent_pty::AgentRecord> = pane_ids
                .iter()
                .filter_map(|pane| registry.agent_id_for_pane_any(pane))
                .filter_map(|id| registry.agent_record_any(&id))
                .collect();
            resp.dispatched_worktree = crate::worktree::dispatched_worktree_of_panes(
                &owners,
                &worktree_registry,
                &pane_ids,
            )
            .map(|path| path.to_string_lossy().into_owned());
            write_resp(&mut stream, &resp).await?
        }
        // PRD #819 M3. `ListProjects` answers from what the daemon already
        // holds — no new persistence, no filesystem browsing — and every
        // candidate is revalidated through the bounded reader before it is
        // offered, because an agent cwd or a scheduler `working_dir` need not be
        // a project at all.
        AttachRequest::ListProjects {} => {
            // Nothing caller-supplied to validate: the enumeration is derived
            // entirely from state the daemon already holds.
            let candidates = project_candidates(&registry, &state, &scheduler).await;
            let resp = match crate::project_resolve::run_bounded(move || {
                crate::project_resolve::resolve_candidates(&candidates)
            })
            .await
            {
                Ok(listing) => {
                    // `ok` even when the listing is empty: "this daemon knows
                    // nothing live" is an answer, not a failure, and it is the
                    // state the client renders its paste-a-path surface for.
                    let mut resp = AttachResponse::ok();
                    resp.projects = Some(listing);
                    resp
                }
                Err(e) => {
                    warn!(reason = %e, "list-projects could not complete");
                    AttachResponse::err(format!(
                        "{PROJECT_ERR_UNRESOLVED}: {}",
                        crate::project_resolve::ProjectResolveError::Internal.detail()
                    ))
                }
            };
            write_resp(&mut stream, &resp).await?
        }
        // PRD #819 M3. Resolve-only: one explicit path in, resolved through the
        // same bounded reader the enumeration uses. No directory walk, no
        // children, no parents, and resolving `/a/b` does not make `/a` or
        // `/a/b/c` known. The refusal's disclosure splits by trust — see
        // [`PROJECT_ERR_UNRESOLVED`].
        AttachRequest::ResolveProject { path } => {
            let resp = match validate_project_path(&path) {
                Err(message) => AttachResponse::err(message),
                Ok(()) => {
                    // The seed set is what decides whether this path gets the
                    // detailed diagnostic. Gathered here, on the async side,
                    // because it is pure in-memory state; the canonicalisation
                    // it is compared against happens inside the blocking half.
                    let seeds = project_candidates(&registry, &state, &scheduler).await;
                    match crate::project_resolve::run_bounded(move || {
                        crate::project_resolve::resolve_for_wire(&path, &seeds)
                    })
                    .await
                    {
                        Ok(Ok(project)) => {
                            let mut resp = AttachResponse::ok();
                            resp.project = Some(project);
                            resp
                        }
                        Ok(Err(refusal)) => AttachResponse::err(refusal),
                        Err(e) => {
                            warn!(reason = %e, "resolve-project could not complete");
                            AttachResponse::err(format!(
                                "{PROJECT_ERR_UNRESOLVED}: {}",
                                crate::project_resolve::ProjectResolveError::Internal.detail()
                            ))
                        }
                    }
                }
            };
            write_resp(&mut stream, &resp).await?
        }
        // PRD #819 M4: the only project verb that writes. Resolve one validated
        // config snapshot, check the revision the client believes it resolved
        // against, find the orchestration, compose the orchestrator context and
        // publish it — then report success. Nothing is started here, and a
        // failure at any step returns before the publish, which is what makes
        // "a failed preparation starts no roles" a property of the ordering
        // rather than of a cleanup path.
        //
        // Every field bound, with no `..` rest pattern, so the next field added
        // to the variant is a compile error at this seam rather than a value
        // silently dropped — the mistake `map_tab` in the desktop crate records
        // having made with `orchestration_cwd`.
        //
        // Issue #1045: both spellings of the verb share this one arm, so they
        // cannot drift in what they check or publish; they differ only in the
        // response field the answer rides on (`AttachResponse::prepared`).
        AttachRequest::PrepareOrchestration {
            path,
            orchestration,
            task,
            config_revision,
        }
        | AttachRequest::PrepareWorkflow {
            path,
            orchestration,
            task,
            config_revision,
        } => {
            // Always `Some` in this arm; the fallback is the current spelling
            // rather than a panic, because `handle_connection` serves other
            // clients too.
            let spelling = prepare_spelling.unwrap_or(PrepareSpelling::Orchestration);
            let resp = match refuse_prepare_where_unsupported()
                .and_then(|()| validate_project_path(&path))
                .and_then(|()| validate_task(&task))
            {
                Err(message) => AttachResponse::err(message),
                Ok(()) => {
                    // Same seed set, same reason, as the resolve arm: it is pure
                    // in-memory state and it is what decides whether a refusal
                    // carries the detailed diagnostic.
                    let seeds = project_candidates(&registry, &state, &scheduler).await;
                    // One bounded call, so the whole resolve → read →
                    // compose → publish sequence runs on ONE blocking thread
                    // under ONE permit. Splitting it would mean acquiring a
                    // second permit from inside work that already holds one,
                    // which is the shape that deadlocks a bounded pool.
                    //
                    // Issue #1233 item 4: under a deadline the daemon owns
                    // (`CAP_PREPARE_DEADLINE`), taken HERE so the permit wait
                    // counts against it, and handed to the work so a publish
                    // that finishes late is withdrawn rather than answered.
                    //
                    // Its audit: the ANSWER is bounded, not only the permit
                    // wait — a work still running and uncommitted at the
                    // deadline is answered as expired, and the shared latch
                    // makes it withdraw itself by its last gate.
                    let deadline =
                        tokio::time::Instant::now() + crate::project_resolve::PREPARE_DEADLINE;
                    let work_deadline = deadline.into_std();
                    match crate::project_resolve::run_bounded_answer(deadline, move |latch| {
                        crate::project_resolve::prepare_orchestration_before(
                            &path,
                            &orchestration,
                            &task,
                            config_revision.as_deref(),
                            &seeds,
                            Some(work_deadline),
                            &std::time::Instant::now,
                            Some(latch),
                        )
                    })
                    .await
                    {
                        Ok(Ok(Ok(prepared))) => AttachResponse::prepared(prepared, spelling),
                        Ok(Ok(Err(refusal))) => AttachResponse::err(refusal),
                        Ok(Err(expired)) => {
                            match expired {
                                crate::project_resolve::Expired::NoPermit => warn!(
                                    "prepare-orchestration refused: no project permit freed up \
                                     before its deadline"
                                ),
                                crate::project_resolve::Expired::Abandoned => warn!(
                                    "prepare-orchestration refused: its work was still running at \
                                     its deadline; it withdraws itself when it finishes"
                                ),
                            }
                            AttachResponse::err(
                                crate::project_resolve::preparation_expired_refusal(),
                            )
                        }
                        Err(e) => {
                            warn!(reason = %e, "prepare-orchestration could not complete");
                            AttachResponse::err(format!(
                                "{PROJECT_ERR_UNRESOLVED}: {}",
                                crate::project_resolve::ProjectResolveError::Internal.detail()
                            ))
                        }
                    }
                }
            };
            write_resp(&mut stream, &resp).await?
        }
        // Unreachable by construction: the normalisation above this `match`
        // rewrote every `StartPreparedAgent` into the `StartAgent` shape plus an
        // explicit token, and nothing between the two can mint one. It is an arm
        // rather than an `unreachable!()` because `handle_connection` serves
        // other clients and a panic would take one connection's bug out on all
        // of them — the same reasoning `PROJECT_ERR_UNIMPLEMENTED` records. If
        // this text is ever observed, the normalisation was edited and the spawn
        // path it feeds is what to read.
        AttachRequest::StartPreparedAgent { .. } => {
            warn!("start-prepared-agent reached the dispatch un-normalised — refusing the spawn");
            write_resp(
                &mut stream,
                &AttachResponse::err(
                    "start-prepared-agent: internal error — the prepared start was not \
                     normalised; nothing was started",
                ),
            )
            .await?
        }
        // PRD #1223 M1. One level of one directory, under
        // `crate::directory_listing`'s bounds. The filesystem work runs in the
        // new-agent queries' own pool (audit A4), taken with try-acquire: a full
        // pool refuses as `busy` rather than queueing, and a listing never holds
        // one of the project verbs' permits, so a burst of slow listings cannot
        // starve `ResolveProject` / `PrepareOrchestration`.
        AttachRequest::ListDirectories {
            path,
            include_hidden,
            include_symlinks,
            filter,
        } => {
            let options = crate::directory_listing::DirectoryListingOptions {
                include_hidden,
                include_symlinks,
                filter,
            };
            let resp = match crate::new_agent_options::run_new_agent_query(move || {
                crate::directory_listing::list_directories(path.as_deref(), &options)
            })
            .await
            {
                Ok(Ok(listing)) => {
                    let mut resp = AttachResponse::ok();
                    resp.directories = Some(listing);
                    resp
                }
                Ok(Err(refusal)) => AttachResponse::err(refusal),
                Err(crate::new_agent_options::NewAgentQueryError::Busy) => {
                    AttachResponse::err(new_agent_query_busy_refusal())
                }
                Err(crate::new_agent_options::NewAgentQueryError::Failed) => {
                    warn!("list-directories could not complete");
                    AttachResponse::err(format!(
                        "{PROJECT_ERR_UNRESOLVED}: {}",
                        crate::project_resolve::ProjectResolveError::Internal.detail()
                    ))
                }
            };
            write_resp(&mut stream, &resp).await?
        }
        // PRD #1223 M2. Read per request: the config file is on this host, the
        // registry is this build's, and the flag is this process's. The config
        // read is blocking file I/O, so it runs in the same bounded pool as the
        // listing (audit A4), with the same `busy` refusal when that is full.
        AttachRequest::NewAgentOptions {} => {
            let resp = match crate::new_agent_options::run_new_agent_query(
                crate::new_agent_options::for_this_daemon,
            )
            .await
            {
                Ok(mut options) => {
                    // Issue #1540: the deck's last command, from the daemon's
                    // in-memory snapshot — `get` takes no lock a writer holds
                    // across disk I/O, so it is read here rather than inside
                    // the blocking query. The store is bound first so the
                    // `AppState` guard is released before it is read.
                    let store = state.read().await.last_command_store();
                    options.last_command = store.and_then(|store| store.get());
                    let mut resp = AttachResponse::ok();
                    resp.new_agent_options = Some(options);
                    resp
                }
                Err(crate::new_agent_options::NewAgentQueryError::Busy) => {
                    AttachResponse::err(new_agent_query_busy_refusal())
                }
                Err(crate::new_agent_options::NewAgentQueryError::Failed) => {
                    warn!("new-agent-options could not complete");
                    AttachResponse::err(
                        "new-agent-options: the daemon could not complete the request",
                    )
                }
            };
            write_resp(&mut stream, &resp).await?
        }
        // PRD #1885: what a client shows before it starts an orchestration, and
        // the approval it records on the user's answer. Both read the config
        // through the bounded project reader, on the bounded project pool.
        AttachRequest::ProjectTrustState {
            path,
            orchestration,
        } => {
            let resp = match validate_project_path(&path) {
                Err(message) => AttachResponse::err(message),
                Ok(()) => project_trust_reply(
                    crate::project_resolve::run_bounded(move || {
                        let dir = trust_config_dir(&path)?;
                        trust_view_now(&dir, &orchestration)
                    })
                    .await,
                ),
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::ApproveProjectTrust {
            path,
            orchestration,
            digest,
        } => {
            let resp = match validate_project_path(&path) {
                Err(message) => AttachResponse::err(message),
                Ok(()) => project_trust_reply(
                    crate::project_resolve::run_bounded(move || {
                        let dir = trust_config_dir(&path)?;
                        let store = crate::project_trust::TrustStore::default_location();
                        match crate::project_trust::approve_if_unchanged_with(
                            &store,
                            &dir,
                            &orchestration,
                            &digest,
                            &read_trust_config,
                        )? {
                            crate::project_trust::ApproveOutcome::Approved => {
                                tracing::info!(
                                    project = %dir.display(),
                                    orchestration = %orchestration,
                                    "a client approved the orchestration's commands and prompts"
                                );
                                let view = trust_view_now(&dir, &orchestration)?;
                                // Issue #2330: close the in-deck request for
                                // this text in every client.
                                crate::trust_requests::note_approved(
                                    std::path::Path::new(&view.project),
                                    &view.orchestration,
                                    &digest,
                                );
                                Ok(view)
                            }
                            crate::project_trust::ApproveOutcome::Stale => {
                                Err(crate::project_trust::TrustError::Config(format!(
                                    "{PROJECT_ERR_TRUST_TEXT_CHANGED}: the orchestration's \
                                     commands or prompts changed since they were shown, so \
                                     nothing was approved; show the new text and ask again"
                                )))
                            }
                        }
                    })
                    .await,
                ),
            };
            write_resp(&mut stream, &resp).await?
        }
        // Issue #824: write a project orchestration's role commands, on the
        // bounded project pool, under one project permit.
        AttachRequest::SetProjectRoleCommands {
            path,
            orchestration,
            expected_revision,
            roles,
        } => {
            let checked = validate_project_path(&path).and_then(|()| {
                crate::project_config_write::validate_edits(&expected_revision, &roles)
                    .map_err(|e| e.refusal())
            });
            let resp = match checked {
                Err(message) => AttachResponse::err(message),
                Ok(()) => role_commands_reply(
                    crate::project_resolve::run_bounded(move || {
                        let dir = trust_config_dir(&path)?;
                        let store = crate::project_trust::TrustStore::default_location();
                        match crate::project_config_write::set_role_commands(
                            &store,
                            &dir,
                            &orchestration,
                            &expected_revision,
                            &roles,
                        ) {
                            Ok(_) => {
                                tracing::info!(
                                    project = %dir.display(),
                                    orchestration = %orchestration,
                                    roles = roles.len(),
                                    "a client wrote role commands into the project config"
                                );
                                Ok(role_commands_written(&dir, || {
                                    trust_view_now(&dir, &orchestration)
                                }))
                            }
                            Err(e) => {
                                if let crate::project_config_write::WriteError::Store(reason) = &e {
                                    warn!(reason = %reason, "role-command write: the approval store could not be used");
                                }
                                Err(crate::project_trust::TrustError::Config(e.refusal()))
                            }
                        }
                    })
                    .await,
                ),
            };
            write_resp(&mut stream, &resp).await?
        }
        // Issue #2330: the user declined an in-deck approval request.
        AttachRequest::DenyTrustRequest { id, digest } => {
            let (_, list) = crate::trust_requests::deny(id, &digest);
            let resp = match list {
                Some(list) => {
                    let mut resp = AttachResponse::ok();
                    resp.trust_requests = Some(list);
                    resp
                }
                None => AttachResponse::err(
                    "deny-trust-request: this daemon raises no approval requests",
                ),
            };
            write_resp(&mut stream, &resp).await?
        }
        // Issue #1540: set the deck's last command only if it has none. `ok`
        // whether or not it was taken — the caller has nothing to do either way.
        AttachRequest::SeedLastCommand { command } => {
            // Bound in its own statement so the `AppState` read guard is
            // dropped before the store is used. The value is taken in memory
            // and written on a detached task, so the answer never waits for
            // the disk — the same shape as a form start's record.
            let store = state.read().await.last_command_store();
            if let Some(store) = store
                && store.remember_if_empty(&command) == crate::last_command::StoreOutcome::Set
            {
                persist_last_command(store, "seed-last-command");
            }
            write_resp(&mut stream, &AttachResponse::ok()).await?
        }
        AttachRequest::PostMessage {
            pane_id,
            expected_agent_id,
            subject,
            body,
            spill_path,
            origin,
        } => {
            let resp = post_message(
                &registry,
                &pane_id,
                expected_agent_id.as_deref(),
                subject,
                body,
                spill_path,
                origin,
            );
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::GenerateConfig {
            pane_id,
            expected_agent_id,
        } => {
            let resp =
                generate_config(&registry, &state, &pane_id, expected_agent_id.as_deref()).await;
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::InboxRetry {
            pane_id,
            agent_id,
            message_id,
            revision,
            request_id,
        }
        | AttachRequest::InboxCancel {
            pane_id,
            agent_id,
            message_id,
            revision,
            request_id,
        } if !is_valid_message_id_text(&message_id) => {
            let _ = (pane_id, agent_id, revision, request_id);
            let resp = AttachResponse {
                ok: true,
                inbox_action: Some(InboxActionReply {
                    outcome: InboxActionOutcome::Unknown,
                    revision: None,
                }),
                ..AttachResponse::default()
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::InboxRetry {
            pane_id,
            agent_id,
            message_id,
            revision,
            request_id,
        } => {
            let hub = std::sync::Arc::clone(registry.inbox());
            let reply = hub.inbox_action(
                &pane_id,
                &agent_id,
                &message_id,
                revision,
                true,
                &request_id,
            );
            let resp = AttachResponse {
                ok: true,
                inbox_action: Some(reply),
                ..AttachResponse::default()
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::InboxCancel {
            pane_id,
            agent_id,
            message_id,
            revision,
            request_id,
        } => {
            let hub = std::sync::Arc::clone(registry.inbox());
            let reply = hub.inbox_action(
                &pane_id,
                &agent_id,
                &message_id,
                revision,
                false,
                &request_id,
            );
            let resp = AttachResponse {
                ok: true,
                inbox_action: Some(reply),
                ..AttachResponse::default()
            };
            write_resp(&mut stream, &resp).await?
        }
        AttachRequest::ListInbox { pane_id, bodies } => {
            let hub = registry.inbox();
            let messages = match (pane_id.as_deref(), bodies) {
                (Some(pane), false) => hub.list(pane),
                (None, false) => hub.list_all(),
                (pane, true) => hub.list_with_bodies(pane),
            };
            let resp = AttachResponse {
                ok: true,
                inbox_messages: Some(messages),
                ..AttachResponse::default()
            };
            write_resp(&mut stream, &resp).await?
        }
    }
    Ok(())
}

/// PRD #1666: [`AttachRequest::PostMessage`]'s handling — bind the message to
/// the pane's live agent and post it to the inbox.
fn post_message(
    registry: &AgentPtyRegistry,
    pane_id: &str,
    expected_agent_id: Option<&str>,
    subject: String,
    body: String,
    spill_path: Option<String>,
    origin: crate::inbox_hub::PostOrigin,
) -> AttachResponse {
    post_message_as(
        "post-message",
        registry,
        pane_id,
        expected_agent_id,
        subject,
        body,
        spill_path,
        origin,
    )
}

/// PRD #2119: [`AttachRequest::GenerateConfig`]'s handling — compose the
/// configuration request for the working directory THIS daemon holds for
/// `pane_id`, and post it exactly as [`post_message`] posts a client's message:
/// the same binding to the pane's live agent, the same admission, the same
/// liveness recheck. The directory is the pane's role directory when it is an
/// orchestration role, else the directory its live agent was started in; never
/// the client's, so a client on another host or version cannot change what the
/// agent is asked to inspect.
async fn generate_config(
    registry: &AgentPtyRegistry,
    state: &SharedState,
    pane_id: &str,
    expected_agent_id: Option<&str>,
) -> AttachResponse {
    let Some(live) = registry.pane_current_agent_id(pane_id) else {
        return AttachResponse::err(format!(
            "generate-config: pane {pane_id} has no live agent; nothing was posted"
        ));
    };
    if let Some(expected) = expected_agent_id
        && expected != live
    {
        return AttachResponse::err(format!(
            "generate-config: pane {pane_id} is now occupied by another agent than {expected}; \
             nothing was posted"
        ));
    }
    let role_cwd = state.read().await.pane_cwd_map.get(pane_id).cloned();
    let cwd = role_cwd.or_else(|| registry.agent_record_any(&live).and_then(|r| r.cwd));
    let Some(cwd) = cwd else {
        return AttachResponse::err(format!(
            "generate-config: the deck knows no project directory for pane {pane_id}; \
             nothing was posted"
        ));
    };
    // The check of `<cwd>/.dot-agent-deck.toml` runs off the async runtime and
    // bounded, with no lock held. When it times out, the request is the
    // conditional one ("if the file exists, read it first and propose
    // changes…"), never the create request: the file may well exist.
    let body = crate::config_gen::config_gen_prompt_checked(&cwd).await;
    // Bind the post to the agent sampled above, whether or not the caller named
    // one: the prompt was composed for that agent's directory, so an agent
    // that replaced it while the directory was being read must receive nothing.
    post_message_as(
        "generate-config",
        registry,
        pane_id,
        Some(live.as_str()),
        crate::config_gen::CONFIG_GEN_SUBJECT.to_string(),
        body,
        None,
        crate::inbox_hub::PostOrigin::ConfigGen,
    )
}

/// [`post_message`] with its errors prefixed by `verb`, the request that asked.
#[allow(clippy::too_many_arguments)]
fn post_message_as(
    verb: &str,
    registry: &AgentPtyRegistry,
    pane_id: &str,
    expected_agent_id: Option<&str>,
    subject: String,
    body: String,
    spill_path: Option<String>,
    origin: crate::inbox_hub::PostOrigin,
) -> AttachResponse {
    let Some(live) = registry.pane_current_agent_id(pane_id) else {
        return AttachResponse::err(format!(
            "{verb}: pane {pane_id} has no live agent; nothing was posted"
        ));
    };
    if let Some(expected) = expected_agent_id
        && expected != live
    {
        return AttachResponse::err(format!(
            "{verb}: pane {pane_id} is now occupied by another agent than {expected}; \
             nothing was posted"
        ));
    }
    let mut content = crate::inbox::Content {
        from: crate::inbox::Sender::Deck {
            reason: origin.reason().to_string(),
        },
        subject,
        body,
        body_trust: crate::inbox::BodyTrust::Trusted,
        spill_path: spill_path.map(std::path::PathBuf::from),
        id: None,
        preface: None,
        provenance: None,
    };
    let to = crate::inbox::Recipient::bound(pane_id, live.clone());
    // Audit F2: a post the inbox would refuse is refused before anything is
    // saved for it.
    if let Err(error) = registry.inbox().admit_direct(&to, &content) {
        return AttachResponse::err(format!("{verb}: {error}"));
    }
    // PRD #1666 hardening H4: a body too long to hand over whole is saved to
    // a file the block names, or the post is refused.
    let dirs = crate::inbox_hub::spill_dirs(registry, pane_id, Some(live.as_str()));
    let deck = registry.inbox().deck();
    let spill = match crate::inbox_hub::off_the_executor(|| {
        crate::inbox_hub::retain_full_body_minted(&deck, pane_id, &mut content, &dirs)
    }) {
        Ok(spill) => spill,
        Err(error) => return AttachResponse::err(format!("{verb}: {error}")),
    };
    // PR #1735 fifth review (N4): the agent sampled above is asked about again
    // under the inbox's lock, right before the message goes in, so a message
    // never lands after that agent's exit sweep. A refusal removes the saved
    // body.
    let still_live = || registry.pane_current_agent_id(pane_id).as_deref() == Some(live.as_str());
    match registry.inbox().post_direct_where(to, content, &still_live) {
        Ok(id) => {
            registry.inbox().own_spill(spill, &id);
            AttachResponse::with_id(id.to_string())
        }
        Err(error) => AttachResponse::err(format!("{verb}: {error}")),
    }
}

/// Issue #1540: make `command` the deck's last command in memory — no I/O, so
/// the caller may reply straight after — and write it to disk on a detached
/// blocking task ([`persist_last_command`]). A daemon with no store installed —
/// a test harness — records nothing. Never fails the caller: the start it
/// follows has already been accepted.
async fn record_last_command(state: &SharedState, command: &str) {
    // `let … else` drops the `AppState` read guard at the end of this
    // statement.
    let Some(store) = state.read().await.last_command_store() else {
        return;
    };
    if store.remember(command) == crate::last_command::StoreOutcome::Set {
        persist_last_command(store, "start-agent");
    }
}

/// Issue #1540: write the store's current value to disk on a detached blocking
/// task, so no reply waits for the state directory. The store writes whatever
/// value is newest when the task runs and skips one already on disk, so tasks
/// finishing out of order cannot leave an older command on disk. A failure is
/// logged under `verb` with the store's error, which names a path and never the
/// command.
fn persist_last_command(store: Arc<crate::last_command::LastCommandStore>, verb: &'static str) {
    drop(tokio::task::spawn_blocking(move || {
        if let Err(error) = store.persist() {
            warn!(verb, %error, "could not persist the last command");
        }
    }));
}

/// PRD #819 M3: the daemon's enumeration seeds, gathered from state it already
/// holds.
///
/// Four sources, and **all four are candidates rather than projects** — an
/// ordinary agent cwd or a scheduled task's working directory need not hold a
/// `.dot-agent-deck.toml` at all, so
/// [`crate::project_resolve::resolve_candidates`] revalidates every one before
/// it is offered:
///
/// 1. the daemon's own startup cwd, captured once in
///    [`crate::daemon::run_daemon_with`];
/// 2. `AgentRecord.cwd` for every live agent;
/// 3. `TabMembership::Orchestration::orchestration_cwd` for every orchestration
///    role;
/// 4. every registered schedule's `working_dir`.
///
/// This function touches **no filesystem**, which is why it runs on the async
/// side: it reads two in-memory registries and the daemon's `AppState`. The
/// `live` join is the same one [`AttachRequest::ListAgents`] performs, and it is
/// here for one reason — `AgentRecord.live` is what carries
/// [`crate::state::SessionSnapshot::last_activity_ms`], the real timestamp the
/// primary nomination prefers over `spawned_at_ms`.
async fn project_candidates(
    registry: &Arc<AgentPtyRegistry>,
    state: &SharedState,
    scheduler: &Arc<crate::scheduler::Scheduler>,
) -> Vec<crate::project_resolve::ProjectCandidate> {
    let mut records = registry.agent_records();
    {
        let guard = state.read().await;
        guard.attach_live_sessions(&mut records);
    }
    crate::project_resolve::collect_candidates(
        crate::project_resolve::daemon_startup_cwd().as_deref(),
        &records,
        &scheduler.registered_working_dirs(),
    )
}

/// PRD #819 M2/A5: the wire-boundary check every caller-supplied project path
/// passes **before** any filesystem access.
///
/// It reuses [`crate::agent_pty::is_valid_orchestration_cwd`] rather than
/// spelling a second validator, because that predicate is already exactly this
/// shape — non-empty, at most [`crate::agent_pty::CWD_MAX_LEN`] (4096) bytes,
/// free of ASCII control characters, and absolute for this platform — and it is
/// already the rule applied to the `orchestration_cwd` these paths become. A
/// path that survives here and a path the daemon will later accept as an
/// orchestration identity are then the same set by construction.
///
/// Non-UTF-8 needs no check here and is not lossily converted: the frame is
/// JSON and `path` is a `String`, so a non-UTF-8 byte sequence fails the frame
/// decode and never reaches this function. That is a refusal, which is the
/// intended outcome.
///
/// On refusal it returns the message the caller wraps in an
/// [`AttachResponse::err`], and that message names no path. See
/// [`PROJECT_ERR_INVALID_PATH`].
/// PRD #819 audit fix: refuse [`AttachRequest::PrepareOrchestration`] (in either
/// spelling) outright where
/// the publish cannot deliver its owner-only, reparse-safe guarantee.
///
/// **First, before the path and the task are even validated.** The refusal is a
/// property of the build rather than of the request, so it must not depend on
/// the request being well-formed — and reporting "invalid path" on a platform
/// where no path would have worked sends the operator after the wrong thing.
///
/// See [`PROJECT_ERR_UNSUPPORTED_PLATFORM`] for why this is a refusal rather
/// than a Windows DACL implementation, and note that the verb is also absent
/// from [`DAEMON_CAPABILITIES`] there, so a client that negotiates never reaches
/// this line.
fn refuse_prepare_where_unsupported() -> Result<(), String> {
    #[cfg(unix)]
    {
        Ok(())
    }
    #[cfg(not(unix))]
    {
        Err(format!(
            "{PROJECT_ERR_UNSUPPORTED_PLATFORM}: this daemon cannot publish an orchestrator \
             context with owner-only permissions on this platform, so preparing an orchestration \
             is refused; launch the orchestration from a daemon running on Unix"
        ))
    }
}

/// PRD #819 audit follow-up: the same refusal for
/// [`AttachRequest::StartPreparedAgent`], for the same reason one hop earlier.
///
/// Not a property of the request: [`refuse_prepare_where_unsupported`] refuses
/// every preparation on such a build, and the `PrepareOrchestration` arm is the only
/// production path to [`crate::prep_token::issue`] — so this daemon can never
/// have issued a token, and every prepared start on it is answering for a
/// preparation that could not have happened. `PROJECT_ERR_STALE_TOKEN` would also be true of that and is
/// the wrong sentence — it sends an operator after an expiry or a client bug
/// instead of after the platform. The verb is withheld from
/// [`DAEMON_CAPABILITIES`] there too, so a client that negotiates never reaches
/// this line.
fn refuse_prepared_start_where_unsupported() -> Result<(), String> {
    #[cfg(unix)]
    {
        Ok(())
    }
    #[cfg(not(unix))]
    {
        Err(format!(
            "{PROJECT_ERR_UNSUPPORTED_PLATFORM}: this daemon cannot prepare an orchestration on \
             this platform, so it holds no preparation to start a role against; launch the \
             orchestration from a daemon running on Unix"
        ))
    }
}

/// PRD #1223 audit V6: whether the TARGET platform's environment treats two
/// spellings of a name as one variable.
///
/// Windows does — `GetEnvironmentVariable` is case-insensitive and
/// `portable-pty` folds colliding keys when it builds the child's block — so
/// `DOT_AGENT_DECK_PANE_ID` and `dot_agent_deck_pane_id` are ONE variable
/// there and only one of the two values survives into the child. Every Unix
/// treats them as two.
const ENV_KEYS_ARE_CASE_INSENSITIVE: bool = cfg!(windows);

/// Whether `key` names the pane-id variable under `case_insensitive` key
/// equivalence.
///
/// Parameterised rather than reading the constant directly so the Windows rule
/// is testable on every platform: the bug it closes is one a Unix CI can
/// otherwise never execute.
///
/// # The fold is Unicode, not ASCII (audit W4)
///
/// The case-insensitive branch must agree with whatever the spawn actually
/// does, and that is `portable-pty`'s: `EnvEntry::map_key`
/// (`cmdbuilder.rs`) folds a Windows key with `str::to_lowercase`, which is
/// the FULL Unicode mapping. An `eq_ignore_ascii_case` here saw fewer
/// collisions than the spawn map does — `DOT_AGENT_DEC\u{212A}_PANE_ID`
/// (KELVIN SIGN) lowercases to the canonical key there, so an env carrying it
/// beside `DOT_AGENT_DECK_PANE_ID` passed as a single valid entry while the
/// child's block held one variable whose value was whichever spelling came
/// last. Folding the same way is what keeps the id this validates and the id
/// the child receives one id.
fn is_pane_id_key(key: &str, case_insensitive: bool) -> bool {
    if case_insensitive {
        key.to_lowercase() == DOT_AGENT_DECK_PANE_ID.to_lowercase()
    } else {
        key == DOT_AGENT_DECK_PANE_ID
    }
}

/// PRD #1223 audit F7: the pane id a start carries when it carries exactly
/// ONE `DOT_AGENT_DECK_PANE_ID` entry and that entry is valid; `None` for a
/// missing, invalid or duplicated one.
///
/// The spawn arm's own `pane_id_env` takes the FIRST entry, while the child's
/// environment is built entry by entry with the last one winning — so a
/// duplicated key would register, seed and route by one id while the agent's
/// hooks report the other. The start paths that depend on the id (an
/// authoring seed, a configured role's registration and Pi seed) therefore
/// refuse anything but a single valid entry, before anything spawns. The
/// unflagged starts keep their existing first-entry reading.
///
/// Keys are compared under the target platform's own equivalence (audit V6):
/// an exact-case comparison would let a Windows request carry a canonical entry
/// and a differently-cased one, pass as a single valid entry, and hand the
/// child the OTHER value — registering and seeding by an id the agent does not
/// have. [`is_pane_id_key`] is what the extraction below uses too, so the id
/// this validates and the id the spawn arm registers are chosen by one rule.
fn sole_valid_pane_id(env: &[(String, String)]) -> Option<&str> {
    sole_valid_pane_id_under(env, ENV_KEYS_ARE_CASE_INSENSITIVE)
}

/// [`sole_valid_pane_id`] with the platform's key equivalence supplied.
fn sole_valid_pane_id_under(env: &[(String, String)], case_insensitive: bool) -> Option<&str> {
    let mut entries = env
        .iter()
        .filter(|(key, _)| is_pane_id_key(key, case_insensitive));
    let (_, value) = entries.next()?;
    if entries.next().is_some() || !is_valid_pane_id_env(value) {
        return None;
    }
    Some(value)
}

/// PRD #1885: the canonical directory a trust request names.
fn trust_config_dir(path: &str) -> Result<std::path::PathBuf, crate::project_trust::TrustError> {
    crate::project_resolve::canonicalize_project_dir(std::path::Path::new(path)).map_err(|_| {
        crate::project_trust::TrustError::Config(format!(
            "{PROJECT_ERR_UNRESOLVED}: that path is not a project directory"
        ))
    })
}

/// PRD #1885: read a trust request's config through the bounded project reader.
/// Its errors are reduced to one sentence: the path is client-selected, and the
/// parser's message quotes file content.
fn read_trust_config(
    dir: &std::path::Path,
) -> Result<crate::project_config::ProjectConfig, crate::project_trust::TrustError> {
    crate::project_resolve::read_project_config(dir).map_err(|e| {
        warn!(project = %dir.display(), reason = %e, "project trust: the config did not read");
        crate::project_trust::TrustError::Config(format!(
            "{PROJECT_ERR_UNRESOLVED}: that project's config could not be read"
        ))
    })
}

/// PRD #1885: the trust view of `orchestration` in the config in `dir`, read
/// now, carrying the [`crate::project_resolve::config_revision`] of the same
/// bytes the roles were read from. A client that approves this text launches
/// with that revision, so an approval of text the user was re-shown after it
/// changed does not start against the revision listed before the change (and
/// get refused as stale), while a config that moves again after this read is
/// still refused by the launch's own revision check.
fn trust_view_now(
    dir: &std::path::Path,
    orchestration: &str,
) -> Result<crate::project_trust::ProjectTrustView, crate::project_trust::TrustError> {
    let (config, revision) = crate::project_resolve::read_project_config_with_revision(dir)
        .map_err(|e| {
            warn!(project = %dir.display(), reason = %e, "project trust: the config did not read");
            crate::project_trust::TrustError::Config(format!(
                "{PROJECT_ERR_UNRESOLVED}: that project's config could not be read"
            ))
        })?;
    let approvals = crate::project_trust::TrustStore::default_location()
        .load()
        .map_err(crate::project_trust::TrustError::Store)?;
    let mut view =
        crate::project_trust::inspect_config(&approvals, dir, &config, orchestration)?.view();
    view.config_revision = Some(revision);
    Ok(view)
}

/// Issue #824 (Qodo): what a [`AttachRequest::SetProjectRoleCommands`] that
/// wrote the file answers — the trust view of the new text, or, when that text
/// could not be read back, only that the write happened.
#[derive(Debug)]
enum RoleCommandsWritten {
    View(crate::project_trust::ProjectTrustView),
    /// The file was replaced, but reading it back failed. The reply must not
    /// be a refusal: a client would tell the user nothing was saved.
    Unread,
}

/// Issue #824 (Qodo): read the new text back after a role-command write that
/// succeeded. A failing read is logged and becomes [`RoleCommandsWritten::Unread`]
/// rather than a refusal, because the file was already written.
fn role_commands_written(
    dir: &std::path::Path,
    reread: impl FnOnce() -> Result<
        crate::project_trust::ProjectTrustView,
        crate::project_trust::TrustError,
    >,
) -> RoleCommandsWritten {
    match reread() {
        Ok(view) => RoleCommandsWritten::View(view),
        Err(e) => {
            warn!(
                project = %dir.display(),
                reason = ?e,
                "role-command write: the file was written, but its new text could not be read back"
            );
            RoleCommandsWritten::Unread
        }
    }
}

/// Issue #824: the reply to [`AttachRequest::SetProjectRoleCommands`]. A
/// refusal and a written view answer as [`project_trust_reply`] does; a write
/// whose new text could not be read back answers `ok` with no
/// [`AttachResponse::project_trust`], so the client knows it was written and
/// reads the project again.
fn role_commands_reply(
    outcome: Result<
        Result<RoleCommandsWritten, crate::project_trust::TrustError>,
        crate::project_resolve::ProjectResolveError,
    >,
) -> AttachResponse {
    match outcome {
        Ok(Ok(RoleCommandsWritten::Unread)) => AttachResponse::ok(),
        Ok(Ok(RoleCommandsWritten::View(view))) => project_trust_reply(Ok(Ok(view))),
        Ok(Err(e)) => project_trust_reply(Ok(Err(e))),
        // The blocking write did not finish as a task (it panicked or was
        // cancelled), so whether the file was replaced is not known. Said
        // without a refusal code, which a client words as "nothing was saved".
        Err(e) => {
            warn!(reason = %e, "role-command write could not complete");
            AttachResponse::err(ROLE_COMMANDS_OUTCOME_UNKNOWN)
        }
    }
}

/// Issue #824 (Qodo): a role-command write that did not finish as a task. No
/// refusal code leads it, because nothing says the file was left alone.
const ROLE_COMMANDS_OUTCOME_UNKNOWN: &str =
    "the daemon could not finish the write, so whether the file changed is not known";

/// PRD #1885: the reply to a trust request.
fn project_trust_reply(
    outcome: Result<
        Result<crate::project_trust::ProjectTrustView, crate::project_trust::TrustError>,
        crate::project_resolve::ProjectResolveError,
    >,
) -> AttachResponse {
    match outcome {
        Ok(Ok(view)) => {
            let mut resp = AttachResponse::ok();
            resp.project_trust = Some(view);
            resp
        }
        Ok(Err(crate::project_trust::TrustError::Config(message))) => AttachResponse::err(message),
        Ok(Err(crate::project_trust::TrustError::NoOrchestration { .. })) => {
            AttachResponse::err(crate::project_resolve::no_such_orchestration_refusal())
        }
        Ok(Err(crate::project_trust::TrustError::NoConfig(_))) => AttachResponse::err(format!(
            "{PROJECT_ERR_UNRESOLVED}: that directory holds no project config"
        )),
        Ok(Err(crate::project_trust::TrustError::Store(e))) => {
            warn!(reason = %e, "project trust: the approval store could not be used");
            AttachResponse::err(format!(
                "{PROJECT_ERR_UNRESOLVED}: the approval store could not be read or written"
            ))
        }
        Err(e) => {
            warn!(reason = %e, "project trust could not complete");
            AttachResponse::err(format!(
                "{PROJECT_ERR_UNRESOLVED}: {}",
                crate::project_resolve::ProjectResolveError::Internal.detail()
            ))
        }
    }
}

fn validate_project_path(path: &str) -> Result<(), String> {
    if crate::agent_pty::is_valid_orchestration_cwd(path) {
        return Ok(());
    }
    Err(format!(
        "{PROJECT_ERR_INVALID_PATH}: project path must be absolute, non-empty, \
         free of control characters, and at most {} bytes",
        crate::agent_pty::CWD_MAX_LEN
    ))
}

/// PRD #819 M2/A5: the wire-boundary bound on
/// [`AttachRequest::PrepareOrchestration`]'s caller-supplied `task`, applied before
/// any filesystem work.
///
/// The bound is [`crate::bounded_read::MAX_TASK_BYTES`] — the constant issue
/// #328 already established and documented for exactly this input class, task
/// prose destined for an agent's prompt. Reusing it keeps one justified number
/// rather than inventing a second. The desktop applies its own tighter 64 KiB
/// check at its UI seam, and that is a client affordance this daemon does not
/// rely on: the audit's requirement is a server-side bound, and a bound that
/// only exists in one client is not one.
///
/// A NUL is refused alongside the length, because the text is destined for a
/// markdown file the daemon writes and the desktop already refuses one at its
/// own seam — so this stays a strict superset of the client's shape check.
fn validate_task(task: &str) -> Result<(), String> {
    if task.len() as u64 > crate::bounded_read::MAX_TASK_BYTES {
        return Err(format!(
            "{PROJECT_ERR_TASK_REJECTED}: task must be at most {} bytes",
            crate::bounded_read::MAX_TASK_BYTES
        ));
    }
    if task.contains('\0') {
        return Err(format!(
            "{PROJECT_ERR_TASK_REJECTED}: task must contain no NUL"
        ));
    }
    Ok(())
}

/// The pause between two keys of a form answered by keys. Codex draws the
/// next question after each digit; the pending question is re-checked before
/// every key. Chosen, not measured — the lane-2 Codex test is what pins it.
const ANSWER_KEY_GAP: Duration = Duration::from_millis(400);

/// PRD #211 (audit, CWE-345): why an Antigravity answer was not typed — the
/// pane's screen does not show the menu the question offers. Both clients show
/// it with the refusal.
pub const ANTIGRAVITY_MENU_NOT_SHOWN: &str =
    "the agent's screen does not show this menu, so nothing was sent; answer it in the terminal";

/// PRD #1631: [`AttachRequest::AnswerQuestion`]'s handler, for a client that
/// read `agent_id`'s pending question just now — [`answer_question_at`] naming
/// the revision pending at the call (`None` when nothing is pending).
#[cfg(test)]
pub(crate) async fn answer_question(
    registry: &Arc<AgentPtyRegistry>,
    state: &SharedState,
    event_tx: &broadcast::Sender<BroadcastMsg>,
    agent_id: &str,
    question_id: &str,
    answers: &[crate::question::QuestionAnswer],
    confirmed_always: bool,
) -> Result<(), crate::question::AnswerRefusal> {
    let pane_id = registry
        .agent_records()
        .into_iter()
        .find(|r| r.id == agent_id)
        .and_then(|r| r.pane_id_env);
    let revision = state
        .read()
        .await
        .pending_question_for(agent_id, pane_id.as_deref())
        .and_then(|(_, question)| question.revision);
    answer_question_at(
        registry,
        state,
        event_tx,
        agent_id,
        question_id,
        revision,
        answers,
        confirmed_always,
    )
    .await
}

/// PRD #1666 part 3 (Q35-17, OQ6): settle an answer a fence held: name its
/// physical `outcome` by the request's `client_token`, when it carried one,
/// among `agent_id`'s settlements, and clear the question's `answer_queued`,
/// in one state write so no snapshot shows the flag gone without the outcome.
async fn settle_held_answer(
    state: &SharedState,
    agent_id: &str,
    pane_id: &str,
    question_id: &str,
    revision: Option<u64>,
    client_token: Option<u64>,
    outcome: crate::question::SettlementOutcome,
) {
    let mut guard = state.write().await;
    if let (Some(client_token), Some(revision)) = (client_token, revision) {
        guard.push_answer_settlement(
            agent_id,
            crate::question::AnswerSettlement {
                question_id: question_id.to_string(),
                revision,
                client_token,
                outcome,
            },
            std::time::Instant::now(),
        );
    }
    guard.set_answer_queued(pane_id, question_id, revision, false);
}

/// [`answer_question_tokened_at`] for a request with no client token, as
/// every request before Q35-17 was.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn answer_question_at(
    registry: &Arc<AgentPtyRegistry>,
    state: &SharedState,
    event_tx: &broadcast::Sender<BroadcastMsg>,
    agent_id: &str,
    question_id: &str,
    requested_revision: Option<u64>,
    answers: &[crate::question::QuestionAnswer],
    confirmed_always: bool,
) -> Result<(), crate::question::AnswerRefusal> {
    answer_question_tokened_at(
        registry,
        state,
        event_tx,
        agent_id,
        question_id,
        requested_revision,
        answers,
        confirmed_always,
        None,
    )
    .await
}

/// PRD #1631: [`AttachRequest::AnswerQuestion`]'s handler.
///
/// Refusal order: the agent, a pending question, the id and the revision the
/// client named, then the answer itself
/// ([`crate::question::PendingQuestion::validate`]), then the channel.
/// On success the daemon ingests an event of its own carrying
/// [`crate::event::QUESTION_RESOLVED_METADATA_KEY`] and its answered marker, so
/// the question clears and the card moves on in this daemon and in every
/// attached client alike — `Thinking` for an answer the agent goes on from,
/// and a status-less `Unknown` for a deny, which ends or interrupts the turn
/// rather than starting work (review S3); the agent's own next event then
/// says where it went.
///
/// **Bound to one revision of the question (audit A4, R1–R3).** The answer is
/// validated against the pending question's daemon-minted revision
/// ([`crate::question::PendingQuestion::revision`]) and revalidated at each
/// commit point under the pane's question lifecycle
/// ([`crate::agent_pty::QuestionAnswers::lock_lifecycle`]), which every event
/// ingested for the pane also holds. A held reply is delivered only to that
/// revision: it goes only to the hold whose generation it is, and nothing can
/// register, replace or clear the question between its revalidation, the reply
/// and the deck's clearing event. A key is bound more loosely: it is queued on
/// the PTY only while its revision is still pending, so an event that replaces
/// or clears the question is ordered either before the check (and the key is
/// refused) or after the queueing — and then the PTY thread, which checks the
/// revision again immediately before writing the key
/// ([`crate::agent_pty::AnswerGate`]), drops the key if the change was recorded
/// first. A change recorded after that check is not stopped and receives the
/// key; the next key's check detects it if it was ingested, and a redraw the
/// agent makes with no hook stays undetectable, for that key and the ones after
/// it. The deck's own clearing event and every clear on a failure name the
/// revision too. So a same-id replacement that registers between validation
/// and delivery is refused as stale, never answered with a choice made for the
/// question it replaced, when the answer is a held reply or when the
/// replacement is recorded before the PTY thread's check of the key.
///
/// **One answer per agent at a time, and not the same question twice in a
/// row.** The agent's [`crate::agent_pty::QuestionAnswers::slot`] is held from
/// the first read of the pending question to the last write, and taken
/// without waiting: a second client's answer that finds it held is refused at
/// once with [`AnswerRefusal::AnswerInProgress`], never queued behind a slow
/// delivery. The pane's last-answered mark
/// ([`crate::agent_pty::QuestionAnswers::mark_answered`]) refuses the revision
/// the deck last emitted an answer for there as stale even if its clearing
/// event was not applied, and — once the answer is over and settled
/// ([`crate::agent_pty::QuestionAnswers::settle_answered`]) — the same id at
/// any revision, so the producer raising it again is refused too. A same-id
/// replacement registered while the answer was being sent, and still pending
/// when it ends, leaves the mark unsettled and stays answerable. It is one mark
/// per pane, not a history.
///
/// **The keys channel refuses a pane a human has typed into since the
/// question arrived** ([`AnswerRefusal::KeyboardStarted`]): the daemon owns the
/// PTY's input, but not the agent's dialog position, so keys aimed at a form
/// the keyboard has half-answered, or at a prompt it already dismissed, would
/// land on the wrong question or in the composer. The check compares
/// human-input sequence numbers (audit N1) and is repeated under the writer
/// before every key, against the sequence number the deck's previous key was
/// committed at. When a write fails after some keys went in, the question is
/// left pending but marked keyboard-only.
///
/// **A request that carried `client_token`** (PRD #1666 part 3, Q35-17, OQ6).
///
/// **Through a fence.** A key a fence holds is accepted: the question is
/// marked `answer_queued`, the writer and the lifecycle are released, and the
/// key's physical outcome is awaited outside them
/// ([`AgentPtyRegistry::write_answer_keys`]). The reply still reports the
/// actual outcome, as before. While the key is held another answer to the
/// agent is refused [`AnswerRefusal::AnswerInProgress`], by its slot or, past
/// a handler that stopped waiting, by its reservation.
///
/// **The settlement.** When any key of the answer was held, the answer's
/// outcome — `Written`, `Partial`, `Superseded`, `Retired` or
/// `WriteFailed` — is pushed to the agent's settlements, named by
/// `client_token`, in the same state write that clears `answer_queued`, and
/// before the deck's own event clears the question, so no snapshot shows the
/// flag gone without the outcome. A request with no token settles as before,
/// with no entry; an answer no fence held makes no entry either.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn answer_question_tokened_at(
    registry: &Arc<AgentPtyRegistry>,
    state: &SharedState,
    event_tx: &broadcast::Sender<BroadcastMsg>,
    agent_id: &str,
    question_id: &str,
    requested_revision: Option<u64>,
    answers: &[crate::question::QuestionAnswer],
    confirmed_always: bool,
    client_token: Option<u64>,
) -> Result<(), crate::question::AnswerRefusal> {
    use crate::question::{
        AnswerChannel, AnswerRefusal, OptionRole, QuestionReply, SettlementOutcome,
    };
    let record = registry
        .agent_records()
        .into_iter()
        .find(|r| r.id == agent_id)
        .ok_or(AnswerRefusal::AgentNotFound)?;
    let pane_id = record.pane_id_env.clone();
    let pane = pane_id.as_deref().unwrap_or_default();
    let slot = registry.question_answers().slot(agent_id);
    // Not waited for (Qodo #1561): an answer behind a slow delivery would only
    // find its question gone or changed once that delivery ended.
    let _answering = slot
        .try_lock()
        .map_err(|_| AnswerRefusal::AnswerInProgress)?;
    // Q35-17: a key a fence holds keeps the agent reserved until its job
    // ends, even past a handler that stopped waiting for it.
    if registry.question_answers().answer_reserved(pane, agent_id) {
        return Err(AnswerRefusal::AnswerInProgress);
    }
    let (session_id, agent_type, question) = {
        let guard = state.read().await;
        let (session_id, question) = guard
            .pending_question_for(agent_id, pane_id.as_deref())
            .ok_or(AnswerRefusal::NoPendingQuestion)?;
        let agent_type = guard
            .sessions
            .get(&session_id)
            .map(|s| s.agent_type.clone())
            .unwrap_or(crate::event::AgentType::None);
        (session_id, agent_type, question)
    };
    // PR #1698 review: a request naming no revision is refused like one naming
    // another — it cannot say which registration of a reused id it was worked
    // out against. No released client sends `AnswerQuestion`.
    if question.id != question_id || requested_revision != question.revision {
        return Err(AnswerRefusal::Stale {
            current_id: Some(question.id),
        });
    }
    if registry
        .question_answers()
        .is_answered(pane, &question.id, question.revision)
    {
        // The deck already answered this one; its clear has not landed, or
        // the producer raised it again.
        return Err(AnswerRefusal::Stale { current_id: None });
    }
    let revision = question.revision;
    let resolved = question.validate(answers, confirmed_always)?;
    let denied = resolved
        .iter()
        .any(|answer| answer.roles.contains(&OptionRole::Deny));
    registry
        .question_answers()
        .barrier("answer_question:validated")
        .await;
    // The pane's question lifecycle, when this path already holds it — the
    // held reply keeps it from its revalidation to the deck's clearing event.
    let mut lifecycle = None;
    // Where a held answer's handler reports what became of it.
    let mut delivery = None;
    match question.channel {
        AnswerChannel::Held => {
            // Audit R1–R3: revalidated at the commit point, under the pane's
            // question lifecycle, which every registration, publication,
            // reconciliation and cleanup on the pane also holds — so nothing
            // can replace, clear or re-register the question between this
            // check, the reply and the clearing event below.
            let held = registry.question_answers().lock_lifecycle(pane).await;
            let current = state
                .read()
                .await
                .pending_question_for(agent_id, pane_id.as_deref())
                .map(|(_, q)| q);
            if current
                .as_ref()
                .is_none_or(|q| q.id != question.id || q.revision != revision)
                || registry
                    .question_answers()
                    .is_answered(pane, &question.id, revision)
            {
                return Err(AnswerRefusal::Stale {
                    current_id: current.map(|q| q.id),
                });
            }
            let handed = pane_id.as_deref().and_then(|pane| {
                registry.question_holds().answer(
                    pane,
                    agent_id,
                    &question.id,
                    revision,
                    QuestionReply::answered(&question.id, resolved),
                )
            });
            let Some(handed) = handed else {
                // Either the holder went — the question goes with it — or a
                // registration that replaced this revision holds it now, which
                // this answer was never checked against.
                let mut guard = state.write().await;
                let cleared = guard.clear_pending_question_revision(pane, &question.id, revision);
                crate::daemon::note_pending_question(&guard, registry, pane);
                if cleared {
                    return Err(AnswerRefusal::ChannelGone);
                }
                return Err(AnswerRefusal::Stale {
                    current_id: guard.pending_question_id_on_pane(pane),
                });
            };
            registry
                .question_answers()
                .mark_answered(pane, &question.id, revision);
            registry
                .question_answers()
                .barrier("answer_question:delivered")
                .await;
            lifecycle = Some(held);
            delivery = Some(handed);
        }
        AnswerChannel::Keys => {
            let keys = crate::question::answer_keys(&agent_type, &question, &resolved)?;
            // The human-input sequence number the deck's own last key was
            // committed at (audit N1); `None` until one is.
            let mut committed: Option<u64> = None;
            // Q35-17: a fence held one of the answer's keys, so its outcome
            // is settled for the client that sent it.
            let mut held_any = false;
            let settle = |outcome: SettlementOutcome| {
                settle_held_answer(
                    state,
                    agent_id,
                    pane,
                    &question.id,
                    revision,
                    client_token,
                    outcome,
                )
            };
            // The mark this answer made covers the whole id from here, unless a
            // same-id replacement registered while the keys were being typed is
            // what is pending: that one was never answered (Qodo #1561). Asked
            // under the pane's lifecycle, so nothing registers in between.
            let settle_unless_replaced = |s: &crate::state::AppState| {
                let replaced = s
                    .pending_question_for(agent_id, pane_id.as_deref())
                    .is_some_and(|(_, q)| q.id == question.id && q.revision != revision);
                if !replaced {
                    registry
                        .question_answers()
                        .settle_answered(pane, &question.id, revision);
                }
            };
            let typed_since = |committed: Option<u64>| {
                registry.user_typed_since_question(pane, &question.id, revision, committed)
            };
            if typed_since(None) {
                return Err(AnswerRefusal::KeyboardStarted);
            }
            // PRD #211 (audit, CWE-345): Antigravity's prompt is known from its
            // terminal signal, which anything writing to the pane can forge, so
            // its digits are typed only while the pane's screen shows the menu
            // they answer — checked here, and again under the writer lock just
            // before the key goes in. That check marks the frame it read, and
            // the PTY thread checks the mark once more and writes the key in
            // one hold of the output lock, refusing rather than waiting (audit
            // B3). This is a consistency check of what the screen shows, not
            // proof that `agy` drew it, and it cannot see output the reader has
            // not taken in yet. The deny is checked against the menu's own
            // frame and its own row instead, since a command `agy` wrapped or
            // cut is exactly the one only the deny is offered for
            // ([`crate::question::antigravity_deny_shown`]).
            let answer_shown = |rows: &[String]| {
                if denied {
                    crate::question::antigravity_deny_shown(&question, rows)
                } else {
                    crate::question::antigravity_menu_shown(&question, rows)
                }
            };
            let menu_shown = || {
                agent_type != crate::event::AgentType::Antigravity
                    || registry
                        .screen_rows(agent_id)
                        .is_some_and(|rows| answer_shown(&rows))
            };
            if !menu_shown() {
                return Err(AnswerRefusal::WriteFailed {
                    detail: ANTIGRAVITY_MENU_NOT_SHOWN.to_string(),
                });
            }
            for (typed, key) in keys.iter().enumerate() {
                if typed > 0 {
                    tokio::time::sleep(ANSWER_KEY_GAP).await;
                }
                let baseline = committed;
                let still_ours = || async {
                    !typed_since(baseline)
                        && menu_shown()
                        && state
                            .read()
                            .await
                            .pending_question_for(agent_id, pane_id.as_deref())
                            .is_some_and(|(_, q)| q.id == question.id && q.revision == revision)
                };
                // Q35-17: a key a fence holds marks the question queued,
                // under the lifecycle, before the lifecycle is released.
                let queued = || async {
                    state
                        .write()
                        .await
                        .set_answer_queued(pane, &question.id, revision, true);
                };
                // PRD #211 (audit B3): an Antigravity digit is typed only into
                // the screen its check read; the frame's witness goes with the
                // key to the PTY thread, and the key is not held for later.
                // The deny too: its digit is a grant on another menu (`2`
                // denies a file creation and always allows a command).
                let screen: Option<&crate::agent_pty::ScreenPredicate<'_>> =
                    (agent_type == crate::event::AgentType::Antigravity).then_some(&answer_shown);
                match registry
                    .write_answer_keys(
                        agent_id,
                        pane,
                        &question.id,
                        revision,
                        key.as_bytes(),
                        screen,
                        still_ours,
                        queued,
                    )
                    .await
                {
                    Ok(written) => {
                        held_any |= written.held;
                        registry
                            .question_answers()
                            .barrier("answer_question:key_written")
                            .await;
                        committed = Some(written.at);
                        registry
                            .question_answers()
                            .mark_answered(pane, &question.id, revision);
                    }
                    Err(failure) => {
                        held_any |= failure.held;
                        let detail = failure.detail;
                        if held_any {
                            settle(if typed > 0 {
                                SettlementOutcome::Partial
                            } else {
                                failure.outcome
                            })
                            .await;
                        }
                        // Audit T1: with nothing typed, a question that is no
                        // longer this revision — registered again under its
                        // id, replaced, or cleared, before the key's check or
                        // while the key waited for the PTY — makes the answer
                        // stale rather than a failed write.
                        let moved_on = if typed == 0 {
                            let current = state
                                .read()
                                .await
                                .pending_question_for(agent_id, pane_id.as_deref())
                                .map(|(_, q)| q);
                            (!current
                                .as_ref()
                                .is_some_and(|q| q.id == question.id && q.revision == revision))
                            .then(|| current.map(|q| q.id))
                        } else {
                            None
                        };
                        let refusal = if typed_since(baseline) {
                            AnswerRefusal::KeyboardStarted
                        } else if let Some(current_id) = moved_on {
                            AnswerRefusal::Stale { current_id }
                        } else if typed > 0 {
                            AnswerRefusal::WriteFailed {
                                detail: format!(
                                    "{detail} after {typed} of {} keys; finish it by keyboard",
                                    keys.len()
                                ),
                            }
                        } else {
                            AnswerRefusal::WriteFailed {
                                detail: detail.to_string(),
                            }
                        };
                        if typed > 0 {
                            // Part of the answer is in the agent's prompt: the
                            // stored question no longer describes what is on
                            // screen, so it is the keyboard's from here (S2).
                            let lifecycle = registry.question_answers().lock_lifecycle(pane).await;
                            let marked = {
                                let mut guard = state.write().await;
                                settle_unless_replaced(&guard);
                                let new_revision = registry.question_holds().mint_revision();
                                guard
                                    .mark_pending_question_keyboard_only(
                                        pane,
                                        &question.id,
                                        revision,
                                        new_revision,
                                    )
                                    .map(|marked| (marked, new_revision))
                            };
                            // PR #1698 review: published, at its new revision,
                            // so no attached client keeps offering the
                            // half-answered form until its next full listing,
                            // and a voice answer another client is counting
                            // down for the old revision is called off.
                            if let Some((marked, new_revision)) = marked {
                                let event = crate::daemon::deck_keyboard_only_event(
                                    session_id.clone(),
                                    agent_type.clone(),
                                    pane_id.clone(),
                                    Some(agent_id.to_string()),
                                    &marked,
                                );
                                crate::daemon::ingest_event_in_lifecycle(
                                    state,
                                    event_tx,
                                    registry,
                                    &lifecycle,
                                    event,
                                    None,
                                    |s: &mut crate::state::AppState| {
                                        !s.pending_question_for(agent_id, pane_id.as_deref())
                                            .is_some_and(|(_, q)| {
                                                q.id == question.id
                                                    && q.revision == Some(new_revision)
                                            })
                                    },
                                )
                                .await;
                            }
                            drop(lifecycle);
                            warn!(
                                agent_id = %agent_id,
                                question_id = %question.id,
                                typed,
                                of = keys.len(),
                                %refusal,
                                "question: the deck typed part of an answer and stopped; \
                                 the question is now keyboard-only"
                            );
                        }
                        return Err(refusal);
                    }
                }
            }
            // Q35-17: every key is in; the settlement goes before the deck's
            // own event below clears the question with its flag.
            if held_any {
                settle(SettlementOutcome::Written).await;
            }
        }
        AnswerChannel::Unsupported | AnswerChannel::Unknown => {
            return Err(AnswerRefusal::Unsupported);
        }
    }
    info!(
        agent_id = %agent_id,
        question_id = %question.id,
        revision = ?revision,
        channel = ?question.channel,
        denied,
        "question answered by the deck"
    );
    let event = crate::daemon::deck_question_event(
        session_id,
        agent_type,
        pane_id.clone(),
        Some(agent_id.to_string()),
        &question.id,
        if denied {
            crate::event::EventType::Unknown
        } else {
            crate::event::EventType::Thinking
        },
        crate::event::QUESTION_ANSWERED_BY_DECK_METADATA_KEY,
    );
    // Clears this revision only: a same-id registration that replaced it
    // after the answer went is left pending (audit A5). A held answer is still
    // inside the lifecycle it was delivered under, so nothing registered in
    // between; the keys path takes it here, after its last key.
    let replaced = |s: &crate::state::AppState| {
        s.pending_question_for(agent_id, pane_id.as_deref())
            .is_some_and(|(_, q)| q.id == question.id && q.revision != revision)
    };
    let lifecycle = match lifecycle {
        Some(held) => held,
        None => registry.question_answers().lock_lifecycle(pane).await,
    };
    crate::daemon::ingest_event_in_lifecycle(
        state,
        event_tx,
        registry,
        &lifecycle,
        event,
        None,
        |s: &mut crate::state::AppState| replaced(s),
    )
    .await;
    // The answer is over: its mark covers the whole id from here, so the
    // producer raising it again is refused — unless the same-id replacement
    // `replaced` left pending is what is there, which was never answered and
    // stays answerable (Qodo #1561). Under the lifecycle, so nothing registers
    // between this check and the settle.
    if !replaced(&*state.read().await) {
        registry
            .question_answers()
            .settle_answered(pane, &question.id, revision);
    }
    drop(lifecycle);
    // A held answer is reported only once its handler has written it — and,
    // for a producer that acknowledges (OpenCode's plugin), once the agent has
    // taken it. Awaited OUTSIDE the lifecycle: the agent's own events for the
    // pane (OpenCode's `permission.replied`, forwarded while the plugin is
    // still finishing its reply) must not wait behind it. The handler bounds
    // the acknowledgement by `HELD_REPLY_ACK_WAIT`; this bound is only the
    // backstop for a handler that never reports at all.
    if let Some(delivery) = delivery {
        use crate::agent_pty::ReplyDelivery;
        let outcome = tokio::time::timeout(
            crate::daemon::HELD_REPLY_ACK_WAIT + Duration::from_secs(1),
            delivery,
        )
        .await;
        match outcome {
            Ok(Ok(ReplyDelivery::Delivered)) => {}
            Ok(Ok(ReplyDelivery::NotAccepted(detail))) => {
                // The agent never took it and is still asking: the producer
                // raises it again, and the deck must be able to answer it.
                // Only this answer's mark goes: one a later answer made while
                // this one waited is that answer's (PR #1698 review).
                let lifecycle = registry.question_answers().lock_lifecycle(pane).await;
                registry
                    .question_answers()
                    .unmark_answered(pane, &question.id, revision);
                drop(lifecycle);
                warn!(
                    agent_id = %agent_id,
                    question_id = %question.id,
                    %detail,
                    "question: the agent did not take the deck's answer"
                );
                return Err(AnswerRefusal::WriteFailed {
                    detail: format!("the agent did not take it ({detail}) and is asking again"),
                });
            }
            Ok(Ok(ReplyDelivery::Unconfirmed)) | Ok(Err(_)) | Err(_) => {
                warn!(
                    agent_id = %agent_id,
                    question_id = %question.id,
                    "question: the agent did not confirm it took the deck's answer"
                );
                return Err(AnswerRefusal::Unconfirmed);
            }
        }
    }
    Ok(())
}

// CodeRabbit Fix C fixup: bound the response write with `CLIENT_WRITE_TIMEOUT`.
// Every dispatch arm calls `write_resp` first; without a timeout, a same-UID
// client that connected and then stopped reading could pin the dispatcher task
// on this initial OK/Err write (kernel send buffer fills, `write_all` never
// completes). On timeout, surface `io::ErrorKind::TimedOut` so existing `?`
// callers propagate up and let the connection drop.
#[doc(hidden)]
pub async fn write_resp<W: AsyncWrite + Unpin>(w: &mut W, resp: &AttachResponse) -> io::Result<()> {
    let payload = serde_json::to_vec(resp).expect("AttachResponse must serialize");
    match tokio::time::timeout(CLIENT_WRITE_TIMEOUT, write_frame(w, KIND_RESP, &payload)).await {
        Ok(r) => r,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "write_resp: client did not drain RESP within CLIENT_WRITE_TIMEOUT",
        )),
    }
}

/// Long-lived `SubscribeEvents` handler (PRD #76 M2.17). Confirms the
/// subscription with an OK `RESP`, then forwards every hook
/// [`BroadcastMsg::Event`] from the daemon-wide broadcast as a
/// `KIND_EVENT` frame. Each write is bounded by `CLIENT_WRITE_TIMEOUT`
/// so a wedged client can't pin this task forever. A lagged receiver
/// (the client fell further behind than the broadcast capacity) closes
/// the connection with `KIND_STREAM_END` carrying `"lagged"`; the
/// TUI's reconnect path resynchronizes from a snapshot of the daemon's agents
/// to recover — [`AttachRequest::SubscribeEventsWithSnapshot`] where the daemon
/// offers it (issue #1555), `ListAgents` otherwise.
/// Client disconnect is detected by racing a one-byte read against
/// `rx.recv()` so the broadcast `Receiver` is dropped promptly when
/// the client goes away between messages — otherwise the
/// per-connection task and its receiver would leak for the lifetime
/// of the daemon.
///
/// PRD #93 round-5: orchestration signals (delegate / work-done) used
/// to ride this channel via `BroadcastMsg::Delegate` / `WorkDone`,
/// guarded by a replay buffer (`PendingBroadcasts`), a salvage loop on
/// detach, and a test gate to drive the salvage race. All of that is
/// gone — orchestration prompts now flow directly into target PTYs
/// (see [`AppState::handle_delegate`] /
/// [`AppState::handle_work_done`]) and the surviving PTY scrollback
/// makes a separate replay path unnecessary.
///
/// PRD #2374 (review B1): agent-card doorbells reach the stream only when
/// `agent_cards` opted in; while one that did is open, the daemon's card
/// watcher runs ([`agent_card_subscribers`]).
async fn handle_subscribe_events(
    stream: IpcStream,
    event_tx: broadcast::Sender<BroadcastMsg>,
    agent_cards: bool,
) -> io::Result<()> {
    let rx = event_tx.subscribe();
    let _opted_in = agent_cards.then(AgentCardSubscriber::enter);
    forward_event_stream(stream, rx, &AttachResponse::ok(), agent_cards).await
}

/// How many open event subscriptions opted into agent-card doorbells.
static AGENT_CARD_SUBSCRIBERS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// PRD #2374: how many open event subscriptions opted into agent-card
/// doorbells. The card watcher recomputes only while one is open.
pub fn agent_card_subscribers() -> usize {
    AGENT_CARD_SUBSCRIBERS.load(std::sync::atomic::Ordering::SeqCst)
}

/// Counts one opted-in subscription for as long as it lives.
struct AgentCardSubscriber;

impl AgentCardSubscriber {
    fn enter() -> Self {
        AGENT_CARD_SUBSCRIBERS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        AgentCardSubscriber
    }
}

impl Drop for AgentCardSubscriber {
    fn drop(&mut self) {
        AGENT_CARD_SUBSCRIBERS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Issue #1555: [`AttachRequest::SubscribeEventsWithSnapshot`]. The receiver is
/// opened and the listing's live state is read under ONE read guard of the
/// daemon's `AppState`, so no broadcast made under that state's write guard can
/// fall between them. `crate::daemon::ingest_event` broadcasts and applies every
/// hook event under its write guard, and the daemon's delivery notices are
/// broadcast and applied under one too, so each such event is either already in
/// the listing (sent before the receiver existed, so not on this stream) or on
/// this stream (sent after the listing was read, so not in it) — never both.
///
/// The registry's records are read under the same guard, AFTER the receiver is
/// open (Greptile and Qodo on #1577). A spawn registers its agent before it
/// broadcasts the agent's card, and a stop removes the agent before it
/// broadcasts the pane's end, so an agent whose broadcast came before the
/// receiver is already in, or already gone from, the records, and one whose
/// broadcast came after it is on the stream. Reading the records first left a
/// window in which an agent registered between the two reads was in neither.
/// Taking the registry's lock inside the `AppState` guard is the nesting
/// `AppState::apply_event`'s ownership check already takes under the write
/// guard on every event, so it adds no new lock order.
///
/// PRD #1666 §2.8: each record's inbox summary is read under the inbox hub's
/// lock, the one every [`BroadcastMsg::Inbox`] notice is sent under, with the
/// receiver opened and the records read under that same hold. Inbox changes do
/// not generally take the `AppState` guard, so that guard alone would not
/// order them: a notice sent between the receiver and a summary would be in
/// both. Under the hub's lock each one is in the summary or on the stream,
/// never both. The nesting is `AppState`, then the hub, then the registry —
/// the hub-then-registry order [`crate::inbox_hub::InboxHub::set_live_agent_check`]
/// already takes.
///
/// Auditor R9S-A02: the wait for the hub's lock and the summaries built under
/// it run on the blocking pool, with the `AppState` read guard moved there and
/// held to the end of them, so a held hub parks no runtime worker and the
/// nesting and the single hold above are unchanged.
///
/// Otherwise the listing is the [`AttachRequest::ListAgents`] reply's records,
/// built by the same calls.
async fn handle_subscribe_events_with_snapshot(
    stream: IpcStream,
    event_tx: broadcast::Sender<BroadcastMsg>,
    registry: &Arc<AgentPtyRegistry>,
    state: &SharedState,
) -> io::Result<()> {
    let guard = Arc::clone(state).read_owned().await;
    let registry_for_snapshot = Arc::clone(registry);
    let (rx, mut records, notices) = tokio::task::spawn_blocking(move || {
        let registry = registry_for_snapshot;
        let (rx, records) = registry.inbox().with_summaries(|summarize| {
            let rx = event_tx.subscribe();
            let mut records = registry.agent_records();
            guard.attach_live_sessions(&mut records);
            guard.attach_orchestrator_context_paths(&mut records);
            crate::agent_pty::attach_inbox_summaries_from(&mut records, summarize);
            (rx, records)
        });
        (rx, records, guard.hook_binaries.notices())
    })
    .await
    .map_err(io::Error::other)?;
    crate::agent_pty::attach_cli_names(&mut records);
    // PRD #1666 part 3 (Q35-20e): held typing, so a client attaching while
    // typing is held shows it at once. Read after the receiver opened: a
    // change the watcher broadcast before this read is in the reply as well.
    // A word the watcher read before this one and sent after it lands over
    // it; the watcher sends again only on a later display change, or in the
    // repeat 30 s after a pass a display notice woke, which corrects it
    // (R-E-U3-03, auditor U3-8).
    crate::agent_pty::attach_input_held(registry, &mut records);
    // PRD #2119: as the `ListAgents` reply does — off the runtime, bounded,
    // and after the `AppState` guard went with the blocking task above.
    crate::agent_pty::attach_project_config_exists(&mut records).await;
    let mut resp = AttachResponse::agent_records(records);
    // Issue #1637: read under the same guard as the receiver, so a notice
    // change is either in this reply or on the stream.
    resp.hook_binary_notices = Some(notices);
    // Issue #2330: read after the receiver opened, so a change is in this
    // reply, on the stream, or both; every list carries its revision and a
    // client keeps the newest.
    resp.trust_requests = crate::trust_requests::list();
    forward_event_stream(stream, rx, &resp, false).await
}

/// PRD #1497: [`AttachRequest::SubscribeTurnReplies`]. The receiver is opened
/// BEFORE the OK `RESP` is written, so every reply the daemon publishes after
/// the client reads its confirmation is on this stream, and nothing published
/// before the receiver existed is replayed. Only the named agent's replies are
/// forwarded.
///
/// Refused, with nothing opened, when the daemon already serves
/// [`crate::turn_reply::MAX_TURN_REPLY_SUBSCRIBERS`] such streams (audit
/// AU-S2); the slot is held until this connection ends.
///
/// Review RV-S2: the stream ends, with [`TURN_REPLIES_END_AGENT_EXITED`], once
/// the named agent's process is gone — after forwarding any of its replies
/// already published — so a client reading one agent learns it will hear no
/// more rather than waiting on a stream nothing will ever write to.
async fn handle_subscribe_turn_replies(
    stream: IpcStream,
    registry: &Arc<AgentPtyRegistry>,
    id: String,
) -> io::Result<()> {
    if !registry.agent_ids().contains(&id) {
        let (_rd, mut wr) = stream.into_split();
        return write_resp(
            &mut wr,
            &AttachResponse::err("subscribe-turn-replies: no such agent"),
        )
        .await;
    }
    let Some(receiver) = registry.turn_replies().subscribe() else {
        let (_rd, mut wr) = stream.into_split();
        return write_resp(
            &mut wr,
            &AttachResponse::err("subscribe-turn-replies: too many subscriptions"),
        )
        .await;
    };
    // `receiver` keeps holding its slot until this handler returns.
    let rx = receiver.rx;
    let exited = registry.agent_exit_signal(&id);
    forward_broadcast(
        stream,
        rx,
        &AttachResponse::ok(),
        "subscribe-turn-replies",
        |reply: &Arc<TurnReply>| (reply.agent_id == id).then(|| serde_json::to_vec(&**reply)),
        async move {
            let _ = exited.await;
            TURN_REPLIES_END_AGENT_EXITED
        },
    )
    .await
}

/// The `KIND_STREAM_END` reason a `subscribe-turn-replies` stream ends with when
/// its agent's process is gone (PRD #1497 review RV-S2).
pub const TURN_REPLIES_END_AGENT_EXITED: &[u8] = b"agent-exited";

/// The forwarding loop both subscribe handlers share: confirm with `resp`, then
/// write each broadcast `rx` receives as a `KIND_EVENT` frame until the stream
/// ends — an agent-card doorbell only when `agent_cards` opted in. See
/// [`handle_subscribe_events`].
async fn forward_event_stream(
    stream: IpcStream,
    rx: broadcast::Receiver<BroadcastMsg>,
    resp: &AttachResponse,
    agent_cards: bool,
) -> io::Result<()> {
    forward_broadcast(
        stream,
        rx,
        resp,
        "subscribe-events",
        |msg| event_frame(msg, agent_cards),
        std::future::pending(),
    )
    .await
}

/// The `KIND_EVENT` payload of one broadcast on an event subscription, or
/// `None` for a message it does not carry: an agent-card doorbell on a
/// subscription that did not opt in (PRD #2374, review B1).
pub(crate) fn event_frame(
    msg: &BroadcastMsg,
    agent_cards: bool,
) -> Option<serde_json::Result<Vec<u8>>> {
    if !agent_cards && crate::agent_cards::is_doorbell(msg) {
        return None;
    }
    Some(serde_json::to_vec(msg))
}

/// Confirm with `resp`, then write each message `rx` receives that `encode`
/// keeps (answers `Some` for) as a `KIND_EVENT` frame until the stream ends.
/// `label` names the subscription in the log. When `end` resolves, the
/// messages already received are still forwarded, then the stream ends with
/// `KIND_STREAM_END` carrying the reason `end` answered. See
/// [`handle_subscribe_events`].
async fn forward_broadcast<T: Clone>(
    stream: IpcStream,
    mut rx: broadcast::Receiver<T>,
    resp: &AttachResponse,
    label: &str,
    encode: impl Fn(&T) -> Option<serde_json::Result<Vec<u8>>>,
    end: impl std::future::Future<Output = &'static [u8]>,
) -> io::Result<()> {
    let (mut rd, mut wr) = stream.into_split();
    write_resp(&mut wr, resp).await?;
    tokio::pin!(end);

    loop {
        tokio::select! {
            reason = &mut end => {
                while let Ok(msg) = rx.try_recv() {
                    let Some(Ok(payload)) = encode(&msg) else {
                        continue;
                    };
                    if !write_or_timeout(&mut wr, KIND_EVENT, &payload).await {
                        break;
                    }
                }
                let _ = write_or_timeout(&mut wr, KIND_STREAM_END, reason).await;
                break;
            }
            recv = rx.recv() => {
                match recv {
                    Ok(msg) => {
                        let Some(encoded) = encode(&msg) else {
                            continue;
                        };
                        let payload = match encoded {
                            Ok(b) => b,
                            Err(e) => {
                                // A message that can't serialize is a daemon
                                // bug — log and skip rather than tear the
                                // subscription down for every other client.
                                warn!("{label}: skipping unserializable broadcast: {e}");
                                continue;
                            }
                        };
                        if !write_or_timeout(&mut wr, KIND_EVENT, &payload).await {
                            let _ = write_or_timeout(&mut wr, KIND_STREAM_END, b"timeout").await;
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        // Daemon's event_tx dropped — daemon is shutting down.
                        let _ = write_or_timeout(&mut wr, KIND_STREAM_END, &[]).await;
                        break;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // Client fell behind beyond EVENT_BROADCAST_CAPACITY.
                        // Tear the subscription down with a typed reason so the
                        // client can drop and reconnect.
                        let _ = write_or_timeout(&mut wr, KIND_STREAM_END, b"lagged").await;
                        break;
                    }
                }
            }
            // Disconnect detector: the client never writes after the
            // SubscribeEvents request, so any read result here means the
            // socket is gone (EOF / error) or the client is misbehaving.
            // Either way, exit so the receiver drops.
            _ = rd.read_u8() => {
                break;
            }
        }
    }
    Ok(())
}

/// PRD #20 Greptile finding #6: capacity of the per-attach `KIND_STREAM_IN`
/// rejection channel. Bounded so a client that keeps typing into a history-only
/// / view-only target during sustained PTY output — where the output task biases
/// toward `KIND_STREAM_OUT` and drains rejections slowly — cannot grow the
/// daemon's memory without limit. Rejections are coalesceable (the client only
/// needs to learn its input was refused so it can leave its input mode), so a
/// full queue drops the newest reason rather than blocking the input loop.
const REJECT_QUEUE_CAP: usize = 64;

/// Best-effort, NON-BLOCKING enqueue of a typed `KIND_STREAM_IN` rejection reason
/// onto the bounded reject channel (finding #6). On a full queue the reason is
/// dropped and logged — never awaited — so a flooding client can neither
/// back-pressure the input loop nor grow the queue past [`REJECT_QUEUE_CAP`].
fn enqueue_reject(tx: &tokio::sync::mpsc::Sender<Vec<u8>>, reason: &'static [u8]) {
    if tx.try_send(reason.to_vec()).is_err() {
        tracing::debug!(
            target: "pane_write",
            "STREAM_IN rejection dropped — reject queue full (bounded) or closed"
        );
    }
}

/// PRD #1666 part 3 (Q105b.2, Q15-1): an attach connection's test and `e2e`
/// controls, found by the client id its `attach-stream` carried
/// ([`crate::e2e_controls::AttachControl`]). Compiled only into a test or
/// `e2e` build: a release build's attach loop calls the platform's peer
/// watch and runs its output task as it always did, with no extra arm.
#[cfg(any(test, feature = "e2e"))]
#[derive(Clone)]
struct AttachE2e {
    control: Option<Arc<crate::e2e_controls::AttachControl>>,
}

#[cfg(any(test, feature = "e2e"))]
impl AttachE2e {
    fn of(client_id: Option<&str>) -> Self {
        Self {
            control: client_id.map(crate::e2e_controls::attach_control),
        }
    }

    /// Resolves when a test ends this connection's output task.
    async fn output_ended(&self) {
        match &self.control {
            Some(control) => control.output_ended().await,
            None => std::future::pending::<()>().await,
        }
    }

    /// The input loop's peer watch: the platform's, unless a test degraded
    /// it, when it never resolves.
    async fn peer_closed(&self, rd: &crate::platform::ipc::IpcReadHalf) {
        if self
            .control
            .as_ref()
            .is_some_and(|c| c.peer_watch_degraded())
        {
            std::future::pending::<()>().await;
        }
        crate::platform::ipc::peer_closed(rd).await;
    }
}

async fn handle_attach_stream(
    stream: IpcStream,
    registry: Arc<AgentPtyRegistry>,
    id: String,
    state: SharedState,
    viewport: Option<(u16, u16)>,
    geometry_updates: bool,
    client_id: Option<String>,
) -> io::Result<()> {
    let attach_started = std::time::Instant::now();
    let handle = match registry.subscribe_with_viewport_for_client(
        &id,
        viewport,
        geometry_updates,
        client_id.as_deref(),
    ) {
        Ok(h) => h,
        Err(e) => {
            let mut s = stream;
            write_resp(&mut s, &AttachResponse::err(e.to_string())).await?;
            return Ok(());
        }
    };

    // PRD #882: release this viewer's constraint however this task ends —
    // clean detach, client crash, write timeout, or a panic. A leaked
    // constraint is worse than most leaks: it does not merely waste memory,
    // it pins a live agent to the geometry of a pane nobody is looking at any
    // more, and nothing else in the system can ever release it.
    struct ViewerGuard {
        registry: Arc<AgentPtyRegistry>,
        agent_id: String,
        token: Option<String>,
    }
    impl Drop for ViewerGuard {
        fn drop(&mut self) {
            if let Some(token) = self.token.as_deref() {
                self.registry.release_viewer(&self.agent_id, token);
            }
        }
    }
    let _viewer_guard = ViewerGuard {
        registry: registry.clone(),
        agent_id: id.clone(),
        token: handle.viewer.clone(),
    };

    let (mut rd, mut wr) = stream.into_split();

    // 1. Confirm the attach succeeded, carrying the viewer token and the
    //    geometry actually applied (PRD #882). Both were resolved under the same
    //    registry lock as the snapshot below, so the client can size its parser
    //    from `applied_*` and know the replayed bytes were written at exactly
    //    that geometry.
    let mut ok = AttachResponse::ok();
    ok.viewer = handle.viewer.clone();
    ok.applied_rows = Some(handle.pty_rows);
    ok.applied_cols = Some(handle.pty_cols);
    write_resp(&mut wr, &ok).await?;
    // 2. Replay the consistent scrollback snapshot before live bytes start
    //    flowing. `subscribe()` guarantees no overlap or gap with the bytes
    //    delivered via `rx` below. The write is bounded by
    //    `CLIENT_WRITE_TIMEOUT` for the same reason live STREAM_OUT writes
    //    are: a client wedged at attach time would otherwise pin this task
    //    forever (kernel send buffer fills, `write_all` never completes,
    //    and the output task never even starts so lag detection can't
    //    fire). On timeout, mirror the output-task policy — best-effort
    //    bounded STREAM_END, then drop the writer and bail.
    if !handle.snapshot.is_empty()
        && !write_or_timeout(&mut wr, KIND_STREAM_OUT, &handle.snapshot).await
    {
        let _ = write_or_timeout(&mut wr, KIND_STREAM_END, b"timeout").await;
        return Ok(());
    }
    // Issue #1981 M8: the client has its screen; how long that took goes to
    // the `daemon.health` span.
    crate::telemetry::observe_attach(registry.telemetry(), attach_started.elapsed());

    let mut rx = handle.rx;
    let writer = handle.writer;
    // PRD #20 R20-008: the target's liveness token, captured ATOMICALLY with the
    // writer at `subscribe` time. The input path re-checks it before every write
    // so a frame arriving during teardown can't reach a dead writer.
    let exited = handle.exited;

    // PRD #128 trace-field-symmetry: the agent's `pane_id_env`, used to enrich
    // the per-frame STREAM_IN trace with `pane_id` and — more importantly — to
    // authorize the write via `pane_writable(pane_id)`.
    //
    // PRD #20 R20-008: this is now the value CAPTURED ON THE HANDLE under the
    // same registry lock as the writer, NOT a separate post-lock
    // `pane_id_env_for_agent` lookup. The old lookup could race a concurrent
    // removal and return the `<agent-gone>` sentinel, and
    // `pane_writable("<agent-gone>")` defaults to `Live` — so a teardown-time
    // frame authorized against `<agent-gone>` could still be written to the
    // cached writer. Using the captured pane id closes that race: it always
    // reflects the exact target the writer belongs to. `<no-pane>` (a daemon-side
    // agent that carried no pane id) can never collide with a real value because
    // `is_valid_pane_id_env` rejects `<` and `>`.
    let pane_id: String = match &handle.pane_id_env {
        Some(s) => s.clone(),
        None => "<no-pane>".to_string(),
    };
    // PRD #20 Greptile finding #3: a daemon-side agent that carried no pane id.
    // `pane_writable("<no-pane>")` can never find its session (that session is
    // stored with `pane_id == None`) and would fall through to the `Live`
    // default — so a history-only / view-only paneless target would still accept
    // `KIND_STREAM_IN`. For such a target the input loop resolves writability by
    // AGENT identity (`agent_writable`) instead, failing closed on a declared
    // non-live session while a paneless target with no declared session keeps the
    // historical `Live` default.
    let is_paneless = pane_id == "<no-pane>";

    // PRD #20 R20-007 (finding #10): the input loop rejects a key/paste frame
    // when the target went non-live/exited/rebound, but `wr` is owned by the
    // output task below — so it hands the typed reason to the output task over
    // this channel, which serializes it onto the wire as a non-terminal
    // `KIND_STREAM_REJECT` frame.
    //
    // PRD #20 Greptile finding #6: the channel is BOUNDED (was unbounded). A
    // client flooding a history-only target with keystrokes while the output task
    // biases toward PTY output would otherwise grow this queue until the daemon
    // exhausts memory. Rejections are coalesceable, so [`enqueue_reject`] drops
    // the newest reason on a full queue instead of awaiting or growing it.
    let (reject_tx, mut reject_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(REJECT_QUEUE_CAP);

    // Output task: forward broadcast bytes → STREAM_OUT frames, and input-loop
    // rejection reasons → STREAM_REJECT frames. Owns `wr` for the duration of
    // streaming.
    //
    // Every write goes through `CLIENT_WRITE_TIMEOUT`. Without it, a client
    // that stops draining its socket pins this task on `write_all` (the
    // kernel send buffer fills and the write never completes) — which also
    // suppresses lag detection, since we can't reach the next `rx.recv()`
    // to observe `RecvError::Lagged`. With the timeout, a wedged client is
    // detected within bounded time and the connection is dropped.
    // PRD #882: `Some` only for a viewer that declared a viewport, so the select
    // arm below can never emit a `KIND_GEOMETRY` frame to a client that would
    // read it as end-of-stream. A legacy attach gets a receiver that is never
    // ready, which parks that arm forever without affecting the others.
    let mut geometry_rx = handle.geometry_rx;
    #[cfg(any(test, feature = "e2e"))]
    let attach_e2e = AttachE2e::of(client_id.as_deref());
    let output_loop = async move {
        loop {
            tokio::select! {
                // Bias toward output so heavy PTY traffic isn't starved by
                // the (rare) reject path; both are still serviced.
                biased;
                // PRD #882: the applied geometry moved — because another client
                // attached, detached or resized — so tell this viewer before the
                // bytes drawn for the new grid reach it. Ordering against the
                // output arm is best-effort rather than exact: `biased` services
                // output first, so a geometry frame can trail a few output frames
                // written at the new size. The client's parser reshapes on
                // receipt and the agent's SIGWINCH redraw repaints the screen
                // immediately after any resize, so a handful of bytes parsed at
                // the previous grid is transient rather than baked in — the same
                // best-effort argument PRD #104 M3 makes for its residual gap.
                geom = async {
                    match geometry_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        // No viewport declared: never resolves, so this arm is
                        // inert for a legacy attach.
                        None => std::future::pending().await,
                    }
                } => match geom {
                    Ok((rows, cols)) => {
                        let payload = serde_json::json!({ "rows": rows, "cols": cols });
                        let bytes = serde_json::to_vec(&payload).unwrap_or_default();
                        if !write_or_timeout(&mut wr, KIND_GEOMETRY, &bytes).await {
                            let _ = write_or_timeout(&mut wr, KIND_STREAM_END, b"timeout").await;
                            break;
                        }
                    }
                    // Lagged past the tiny geometry capacity. Keep the
                    // receiver: a tokio broadcast receiver stays usable after
                    // `Lagged`, and only the LATEST geometry matters, so the
                    // next change reconciles this viewer. Dropping it here
                    // instead would silence geometry for the rest of the
                    // connection — and a passive viewer has no poll to recover
                    // with, so it would parse the agent's output at a stale grid
                    // until it happened to reattach.
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    // The agent is gone (sender dropped). Not worth tearing the
                    // pane down for on its own: the output arm has its own
                    // Closed branch that ends the stream properly. Stop watching
                    // and let it decide the connection's fate.
                    Err(broadcast::error::RecvError::Closed) => {
                        geometry_rx = None;
                    }
                },
                out = rx.recv() => match out {
                    Ok(bytes) => {
                        if !write_or_timeout(&mut wr, KIND_STREAM_OUT, &bytes).await {
                            // Client wedged or socket error: try one bounded
                            // STREAM_END, then give up. If even STREAM_END
                            // can't get through, dropping `wr` here closes the
                            // socket — the client observes EOF either way.
                            let _ = write_or_timeout(&mut wr, KIND_STREAM_END, b"timeout").await;
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        // Agent terminated (reader thread saw EOF).
                        let _ = write_or_timeout(&mut wr, KIND_STREAM_END, &[]).await;
                        break;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // This subscriber fell behind beyond BROADCAST_CAPACITY.
                        // Better to disconnect than to deliver corrupted ANSI;
                        // the client can reattach and replay scrollback. The
                        // bounded write timeout matters here too: if the client
                        // also wedged its socket, we still need to drop within
                        // a known time rather than block on STREAM_END.
                        let _ = write_or_timeout(&mut wr, KIND_STREAM_END, b"lagged").await;
                        break;
                    }
                },
                reason = reject_rx.recv() => match reason {
                    // PRD #20 finding #10: a typed, NON-terminal rejection — the
                    // client stays attached (keeps seeing output) but now has an
                    // honest reason to surface and leave its input mode.
                    Some(reason) => {
                        if !write_or_timeout(&mut wr, KIND_STREAM_REJECT, &reason).await {
                            let _ = write_or_timeout(&mut wr, KIND_STREAM_END, b"timeout").await;
                            break;
                        }
                    }
                    // `reject_tx` dropped (only at teardown, AFTER this task is
                    // aborted — so unreachable in practice). Break rather than
                    // busy-spin on a permanently-ready closed channel.
                    None => break,
                },
            }
        }
    };
    // PRD #1666 part 3 (Q105b.2, Q15-1): in a test or `e2e` build a test can
    // end this output task, as a broken socket would; first, so output can't
    // starve it. A release build spawns the loop alone.
    #[cfg(any(test, feature = "e2e"))]
    let output_loop = {
        let output_e2e = attach_e2e.clone();
        async move {
            tokio::select! {
                biased;
                () = output_e2e.output_ended() => {}
                () = output_loop => {}
            }
        }
    };
    let mut output_task = tokio::spawn(output_loop);

    // Input loop: STREAM_IN bytes are forwarded to the shared PTY writer;
    // DETACH (or unknown frame / EOF) ends the loop.
    'frames: loop {
        match read_frame(&mut rd).await {
            Ok(Some((KIND_STREAM_IN, bytes))) => {
                // PRD #1666 part 3, round 5-wake (plan §2.1′): the frame is a
                // human operation on this generation's input from here, before
                // any await, until it is refused or its PTY job ends. Q35-15
                // (I-4): its ticket is made here and nowhere else, and travels
                // with the frame to whichever path settles it.
                let mut frame = crate::agent_pty::UserFrame::new(
                    bytes,
                    registry.admit_ingress(&id),
                    Some(reject_tx.clone()),
                );
                // PRD #1666 part 3 (Q35-15, R5 §4.3): a frame a closed fence
                // has no room for comes back with its place in the fence's
                // queue. This loop then waits for the fence to change,
                // without the writer and without reading the socket (the
                // client's next frames wait in it: backpressure), and runs
                // every check below again before offering it once more. A
                // connection that ends while it waits gives its place up
                // (core §8.2, Q35-15 fix R-U2-01): see the `Full` arm.
                let mut waiter: Option<crate::agent_pty::FrameWaiter> = None;
                loop {
                    // PRD #20 blocker-6: enforce liveness AUTHORITATIVELY here, not
                    // just in the UI. If the focused session became non-live (a
                    // wrapped Codex pane that declared `history-only`, or a
                    // view-only target), REJECT the key / bracketed-paste frame
                    // rather than forwarding it to the PTY — a UI-only gate can't
                    // close the race where a pane goes non-live while a stream is
                    // already open, nor protect an older/stale client. A pane with
                    // no non-live declaration stays `Live` (the historical default),
                    // so native PTY panes are unaffected. The connection stays open
                    // (the client remains attached, seeing output) — only the write
                    // is dropped.
                    // PRD #20 R20-008: reject frames to a target that has exited
                    // (its reader thread saw EOF) even if the registry entry hasn't
                    // been reaped yet — the cached writer points at a dead PTY.
                    //
                    // PRD #20 R20-007 (finding #10): a rejection is no longer a
                    // silent debug-only drop. Send a TYPED, NON-terminal
                    // `KIND_STREAM_REJECT` frame (via the output task) so the client
                    // can surface honest feedback and leave its input mode for BOTH
                    // key and paste, while the stream stays open.
                    if exited.load(std::sync::atomic::Ordering::SeqCst) {
                        tracing::debug!(
                            target: "pane_write",
                            agent_id = %id,
                            pane_id = %pane_id,
                            payload_len = frame.bytes().len(),
                            "STREAM_IN rejected — target agent has exited"
                        );
                        frame.refuse("exited");
                        enqueue_reject(&reject_tx, b"exited");
                        continue 'frames;
                    }
                    // Finding #3: resolve by agent identity for a paneless target, by
                    // pane otherwise. Both default to `Live` when nothing is declared,
                    // so an ordinary shell is unaffected; a declared non-live target
                    // (paneless or paned) fails closed.
                    let pre_lock_writable = {
                        let guard = state.read().await;
                        if is_paneless {
                            guard.agent_writable(&id)
                        } else {
                            guard.pane_writable(&pane_id)
                        }
                    };
                    if pre_lock_writable != crate::event::Writable::Live {
                        tracing::debug!(
                            target: "pane_write",
                            agent_id = %id,
                            pane_id = %pane_id,
                            payload_len = frame.bytes().len(),
                            "STREAM_IN rejected — target is not live (history-only / view-only)"
                        );
                        frame.refuse("history-only");
                        enqueue_reject(&reject_tx, b"history-only");
                        continue 'frames;
                    }
                    // PRD #1666 part 3, round 5-wake (Q19): the ticket admitted
                    // above is the doorbell's record of this frame from before it
                    // waits for the writer: a ring not yet past its first byte
                    // ends with nothing written, and one past it is not
                    // disturbed and lets the frame follow its release.
                    #[cfg(feature = "e2e")]
                    if waiter.is_none() {
                        crate::doorbell::record_for_test(&format!("human-arrived {pane_id}"));
                    }
                    let w = writer.lock().await;
                    // PRD #20 R20-006 (finding #7): RE-VALIDATE under the held writer,
                    // immediately before writing. A close/respawn (registry removal),
                    // a liveness transition, or a rebind can land WHILE this frame
                    // waited for the writer lock — the pre-lock checks above cannot
                    // see that. Re-check exit, the pane's CURRENT live owner (it must
                    // still be THIS agent), and writability, holding the writer
                    // through the completed write, so no bytes reach a target already
                    // declared stale/removed/non-live. All rejections send the same
                    // typed frame and keep the stream open.
                    if exited.load(std::sync::atomic::Ordering::SeqCst) {
                        drop(w);
                        frame.refuse("exited");
                        enqueue_reject(&reject_tx, b"exited");
                        continue 'frames;
                    }
                    // The pane→agent ownership re-check only applies to an agent
                    // that actually carries a pane id: a daemon-side agent with no
                    // pane (`<no-pane>`) has no pane→agent mapping to re-resolve, and
                    // its stream is bound directly to the agent's own writer, so skip
                    // the check (it would spuriously find no owner and reject).
                    if !is_paneless {
                        match registry.pane_current_agent_id(&pane_id) {
                            Some(current) if current == id => {}
                            Some(_) => {
                                drop(w);
                                frame.refuse("wrong-session");
                                enqueue_reject(&reject_tx, b"wrong-session");
                                continue 'frames;
                            }
                            None => {
                                drop(w);
                                frame.refuse("stale");
                                enqueue_reject(&reject_tx, b"stale");
                                continue 'frames;
                            }
                        }
                    }
                    // Finding #3: re-validate writability under the held writer, by
                    // agent identity for a paneless target and by pane otherwise.
                    let post_lock_writable = {
                        let guard = state.read().await;
                        if is_paneless {
                            guard.agent_writable(&id)
                        } else {
                            guard.pane_writable(&pane_id)
                        }
                    };
                    if post_lock_writable != crate::event::Writable::Live {
                        drop(w);
                        frame.refuse("history-only");
                        enqueue_reject(&reject_tx, b"history-only");
                        continue 'frames;
                    }
                    // PRD #128 (cherry-picked from PR #122): byte-level trace
                    // of STREAM_IN frames forwarded to the per-agent PTY
                    // writer. Useful for confirming that bytes the TUI
                    // queued arrived as distinct frames and that no other
                    // path interleaved a write on the same writer mutex
                    // between them. Gated by `RUST_LOG=trace`. Emitted
                    // INSIDE the writer mutex so trace order matches actual
                    // write order. Both `agent_id` and `pane_id` are
                    // emitted so the M1.4 diff against the daemon-initiated
                    // trace in `AgentPtyRegistry::write_to_pane_internal`
                    // can join on either key (`pane_id` is cached once per
                    // attach above).
                    tracing::trace!(
                        target: "pane_write",
                        source = "stream_in",
                        agent_id = %id,
                        pane_id = %pane_id,
                        payload_len = frame.bytes().len(),
                        payload = %escape_bytes_for_log(frame.bytes()),
                        "STREAM_IN forwarded to PTY writer"
                    );
                    // Issue #525: awaited, not written inline — the PTY is
                    // written by the pane writer's own thread, so a pane whose
                    // agent has stopped reading holds this task, never a
                    // runtime worker. PRD #1666 part 3 (Q35-15): handed to the
                    // fence gate, which with no fence writes it and awaits it
                    // as before, outcome and order included, for a generation
                    // that is still live. One race ends differently (R-U3-02):
                    // a generation retired between the checks above and this
                    // acceptance is refused `exited` (`Accepted::Retired`),
                    // where before the write was attempted.
                    match w.accept(frame, waiter.take()).await {
                        crate::agent_pty::Accepted::Written(Ok(())) => {}
                        crate::agent_pty::Accepted::Written(Err(_)) => break 'frames,
                        // Q35-15 (R5 §4.3): held or settled. It is the
                        // fence's now, ticket and all, and this loop reads
                        // on, which is what lets a reply on this same
                        // connection be read while its keys are held.
                        crate::agent_pty::Accepted::Held => {}
                        crate::agent_pty::Accepted::Full(back, mut place) => {
                            drop(w);
                            // Core §8.2 (Q35-15 fix, R-U2-01): the wait also
                            // ends when the connection does, whether the
                            // client closed its end (seen without reading
                            // the frames still queued behind this one) or
                            // the output task ended on a broken or wedged
                            // socket or the agent's end. Then the frame was
                            // never accepted: dropping it settles its ticket
                            // `Cancelled`, once, its place leaves the queue
                            // and passes to the next waiter, and leaving the
                            // loop releases this viewer.
                            #[cfg(any(test, feature = "e2e"))]
                            let peer_closed = attach_e2e.peer_closed(&rd);
                            #[cfg(not(any(test, feature = "e2e")))]
                            let peer_closed = crate::platform::ipc::peer_closed(&rd);
                            let ended = tokio::select! {
                                biased;
                                () = peer_closed => true,
                                _ = &mut output_task => true,
                                () = place.changed() => false,
                            };
                            if ended {
                                drop((back, place));
                                break 'frames;
                            }
                            frame = back;
                            waiter = Some(place);
                            continue;
                        }
                        crate::agent_pty::Accepted::Retired(back) => {
                            drop(w);
                            back.refuse("exited");
                            enqueue_reject(&reject_tx, b"exited");
                            continue 'frames;
                        }
                    }
                    // PRD #127 M2.2: a STREAM_IN frame is a *user* keystroke —
                    // record it as the pane's human input, keyed by `pane_id_env`.
                    // That record is what lets the deck refuse to type an answer
                    // to an agent's question into a pane a human has typed into
                    // since the question arrived
                    // (`crate::agent_pty::AgentPtyRegistry::user_typed_since_question`,
                    // PRD #1631).
                    //
                    // Issue #424 H1 (both reviewers): recorded BEFORE the writer is
                    // released, and the `write_user` above records it too (the pane
                    // writer observes every non-daemon byte — see
                    // `crate::agent_pty::PaneWriter`), so whatever takes the writer
                    // next sees this frame's input. This call keeps the frame-level
                    // contract, including the zero-byte frame the auditor noted:
                    // a frame counts as input even when it carries no byte.
                    //
                    // Issue #542: stamped THROUGH the held writer, which skips it
                    // once this agent has been closed — a frame that passed the
                    // re-validation above and finishes after the close must not
                    // bring the closed pane's clock back.
                    w.note_user_input(&pane_id);
                    drop(w);
                    break;
                }
            }
            Ok(Some((KIND_DETACH, _))) => {
                // Explicit M2.5 detach: client signalled intent to leave the
                // agent running. Plain socket EOF takes the `Ok(None)` arm
                // below and is intentionally *not* counted as a detach —
                // only voluntary detaches bump the registry counter.
                registry.record_detach();
                break;
            }
            Ok(Some((kind, _))) => {
                warn!("unexpected frame kind 0x{kind:02x} on attach stream — closing");
                break;
            }
            Ok(None) => break,
            Err(_) => break,
        }
    }

    // Stop the output task; aborting is fine because either we already saw
    // STREAM_END and the loop exited on its own, or we're detaching and the
    // client doesn't expect more bytes.
    output_task.abort();
    Ok(())
}

/// PRD #1666 part 3 (Q35-15): the attach loop's forced short and failed
/// writes, through the private writer seam. Unix only: it attaches over a
/// Unix socket, as the other attach tests do.
#[cfg(all(test, unix))]
#[path = "daemon_protocol_fence_tests.rs"]
mod fence_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Scenario: Start a config request for agent A, pause its directory lookup, and replace A with B in the same pane. Both an omitted and a supplied expected agent must refuse the request and leave B's inbox empty; an unchanged agent receives one request as a control.
    #[cfg(unix)]
    #[spec("daemon/config-gen/003")]
    #[tokio::test]
    async fn config_gen_003_replacement_during_directory_lookup_receives_nothing() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};
        let mut observations = Vec::new();
        for supplied in [true, false] {
            for replace in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let registry = Arc::new(AgentPtyRegistry::new());
                registry.set_hook_socket(dir.path().join("unreachable.sock"));
                let spawn = || {
                    registry
                        .spawn_agent(SpawnOptions {
                            command: Some("cat"),
                            cwd: Some(dir.path().to_str().unwrap()),
                            env: crate::test_isolation::pin_unreachable_endpoints(vec![(
                                crate::agent_pty::DOT_AGENT_DECK_PANE_ID.to_string(),
                                "config-race-pane".into(),
                            )]),
                            ..SpawnOptions::default()
                        })
                        .unwrap()
                };
                let original = spawn();
                let state: SharedState =
                    Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
                let mut locked = state.write().await;
                locked.pane_cwd_map.insert(
                    "config-race-pane".into(),
                    dir.path().to_str().unwrap().into(),
                );
                let request = generate_config(
                    &registry,
                    &state,
                    "config-race-pane",
                    supplied.then_some(original.as_str()),
                );
                tokio::pin!(request);
                // The initial live-agent sample is synchronous. Holding this
                // lock makes the following directory read the first Pending,
                // so no sleep or scheduler timing selects the interleaving.
                assert!(matches!(
                    request
                        .as_mut()
                        .poll(&mut Context::from_waker(Waker::noop())),
                    Poll::Pending
                ));
                if replace {
                    registry.close_agent(&original).unwrap();
                    let replacement = spawn();
                    assert_ne!(replacement, original);
                }
                drop(locked);
                let response = request.await;
                let messages = registry.inbox().list("config-race-pane");
                let bindings: Vec<_> = messages
                    .iter()
                    .map(|message| message.bind_agent.clone())
                    .collect();
                observations.push((
                    supplied,
                    replace,
                    response.ok,
                    response.id.is_some(),
                    bindings,
                ));
                registry.shutdown_all();
            }
        }
        for (supplied, replace, ok, claimed_message, bindings) in observations {
            assert_eq!(
                ok, !replace,
                "supplied_expected_id={supplied}, replaced={replace}: a config composed for A must never be accepted for B; bindings={bindings:?}"
            );
            assert_eq!(claimed_message, !replace);
            assert_eq!(
                bindings.len(),
                usize::from(!replace),
                "the replacement's inbox must stay empty"
            );
        }
    }

    /// PRD #1885 review (reviewer 4). Scenario: a client asks for the trust
    /// view of an orchestration, then the project's config changes and it asks
    /// again, as the review does after `trust-text-changed`. Each view carries
    /// the config revision of the bytes it was read from — the one
    /// `resolve-project` reports for the same bytes — so a launch after
    /// approving the re-shown text sends the revision of that text instead of
    /// the one listed before the change.
    #[test]
    fn trust_view_now_carries_the_revision_of_the_bytes_it_read() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = crate::project_resolve::canonicalize_project_dir(tmp.path()).unwrap();
        let team = |command: &str| {
            format!(
                "[[orchestrations]]\nname = \"team\"\n\n[[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"{command}\"\nstart = true\n"
            )
        };
        std::fs::write(
            dir.join(crate::project_config::CONFIG_FILE_NAME),
            team("cat"),
        )
        .unwrap();
        let first = trust_view_now(&dir, "team").unwrap();
        let listed = crate::project_resolve::resolve_project(&dir).unwrap();
        assert!(first.config_revision.is_some(), "{first:?}");
        assert_eq!(first.config_revision, listed.config_revision);

        std::fs::write(
            dir.join(crate::project_config::CONFIG_FILE_NAME),
            team("sh ./agent.sh"),
        )
        .unwrap();
        let second = trust_view_now(&dir, "team").unwrap();
        let relisted = crate::project_resolve::resolve_project(&dir).unwrap();
        assert_ne!(second.config_revision, first.config_revision);
        assert_eq!(second.config_revision, relisted.config_revision);
        assert_eq!(second.roles[0].text.command, "sh ./agent.sh");
    }

    /// Issue #824 (Qodo). Scenario: a role-command write replaced the file,
    /// then reading the new text back failed. The reply is `ok` with no trust
    /// view, never a refusal: a client that read a refusal would tell the user
    /// nothing was saved while the file holds the new commands.
    #[test]
    fn a_role_command_write_whose_reread_fails_answers_ok_without_a_view() {
        let dir = std::path::Path::new("/project");
        let written = role_commands_written(dir, || {
            Err(crate::project_trust::TrustError::Config(format!(
                "{PROJECT_ERR_UNRESOLVED}: that project's config could not be read"
            )))
        });
        assert!(
            matches!(written, RoleCommandsWritten::Unread),
            "{written:?}"
        );
        let resp = role_commands_reply(Ok(Ok(written)));
        assert!(resp.ok, "{resp:?}");
        assert_eq!(resp.error, None);
        assert_eq!(resp.project_trust, None);
    }

    /// Issue #824 (Qodo). Scenario: the write and its read-back both succeed,
    /// or the write is refused before anything is written. The first answers
    /// the new text's view; the second answers the refusal code, as before.
    #[test]
    fn a_role_command_write_answers_its_view_or_its_refusal() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = crate::project_resolve::canonicalize_project_dir(tmp.path()).unwrap();
        std::fs::write(
            dir.join(crate::project_config::CONFIG_FILE_NAME),
            "[[orchestrations]]\nname = \"team\"\n\n[[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n",
        )
        .unwrap();
        let written = role_commands_written(&dir, || trust_view_now(&dir, "team"));
        let resp = role_commands_reply(Ok(Ok(written)));
        assert!(resp.ok, "{resp:?}");
        let view = resp.project_trust.expect("a view of the new text");
        assert_eq!(view.roles[0].text.command, "cat");

        let refused = role_commands_reply(Ok(Err(crate::project_trust::TrustError::Config(
            format!("{PROJECT_ERR_STALE_REVISION}: the project config changed"),
        ))));
        assert!(!refused.ok);
        assert!(
            refused
                .error
                .as_deref()
                .is_some_and(|e| e.starts_with(PROJECT_ERR_STALE_REVISION)),
            "{refused:?}"
        );
    }

    /// Issue #824 (Qodo). Scenario: the blocking write did not finish as a
    /// task, so nothing says whether the file changed. The reply carries no
    /// refusal code a client words as "nothing was saved".
    #[test]
    fn a_role_command_write_that_did_not_finish_names_no_refusal_code() {
        let resp = role_commands_reply(Err(crate::project_resolve::ProjectResolveError::Internal));
        assert!(!resp.ok);
        let error = resp.error.expect("an error");
        assert_eq!(error, ROLE_COMMANDS_OUTCOME_UNKNOWN);
        for code in [
            PROJECT_ERR_UNRESOLVED,
            PROJECT_ERR_STALE_REVISION,
            PROJECT_ERR_CONFIG_WRITE_FAILED,
            PROJECT_ERR_INVALID_ROLE_COMMANDS,
        ] {
            assert!(!error.starts_with(code), "{error}");
        }
    }
    use spec::spec;

    /// Audit F2: the attach `post-message` verb refuses a body over the inbox's
    /// limit, or one for a recipient whose inbox is full, before it saves the
    /// body to a file — and keeps the file of a long post it accepts.
    #[test]
    fn post_message_refused_by_the_inbox_saves_no_body() {
        let saved = |dir: &std::path::Path| {
            std::fs::read_dir(dir.join(".dot-agent-deck")).map_or(0, |entries| {
                entries
                    .filter_map(Result::ok)
                    .filter(|e| {
                        e.file_name()
                            .to_string_lossy()
                            .starts_with("inbox-message-")
                    })
                    .count()
            })
        };
        let dir = tempfile::tempdir().unwrap();
        let reg = Arc::new(AgentPtyRegistry::new());
        let agent = reg
            .spawn_agent(SpawnOptions {
                command: Some("cat"),
                cwd: Some(dir.path().to_str().unwrap()),
                env: crate::test_isolation::pin_unreachable_endpoints(vec![(
                    crate::agent_pty::DOT_AGENT_DECK_PANE_ID.to_string(),
                    "f2-attach".to_string(),
                )]),
                ..SpawnOptions::default()
            })
            .expect("spawn stand-in");
        let post = |body: String| {
            post_message(
                &reg,
                "f2-attach",
                Some(agent.as_str()),
                "a seed".to_string(),
                body,
                None,
                crate::inbox_hub::PostOrigin::Seed,
            )
        };
        let long = "a long seed. ".repeat(1_000);

        let resp = post("x".repeat(crate::inbox::DEFAULT_MAX_BODY_BYTES + 1));
        assert!(!resp.ok, "{resp:?}");
        assert_eq!(saved(dir.path()), 0, "a body over the limit was saved");

        let resp = post(long.clone());
        assert!(resp.ok, "{resp:?}");
        assert_eq!(saved(dir.path()), 1, "an accepted long post keeps its body");

        for _ in 1..crate::inbox::DEFAULT_MAX_PER_RECIPIENT {
            assert!(post("short".to_string()).ok);
        }
        let resp = post(long);
        assert!(!resp.ok, "{resp:?}");
        assert_eq!(saved(dir.path()), 1, "a post to a full inbox was saved");
        reg.shutdown_all();
    }

    /// Scenario: Read memory from an unreadable source and a malformed fixture;
    /// unavailable readings stay absent while a readable available-memory field
    /// survives independently, with a complete fixture proving valid values work.
    #[cfg(target_os = "linux")]
    #[spec("protocol/host-metrics/004")]
    #[test]
    fn protocol_host_metrics_004_unreadable_memory_is_absent_not_zero() {
        let root = tempfile::tempdir().unwrap();
        // Reading a directory fails even for a root test process, unlike chmod(0).
        assert_eq!(
            crate::host_metrics::read_memory_from(root.path()),
            (None, None)
        );
        let meminfo = root.path().join("meminfo");
        std::fs::write(&meminfo, "MemTotal: 100 kB\nMemAvailable: 40 kB\n").unwrap();
        assert_eq!(
            crate::host_metrics::read_memory_from(&meminfo),
            (Some(60 * 1024), Some(40 * 1024))
        );
        std::fs::write(&meminfo, "MemTotal: unreadable kB\nMemAvailable: 40 kB\n").unwrap();
        assert_eq!(
            crate::host_metrics::read_memory_from(&meminfo),
            (None, Some(40 * 1024)),
            "an unreadable total must not erase the available field or become zero used bytes"
        );
    }

    /// Issue #1445 (Qodo on PR #1554): two re-arm reports that reach the
    /// daemon in reverse publication order leave the record on the newer file,
    /// and the older one is still deleted when the orchestration ends rather
    /// than waiting for the retention sweep.
    #[tokio::test]
    async fn an_out_of_order_rearm_report_is_still_removed_when_the_orchestration_ends() {
        use crate::orchestrator_context::{
            Attendance, prepare_orchestrator_prompt, reassert_orchestrator_prompt,
        };
        use crate::project_config::{OrchestrationConfig, OrchestrationRoleConfig};
        use crate::state::{AppState, OrchestrationIdentity};

        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().to_string_lossy().to_string();
        let config = OrchestrationConfig {
            default: false,
            name: "loop".to_string(),
            roles: vec![OrchestrationRoleConfig {
                agent: None,
                name: "orchestrator".to_string(),
                command: "cat".to_string(),
                start: true,
                description: None,
                prompt_template: None,
                clear: false,
            }],
        };
        let startup =
            prepare_orchestrator_prompt(&config, &cwd, Some("TASK-ALPHA"), Attendance::Unattended)
                .expect("published")
                .context_path;
        let rearm = |known: &std::path::Path| {
            reassert_orchestrator_prompt(&config, &cwd, Some(known))
                .expect("re-armed")
                .context_path
        };
        let first = rearm(&startup);
        let second = rearm(&first);
        // Three publishes in one test can share a timestamp tick; date the
        // earlier two back so their publication order is unambiguous.
        for (path, age) in [(&startup, 120), (&first, 60)] {
            std::fs::File::options()
                .write(true)
                .open(path)
                .and_then(|f| {
                    f.set_modified(
                        std::time::SystemTime::now() - std::time::Duration::from_secs(age),
                    )
                })
                .expect("date the file back");
        }

        let identity = OrchestrationIdentity {
            id: "a".to_string(),
            name: "loop".to_string(),
        };
        let state: SharedState = Arc::new(tokio::sync::RwLock::new(AppState::default()));
        {
            let mut s = state.write().await;
            s.orchestrator_pane_ids.insert("a0".to_string());
            s.pane_orchestration_map
                .insert("a0".to_string(), identity.clone());
            s.record_orchestration_context(&identity, startup.clone());
        }

        // The second re-arm's report wins the race; the first arrives after it.
        record_rearmed_context(&state, "a0", second.to_str().unwrap())
            .await
            .expect("the newer report is followed");
        record_rearmed_context(&state, "a0", first.to_str().unwrap())
            .await
            .expect("an older report is answered ok");

        let mut s = state.write().await;
        assert_eq!(
            s.orchestration_context_paths.get(&identity),
            Some(&second),
            "an older report must not move the record back"
        );
        s.pane_orchestration_map.remove("a0");
        let mut ended = s.take_ended_orchestration_context(&identity);
        ended.sort();
        let mut expected = vec![startup, first, second];
        expected.sort();
        assert_eq!(
            ended, expected,
            "ending the orchestration must remove every file its re-arms published, \
             including one whose report arrived out of order"
        );
    }

    /// PRD #819 audit fix: `PrepareOrchestration` is available exactly where the
    /// publish can deliver its owner-only guarantee, and the capability list
    /// says the same thing the dispatch does.
    ///
    /// **Both halves are asserted against `cfg!(unix)` rather than against a
    /// hardcoded expectation**, which is what makes this one test rather than
    /// two that cannot both run. It pins the property that matters — the gate
    /// and the advertisement agree — so a later change that refuses the verb
    /// while still advertising it, or advertises it while still refusing it,
    /// fails here on whichever platform it is built for. What it deliberately
    /// does **not** do is prove the Windows refusal *text*; only a Windows build
    /// can execute that arm, and `cargo clippy --all-targets` for a Windows
    /// target type-checks it.
    #[test]
    fn prepare_orchestration_is_offered_exactly_where_it_is_supported() {
        let gate = refuse_prepare_where_unsupported();
        let advertised = DAEMON_CAPABILITIES.contains(&CAP_PREPARE_ORCHESTRATION);
        // Issue #1045: the legacy spelling travels with the new one, on exactly
        // the same platforms, so an older desktop is offered what a newer one is.
        assert_eq!(
            DAEMON_CAPABILITIES.contains(&CAP_PREPARE_WORKFLOW),
            advertised,
            "the legacy `prepare-workflow` capability must be advertised exactly where \
             `prepare-orchestration` is"
        );
        assert_eq!(
            gate.is_ok(),
            advertised,
            "the dispatch gate and the advertised capability set must agree; gate = {gate:?}, \
             advertised = {advertised}"
        );
        assert_eq!(
            advertised,
            cfg!(unix),
            "the verb is Unix-only because the publish's mode bits and its \
             `O_NOFOLLOW | O_DIRECTORY` open are"
        );
        // The read-only verbs are unaffected — the refusal is about the write.
        assert!(DAEMON_CAPABILITIES.contains(&CAP_LIST_PROJECTS));
        assert!(DAEMON_CAPABILITIES.contains(&CAP_RESOLVE_PROJECT));
        if let Err(message) = gate {
            assert!(
                message.starts_with(PROJECT_ERR_UNSUPPORTED_PLATFORM),
                "the refusal must carry the stable code, got {message:?}"
            );
        }
    }

    /// PRD #1223 audit V6: the pane-id key rule, run under BOTH platforms'
    /// environment-key equivalence on whichever platform the test runs on.
    ///
    /// The case that made this a defect is Windows-only and a Unix CI can never
    /// execute it: an env carrying `DOT_AGENT_DECK_PANE_ID=pane-a` and
    /// `dot_agent_deck_pane_id=pane-b` is ONE variable for the child there, and
    /// the exact-case comparison saw one valid entry and let the start through
    /// — registering and seeding by `pane-a` while the child could receive
    /// `pane-b`. Both orders are asserted, because which value survives into the
    /// child is not something this side gets to choose.
    #[test]
    fn a_pane_id_key_is_compared_under_the_platforms_own_equivalence() {
        let entry = |key: &str, value: &str| (key.to_string(), value.to_string());
        let canonical_first = [
            entry(DOT_AGENT_DECK_PANE_ID, "pane-a"),
            entry("dot_agent_deck_pane_id", "pane-b"),
        ];
        let variant_first = [
            entry("dot_agent_deck_pane_id", "pane-b"),
            entry(DOT_AGENT_DECK_PANE_ID, "pane-a"),
        ];
        for colliding in [&canonical_first, &variant_first] {
            assert_eq!(
                sole_valid_pane_id_under(colliding, true),
                None,
                "under Windows equivalence these are one variable with two values, so no \
                 single id is safe to register or seed by: {colliding:?}"
            );
        }
        // The same env on Unix is two distinct variables, and only the
        // canonical one names a pane.
        assert_eq!(
            sole_valid_pane_id_under(&canonical_first, false),
            Some("pane-a")
        );
        assert_eq!(
            sole_valid_pane_id_under(&variant_first, false),
            Some("pane-a")
        );
        // A lone differently-cased entry IS the variable on Windows and is not
        // one anywhere else — the half that makes validation and extraction
        // agree, since the spawn arm reads the id with the same rule.
        let variant_only = [entry("Dot_Agent_Deck_Pane_Id", "pane-b")];
        assert_eq!(
            sole_valid_pane_id_under(&variant_only, true),
            Some("pane-b")
        );
        assert_eq!(sole_valid_pane_id_under(&variant_only, false), None);
        // Audit W4: the fold is the FULL Unicode one, because that is what
        // `portable-pty`'s `EnvEntry::map_key` applies on Windows. KELVIN SIGN
        // lowercases to an ASCII `k`, so this spelling and the canonical one
        // are one variable in the child's block — while `eq_ignore_ascii_case`
        // saw two, passed the pair as a single valid entry, and let the start
        // register and seed by an id the child need not have received.
        let kelvin = "DOT_AGENT_DEC\u{212A}_PANE_ID";
        let kelvin_first = [
            entry(kelvin, "pane-b"),
            entry(DOT_AGENT_DECK_PANE_ID, "pane-a"),
        ];
        let kelvin_last = [
            entry(DOT_AGENT_DECK_PANE_ID, "pane-a"),
            entry(kelvin, "pane-b"),
        ];
        for colliding in [&kelvin_first, &kelvin_last] {
            assert_eq!(
                sole_valid_pane_id_under(colliding, true),
                None,
                "KELVIN SIGN folds onto the canonical key the way the spawn map folds it, so \
                 these are one variable with two values: {colliding:?}"
            );
        }
        // Two distinct variables on Unix, where nothing is folded at all.
        assert_eq!(
            sole_valid_pane_id_under(&kelvin_first, false),
            Some("pane-a")
        );
        assert_eq!(
            sole_valid_pane_id_under(&kelvin_last, false),
            Some("pane-a")
        );
        // And on its own it names the variable on Windows, as any other
        // spelling that folds onto the canonical key does.
        let kelvin_only = [entry(kelvin, "pane-b")];
        assert_eq!(sole_valid_pane_id_under(&kelvin_only, true), Some("pane-b"));
        assert_eq!(sole_valid_pane_id_under(&kelvin_only, false), None);
        // Neither equivalence changes what a valid id is.
        let invalid = [entry(DOT_AGENT_DECK_PANE_ID, "pane a")];
        for case_insensitive in [true, false] {
            assert_eq!(sole_valid_pane_id_under(&invalid, case_insensitive), None);
        }
        // And the production reader takes the target platform's rule.
        assert_eq!(
            sole_valid_pane_id(&canonical_first).is_none(),
            cfg!(windows),
            "the shipped comparison must follow the platform it is built for"
        );
    }

    /// Issue #801: every entry is `<issue>-<kebab-slug>`, and no entry appears
    /// twice.
    ///
    /// The shape is not cosmetic — `xtask/linkage-check`'s `contract_breaks`
    /// rule pairs a `changelog.d/<issue>.breaking.md` fragment with an entry by
    /// matching the leading issue number, so an entry that does not open with
    /// one can never satisfy the rule it exists to satisfy. A duplicate is worth
    /// catching for a different reason: the comparison is a set, so a second
    /// copy of an entry changes nothing and would sit there reading as a second
    /// declared break.
    #[test]
    fn declared_contract_breaks_are_well_formed_and_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for entry in CONTRACT_BREAKS {
            let (issue, slug) = entry
                .split_once('-')
                .unwrap_or_else(|| panic!("`{entry}` must be `<issue>-<kebab-slug>`"));
            assert!(
                !issue.is_empty() && issue.bytes().all(|b| b.is_ascii_digit()),
                "`{entry}` must open with the issue number the `.breaking.md` fragment is named for"
            );
            assert!(
                !slug.is_empty()
                    && slug
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "`{entry}`'s slug must be lower-case kebab"
            );
            assert!(seen.insert(*entry), "`{entry}` is listed twice");
        }
    }

    /// Issue #801, the measured false positive as a test: two builds of the same
    /// contract agree however far apart their tags are.
    ///
    /// This is what the branch in the issue could not get. Its `git diff
    /// v0.39.0 HEAD -- src/` was empty and it was still refused, because the
    /// stamp it was judged by named the tag *reachable from* its commit rather
    /// than the contract compiled into it.
    #[test]
    fn a_peer_declaring_this_builds_list_agrees_whatever_its_tag_says() {
        let peer: Vec<String> = CONTRACT_BREAKS.iter().map(|b| (*b).to_string()).collect();
        assert_eq!(
            compare_contract_breaks(Some(&peer)),
            ContractComparison::Agreed
        );
    }

    /// The other half, and the one that stops this being a classifier that only
    /// ever says yes: a peer one declared break behind diverges, and the
    /// divergence NAMES the break and its direction.
    ///
    /// Both halves are asserted from one fixture because the direction is the
    /// part a message has to get right — "you are older" and "I am older" call
    /// for different remedies from the operator reading it.
    #[test]
    fn a_peer_that_lacks_a_declared_break_diverges_in_the_named_direction() {
        let older: Vec<String> = Vec::new();
        match compare_contract_breaks(Some(&older)) {
            ContractComparison::Diverged {
                peer_lacks,
                this_build_lacks,
            } => {
                // Compared as a SET, because `compare_contract_breaks` builds
                // its answer from a `BTreeSet` difference and so returns the
                // names sorted, while `CONTRACT_BREAKS` is in declaration
                // order. Those coincided while the list held one entry and
                // stopped coinciding at the second — asserting the sequence
                // would be pinning an ordering nothing promises.
                let expected: std::collections::BTreeSet<String> =
                    CONTRACT_BREAKS.iter().map(|b| (*b).to_string()).collect();
                assert_eq!(
                    peer_lacks
                        .iter()
                        .cloned()
                        .collect::<std::collections::BTreeSet<_>>(),
                    expected
                );
                assert!(this_build_lacks.is_empty());
            }
            other => panic!("expected a divergence, got {other:?}"),
        }

        let newer = vec!["999-a-break-this-build-predates".to_string()];
        match compare_contract_breaks(Some(&newer)) {
            ContractComparison::Diverged {
                this_build_lacks, ..
            } => assert_eq!(this_build_lacks, vec!["999-a-break-this-build-predates"]),
            other => panic!("expected a divergence, got {other:?}"),
        }
    }

    /// A reply that carries no list at all is a build predating the mechanism,
    /// and is reported as its own state rather than being flattened into
    /// "declares nothing".
    ///
    /// The two are the same *set* and deliberately not the same *answer*: the
    /// desktop connects through `Undeclared` and refuses `Diverged`, so flattening
    /// them would refuse every released daemon up to `v0.40.2` for omitting a
    /// field it was built before.
    #[test]
    fn an_absent_list_is_undeclared_rather_than_an_empty_one() {
        assert_eq!(
            compare_contract_breaks(None),
            ContractComparison::Undeclared
        );
        assert!(matches!(
            compare_contract_breaks(Some(&[])),
            ContractComparison::Diverged { .. } | ContractComparison::Agreed
        ));
    }

    /// Issue #801: the list rides every `hello` reply, including the static
    /// `daemon hello` CLI probe that has no registry to consult.
    #[test]
    fn hello_advertises_the_declared_contract_breaks() {
        let resp = AttachResponse::hello(PROTOCOL_VERSION);
        let advertised = resp
            .contract_breaks
            .as_deref()
            .expect("hello advertises the contract-break list");
        assert_eq!(
            compare_contract_breaks(Some(advertised)),
            ContractComparison::Agreed
        );
        // And it survives the wire, which is the only form the desktop ever
        // reads it in.
        let json = serde_json::to_string(&resp).unwrap();
        let back: AttachResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.contract_breaks.as_deref(), Some(advertised));
    }

    /// Issue #454, the root cause pinned at its own seam: a `StartAgent` for an
    /// ORDINARY dashboard pane — no `tab_membership`, so none of the
    /// orchestration role-map machinery runs — must leave the daemon's
    /// `AppState` able to accept that pane's lifecycle reports.
    ///
    /// Until the fix, `managed_pane_ids` was the only answer the daemon had and
    /// it was populated only by `register_orchestration_role` and by
    /// `apply_event`'s auto-register-on-`SessionStart` branch, so this pane
    /// lived in `AgentPtyRegistry` and nowhere else. `AppState::apply_event`
    /// then rejected every non-`SessionStart` report the pane made — which is
    /// every report the real `dot-agent-deck agent-event` CLI sends — and
    /// `ListAgents` had no live session to join onto the record.
    ///
    /// Two negatives are just as load-bearing. Owning the pane must NOT make a
    /// dashboard pane look like an orchestration role, or `handle_delegate`
    /// would start resolving panes that never joined an orchestration. And the
    /// daemon must NOT record the pane in `managed_pane_ids`: an entry there
    /// survives the child's death (nothing reports it) and would keep admitting
    /// reports for a pane with no process behind it.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_ordinary_daemon_spawned_panes_reports_are_admitted() {
        use crate::daemon_client::{DaemonClient, StartAgentOptions};

        let dir = tempfile::tempdir().expect("tempdir for the attach socket");
        let sock = dir.path().join("attach.sock");
        let registry = Arc::new(AgentPtyRegistry::new());
        let (event_tx, _rx) = broadcast::channel(16);
        let state: SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));

        let server = {
            let sock = sock.clone();
            let registry = registry.clone();
            let state = state.clone();
            tokio::spawn(async move {
                let _ = run_attach_server_with_counter(
                    &sock,
                    registry,
                    event_tx,
                    Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    state,
                )
                .await;
            })
        };
        // The bind happens inside the task, so wait for it to accept.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::net::UnixStream::connect(&sock).await.is_err() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "attach socket never came up at {}",
                sock.display()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let pane_id = "dashboard-pane-454";
        let agent_id = DaemonClient::new(sock.clone())
            .start_agent(StartAgentOptions {
                command: Some("cat".to_string()),
                cwd: Some(dir.path().to_string_lossy().into_owned()),
                env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane_id.to_string())],
                // Deliberately no `tab_membership`: this is a plain dashboard
                // pane, the case the old code registered nowhere.
                ..StartAgentOptions::default()
            })
            .await
            .expect("spawn an ordinary pane through the attach socket");

        // The registry owns the pane — that is the fact the admission check now
        // consults. Nothing was copied into `AppState` to make it true.
        assert!(
            registry
                .agent_records()
                .iter()
                .any(|r| r.id == agent_id && r.pane_id_env.as_deref() == Some(pane_id)),
            "precondition: the registry owns the spawned pane"
        );
        {
            let mut guard = state.write().await;
            assert!(
                !guard.managed_pane_ids.contains(pane_id),
                "an ordinary pane needs no entry in the daemon's registered set: \
                 an entry there could not be revoked when the child died and \
                 would keep admitting reports for a pane with no process behind \
                 it; managed={:?}",
                guard.managed_pane_ids
            );
            assert!(
                !guard.pane_role_map.contains_key(pane_id),
                "owning a dashboard pane must not give it an orchestration ROLE"
            );
            assert!(
                !guard.orchestrator_pane_ids.contains(pane_id),
                "owning a dashboard pane must not make it an orchestrator"
            );
            // The property that actually matters, exercised end to end through
            // the daemon's own `AppState`: the lifecycle report a real
            // `dot-agent-deck agent-event --type running` sends is ADMITTED, and
            // carries the ids `ListAgents` joins on.
            guard.apply_event(thinking_event_454(pane_id, &agent_id));
            let session = guard
                .sessions
                .values()
                .find(|s| s.pane_id.as_deref() == Some(pane_id))
                .expect("a `Thinking` report for a daemon-spawned pane must be admitted");
            assert_eq!(session.agent_id.as_deref(), Some(agent_id.as_str()));
            assert_eq!(session.status, crate::state::SessionStatus::Thinking);
        }

        registry.shutdown_all();
        server.abort();
    }

    /// Issue #1555: a `SubscribeEventsWithSnapshot` reply never carries an event
    /// on its stream that its snapshot already includes, even when the
    /// conversation rolls over while the request is in flight.
    ///
    /// The test sends the request itself, raw, while holding the daemon's
    /// `AppState` write guard, and under that guard broadcasts and applies a
    /// rollover — `gen-a` ends and `gen-b` starts — exactly as
    /// `crate::daemon::ingest_event` does. Whichever side of the guard the
    /// handler lands on, the rollover must be in the snapshot or on the stream,
    /// not both. Here it lands after (the guard is held until the rollover is
    /// done), so the snapshot must name `gen-b` and the stream's first event
    /// must be the next one ingested. A handler that opened its receiver before
    /// taking the guard would get the rollover on the stream as well, which is
    /// the replay the TUI cannot tell apart.
    ///
    /// Greptile on #1577: such a handler must have opened its receiver before
    /// the rollover is sent, or this would pass it. So the request goes out raw,
    /// with no `Hello` round trip in front of it, and the rollover waits until a
    /// new receiver appears or a second passes. A correct handler never opens one
    /// while the guard is held, so for it the wait is the whole second; a wrong
    /// one is a single buffered frame away from opening it.
    ///
    /// The same window carries an agent started while the request is in flight,
    /// whose announcement is broadcast before the receiver opens: it must be in
    /// the snapshot, since the stream cannot carry it.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_ordered_subscription_never_carries_an_event_its_snapshot_includes() {
        use crate::daemon_client::{DaemonClient, StartAgentOptions};
        use crate::event::EventType;

        let dir = tempfile::tempdir().expect("tempdir for the attach socket");
        let sock = dir.path().join("attach.sock");
        let registry = Arc::new(AgentPtyRegistry::new());
        let (event_tx, _rx) = broadcast::channel(16);
        let state: SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));

        let server = {
            let sock = sock.clone();
            let registry = registry.clone();
            let state = state.clone();
            let event_tx = event_tx.clone();
            tokio::spawn(async move {
                let _ = run_attach_server_with_counter(
                    &sock,
                    registry,
                    event_tx,
                    Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    state,
                )
                .await;
            })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::net::UnixStream::connect(&sock).await.is_err() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "attach socket never came up at {}",
                sock.display()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let pane_id = "ordered-pane-1555";
        let agent_id = DaemonClient::new(sock.clone())
            .start_agent(StartAgentOptions {
                command: Some("cat".to_string()),
                cwd: Some(dir.path().to_string_lossy().into_owned()),
                env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane_id.to_string())],
                ..StartAgentOptions::default()
            })
            .await
            .expect("spawn a pane through the attach socket");
        let event = |session: &str, event_type: EventType| crate::event::AgentEvent {
            session_id: session.to_string(),
            event_type,
            agent_type: crate::event::AgentType::ClaudeCode,
            ..thinking_event_454(pane_id, &agent_id)
        };
        crate::daemon::ingest_event(
            &state,
            &event_tx,
            &registry,
            event("gen-a", EventType::SessionStart),
        )
        .await;

        let (mut rd, mut wr) = tokio::net::UnixStream::connect(&sock)
            .await
            .expect("connect for the ordered subscription")
            .into_split();
        let mut guard = state.write().await;
        let receivers = event_tx.receiver_count();
        let request = serde_json::to_vec(&AttachRequest::SubscribeEventsWithSnapshot).unwrap();
        write_frame(&mut wr, KIND_REQ, &request)
            .await
            .expect("send the request");
        let opened_by = tokio::time::Instant::now() + Duration::from_secs(1);
        while event_tx.receiver_count() == receivers && tokio::time::Instant::now() < opened_by {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        for ev in [
            event("gen-a", EventType::SessionEnd),
            event("gen-b", EventType::SessionStart),
        ] {
            let _ = event_tx.send(BroadcastMsg::Event(ev.clone()));
            guard.apply_event(ev);
        }
        // Greptile and Qodo on #1577: an agent started while the request is in
        // flight, registered and then announced the way a spawn does it. Its
        // announcement goes out before the receiver exists, so the snapshot
        // must carry it; a handler that read the registry before taking the
        // guard would have it in neither.
        let late_pane = "ordered-pane-1555-late";
        let late_agent = registry
            .spawn_agent(crate::agent_pty::SpawnOptions {
                command: Some("cat"),
                cwd: Some(dir.path().to_str().expect("a UTF-8 tempdir")),
                env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), late_pane.to_string())],
                ..crate::agent_pty::SpawnOptions::default()
            })
            .expect("spawn the late pane");
        let _ = event_tx.send(BroadcastMsg::Event(thinking_event_454(
            late_pane,
            &late_agent,
        )));
        drop(guard);

        async fn read(rd: &mut tokio::net::unix::OwnedReadHalf) -> (u8, Vec<u8>) {
            tokio::time::timeout(Duration::from_secs(5), read_frame(rd))
                .await
                .expect("the daemon answers within 5 s")
                .expect("the frame reads")
                .expect("the stream is open")
        }
        let (kind, payload) = read(&mut rd).await;
        assert_eq!(kind, KIND_RESP);
        let resp: AttachResponse = serde_json::from_slice(&payload).expect("a response");
        assert!(resp.ok, "the ordered subscription opens: {:?}", resp.error);
        let records = resp.agent_records.expect("the reply carries the snapshot");
        assert!(
            records
                .iter()
                .any(|r| r.id == late_agent && r.pane_id_env.as_deref() == Some(late_pane)),
            "an agent announced before the receiver opened must be in the snapshot, or the \
             client learns of it nowhere"
        );
        let generation = records
            .iter()
            .find(|r| r.pane_id_env.as_deref() == Some(pane_id))
            .and_then(|r| r.live.as_ref())
            .and_then(|live| live.hook_generation.as_ref())
            .map(|generation| generation.session_id.clone());
        assert_eq!(
            generation.as_deref(),
            Some("gen-b"),
            "the snapshot was read after the rollover, so it must name gen-b"
        );

        crate::daemon::ingest_event(
            &state,
            &event_tx,
            &registry,
            event("gen-b", EventType::Thinking),
        )
        .await;
        let (kind, payload) = read(&mut rd).await;
        assert_eq!(kind, KIND_EVENT);
        let first: BroadcastMsg = serde_json::from_slice(&payload).expect("a broadcast");
        let BroadcastMsg::Event(first) = first else {
            panic!("expected an event, got {first:?}");
        };
        assert_eq!(
            (first.session_id.as_str(), first.event_type),
            ("gen-b", EventType::Thinking),
            "the stream must start after the snapshot: the rollover it includes must not \
             follow it"
        );

        registry.shutdown_all();
        server.abort();
    }

    /// PRD #1666 §2.8 (reviews R9Q-A01 / R9Q-01): the real handler's snapshot
    /// carries each pane's inbox, read under the hub's lock together with the
    /// receiver, so a reconnecting client recovers a count and a wake stall
    /// that changed while it was away, and a notice is in the summary or on
    /// the stream, never both.
    ///
    /// The test holds the hub's lock while the request is in flight. A handler
    /// that opens its receiver under that lock cannot open it until the lock
    /// is released; one that opens it first and reads the summaries afterwards
    /// opens it at once, which leaves a window for a notice to land in both.
    /// The wait for the receiver is the Greptile pattern of the test above.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_ordered_subscription_carries_each_panes_inbox_ordered_with_its_notices() {
        use crate::daemon_client::{DaemonClient, StartAgentOptions};

        let dir = tempfile::tempdir().expect("tempdir for the attach socket");
        let sock = dir.path().join("attach.sock");
        let registry = Arc::new(AgentPtyRegistry::new());
        let (event_tx, _rx) = broadcast::channel(64);
        registry.inbox().set_broadcast(event_tx.clone());
        let state: SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let server = {
            let sock = sock.clone();
            let registry = registry.clone();
            let state = state.clone();
            let event_tx = event_tx.clone();
            tokio::spawn(async move {
                let _ = run_attach_server_with_counter(
                    &sock,
                    registry,
                    event_tx,
                    Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    state,
                )
                .await;
            })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::net::UnixStream::connect(&sock).await.is_err() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "attach socket never came up at {}",
                sock.display()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let pane_id = "ordered-inbox-pane";
        let agent_id = DaemonClient::new(sock.clone())
            .start_agent(StartAgentOptions {
                command: Some("cat".to_string()),
                cwd: Some(dir.path().to_string_lossy().into_owned()),
                env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane_id.to_string())],
                ..StartAgentOptions::default()
            })
            .await
            .expect("spawn a pane through the attach socket");
        let post = |subject: &str| {
            registry
                .inbox()
                .post_direct(
                    crate::inbox::Recipient::bound(pane_id, &agent_id),
                    crate::inbox::Content {
                        from: crate::inbox::Sender::Deck {
                            reason: "test".to_string(),
                        },
                        subject: subject.to_string(),
                        body: "b".to_string(),
                        body_trust: crate::inbox::BodyTrust::Trusted,
                        spill_path: None,
                        id: None,
                        preface: None,
                        provenance: None,
                    },
                )
                .expect("post")
                .to_string()
        };
        // Changed while the client was away: a message waiting and nothing
        // having woken the agent for it.
        post("before");
        registry.inbox().set_wake_stalled(pane_id, &agent_id, true);

        let hub = Arc::clone(registry.inbox());
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            hub.with_summary("", "", |_| {
                held_tx.send(()).unwrap();
                let _ = release_rx.recv();
            })
        });
        held_rx.recv().expect("the hub's lock is held");
        let (mut rd, mut wr) = tokio::net::UnixStream::connect(&sock)
            .await
            .expect("connect for the ordered subscription")
            .into_split();
        let receivers = event_tx.receiver_count();
        let request = serde_json::to_vec(&AttachRequest::SubscribeEventsWithSnapshot).unwrap();
        write_frame(&mut wr, KIND_REQ, &request)
            .await
            .expect("send the request");
        // A wall-clock wait, so this pin does not depend on the handler
        // leaving the runtime's workers free (that is the test below's).
        let opened_by = std::time::Instant::now() + Duration::from_secs(1);
        while event_tx.receiver_count() == receivers && std::time::Instant::now() < opened_by {
            std::thread::sleep(Duration::from_millis(10));
        }
        let opened_under_the_hubs_lock = event_tx.receiver_count() != receivers;
        release_tx.send(()).unwrap();
        holder.join().unwrap();
        assert!(
            !opened_under_the_hubs_lock,
            "the receiver must open under the hub's lock, with the summaries; opened \
             before them, a notice sent in between is in both"
        );

        async fn read(rd: &mut tokio::net::unix::OwnedReadHalf) -> (u8, Vec<u8>) {
            tokio::time::timeout(Duration::from_secs(5), read_frame(rd))
                .await
                .expect("the daemon answers within 5 s")
                .expect("the frame reads")
                .expect("the stream is open")
        }
        let (kind, payload) = read(&mut rd).await;
        assert_eq!(kind, KIND_RESP);
        let resp: AttachResponse = serde_json::from_slice(&payload).expect("a response");
        assert!(resp.ok, "the ordered subscription opens: {:?}", resp.error);
        let inbox = resp
            .agent_records
            .expect("the reply carries the snapshot")
            .into_iter()
            .find(|r| r.id == agent_id)
            .expect("the agent is listed")
            .inbox
            .expect("the snapshot carries the pane's inbox");
        assert_eq!(inbox.queued, 1, "the message posted before the snapshot");
        assert!(inbox.wake_stalled, "the stall raised before the snapshot");

        let after = post("after");
        let notice = loop {
            let (kind, payload) = read(&mut rd).await;
            assert_eq!(kind, KIND_EVENT);
            if let BroadcastMsg::Inbox(notice) =
                serde_json::from_slice::<BroadcastMsg>(&payload).expect("a broadcast")
            {
                break notice;
            }
        };
        assert_eq!(
            (notice.message_id.as_str(), notice.state),
            (after.as_str(), crate::inbox::StateName::Queued),
            "the stream's first inbox notice is the post after the snapshot, not one the \
             snapshot already counts"
        );

        registry.shutdown_all();
        server.abort();
    }

    /// Auditor R9S-A02: an ordered subscription waiting for the inbox hub's
    /// lock leaves the runtime running. On a runtime with one worker, the test
    /// holds the hub's lock, sends the request, and then waits on that
    /// runtime's own timer before letting the lock go: a handler that waited
    /// for the lock on the worker would stall the timer until the holder gave
    /// up. The subscription still opens, with its snapshot, once released.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn an_ordered_subscription_waiting_on_the_hub_leaves_the_runtime_running() {
        let dir = tempfile::tempdir().expect("tempdir for the attach socket");
        let sock = dir.path().join("attach.sock");
        let registry = Arc::new(AgentPtyRegistry::new());
        let (event_tx, _rx) = broadcast::channel(64);
        registry.inbox().set_broadcast(event_tx.clone());
        let state: SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let server = {
            let sock = sock.clone();
            let registry = registry.clone();
            let state = state.clone();
            let event_tx = event_tx.clone();
            tokio::spawn(async move {
                let _ = run_attach_server_with_counter(
                    &sock,
                    registry,
                    event_tx,
                    Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    state,
                )
                .await;
            })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::net::UnixStream::connect(&sock).await.is_err() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "attach socket never came up at {}",
                sock.display()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let hub = Arc::clone(registry.inbox());
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        // Whether the test let the lock go, rather than the holder giving up.
        let holder = std::thread::spawn(move || {
            hub.with_summary("", "", |_| {
                held_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).is_ok()
            })
        });
        held_rx.recv().expect("the hub's lock is held");
        let (mut rd, mut wr) = tokio::net::UnixStream::connect(&sock)
            .await
            .expect("connect for the ordered subscription")
            .into_split();
        let receivers = event_tx.receiver_count();
        let request = serde_json::to_vec(&AttachRequest::SubscribeEventsWithSnapshot).unwrap();
        write_frame(&mut wr, KIND_REQ, &request)
            .await
            .expect("send the request");
        tokio::time::sleep(Duration::from_millis(200)).await;
        let opened_while_held = event_tx.receiver_count() != receivers;
        let _ = release_tx.send(());
        let released_by_the_test = tokio::task::spawn_blocking(move || holder.join().unwrap())
            .await
            .unwrap();
        assert!(
            released_by_the_test,
            "the runtime's timer stalled until the holder gave up: the handler waited for the \
             hub's lock on the runtime's worker"
        );
        assert!(
            !opened_while_held,
            "the receiver opened before the hub's lock was released"
        );
        let (kind, payload) = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut rd))
            .await
            .expect("the daemon answers within 5 s")
            .expect("the frame reads")
            .expect("the stream is open");
        assert_eq!(kind, KIND_RESP);
        let resp: AttachResponse = serde_json::from_slice(&payload).expect("a response");
        assert!(resp.ok, "the ordered subscription opens: {:?}", resp.error);
        assert!(
            resp.agent_records.is_some(),
            "the reply carries the snapshot"
        );

        registry.shutdown_all();
        server.abort();
    }

    /// PRD #1666 §2.8 (reviews R9Q-A02 / R9Q-02): the TUI's event subscriber,
    /// started against the real daemon while a pane already has a message
    /// waiting and a wake stall, takes that pane's inbox from its first
    /// subscription's snapshot. The startup hydration registers the pane and
    /// draws its card beside it, in whichever order the two land, and a
    /// message posted afterwards counts on top: the card shows both messages
    /// and the stall, not just the later message.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_first_subscription_takes_a_running_panes_inbox_from_the_real_daemon() {
        use crate::daemon_client::{DaemonClient, StartAgentOptions};

        let dir = tempfile::tempdir().expect("tempdir for the attach socket");
        let sock = dir.path().join("attach.sock");
        let registry = Arc::new(AgentPtyRegistry::new());
        let (event_tx, _rx) = broadcast::channel(64);
        registry.inbox().set_broadcast(event_tx.clone());
        let state: SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let server = {
            let sock = sock.clone();
            let registry = registry.clone();
            let state = state.clone();
            let event_tx = event_tx.clone();
            tokio::spawn(async move {
                let _ = run_attach_server_with_counter(
                    &sock,
                    registry,
                    event_tx,
                    Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    state,
                )
                .await;
            })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::net::UnixStream::connect(&sock).await.is_err() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "attach socket never came up at {}",
                sock.display()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let pane_id = "startup-inbox-pane";
        let agent_id = DaemonClient::new(sock.clone())
            .start_agent(StartAgentOptions {
                command: Some("cat".to_string()),
                cwd: Some(dir.path().to_string_lossy().into_owned()),
                env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane_id.to_string())],
                ..StartAgentOptions::default()
            })
            .await
            .expect("spawn a pane through the attach socket");
        let post = |subject: &str| {
            registry
                .inbox()
                .post_direct(
                    crate::inbox::Recipient::bound(pane_id, &agent_id),
                    crate::inbox::Content {
                        from: crate::inbox::Sender::Deck {
                            reason: "test".to_string(),
                        },
                        subject: subject.to_string(),
                        body: "b".to_string(),
                        body_trust: crate::inbox::BodyTrust::Trusted,
                        spill_path: None,
                        id: None,
                        preface: None,
                        provenance: None,
                    },
                )
                .expect("post");
        };
        post("before the TUI");
        registry.inbox().set_wake_stalled(pane_id, &agent_id, true);

        let receivers = event_tx.receiver_count();
        let tui: SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let subscriber = tokio::spawn(crate::event_subscriber::run(
            DaemonClient::new(sock.clone()),
            tui.clone(),
            crate::event_subscriber::SubscriberConfig {
                initial_delay: Duration::from_millis(10),
                max_delay: Duration::from_millis(50),
                drop_event: None,
                break_on_event: None,
                applied: None,
                project_config_refresh: None,
            },
        ));
        {
            // The startup hydration.
            let mut st = tui.write().await;
            st.register_pane(pane_id.to_string());
            st.insert_placeholder_session(pane_id.to_string(), None, None, Some(agent_id.clone()));
        }
        while event_tx.receiver_count() == receivers {
            assert!(
                tokio::time::Instant::now() < deadline + Duration::from_secs(5),
                "the subscriber never subscribed"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        post("after the TUI");

        let shown = |st: &crate::state::AppState| {
            st.sessions
                .values()
                .find(|s| s.pane_id.as_deref() == Some(pane_id))
                .and_then(|s| s.card_inbox())
                .map(|inbox| (inbox.pending, inbox.stalled))
        };
        let shown_by = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut seen = None;
        while seen != Some((2, true)) && tokio::time::Instant::now() < shown_by {
            tokio::time::sleep(Duration::from_millis(10)).await;
            seen = shown(&*tui.read().await);
        }
        subscriber.abort();
        registry.shutdown_all();
        server.abort();
        assert_eq!(
            seen,
            Some((2, true)),
            "the message and stall from before the TUI, and the message after it"
        );
    }

    /// The payload the real `dot-agent-deck agent-event --type running` CLI puts
    /// on the hook socket (`Commands::AgentEvent` in `main.rs`): a bare
    /// `AgentEvent`, `EventType::Thinking`, a pane-derived session id, and the
    /// `DOT_AGENT_DECK_PANE_ID` / `DOT_AGENT_DECK_AGENT_ID` pair the daemon
    /// injected into the spawned pane. Never a `SessionStart` — which is the
    /// whole reason admission decided issue #454.
    #[cfg(unix)]
    fn thinking_event_454(pane_id: &str, agent_id: &str) -> crate::event::AgentEvent {
        crate::event::AgentEvent {
            session_id: format!("{pane_id}-session"),
            agent_type: crate::event::AgentType::Pi,
            event_type: crate::event::EventType::Thinking,
            tool_name: None,
            tool_detail: None,
            cwd: None,
            timestamp: chrono::Utc::now(),
            user_prompt: None,
            metadata: Default::default(),
            pane_id: Some(pane_id.to_string()),
            agent_id: Some(agent_id.to_string()),
            agent_version: None,
            schema_version: None,
            live_target: None,
            background: None,
            background_revision: None,
        }
    }

    /// Issue #454 review, item 3: a child that exits on its own revokes
    /// admission, and a later `StopAgent` can still clean up after it.
    ///
    /// Both halves failed before. Admission failed because the pane id had been
    /// copied into the daemon's registered set at spawn and only `StopAgent`
    /// removed it — so `dead-pane` stayed admissible for as long as the daemon
    /// lived, while the registry separately allowed an unrelated later spawn to
    /// REUSE that id. Cleanup failed because `StopAgent` read the stopping
    /// agent's `pane_id_env` out of `agent_records()`, which filters exited
    /// entries: for a child that had already died it read `None` and skipped
    /// every cleanup step — permanently, since the same handler then dropped the
    /// registry entry.
    ///
    /// `/usr/bin/true` is the shortest possible version of the normal death
    /// path, not a contrived one: any agent whose process ends before its pane
    /// is closed goes through exactly this.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_naturally_exited_pane_is_disowned_and_still_cleaned_up_on_stop() {
        use crate::daemon_client::{DaemonClient, StartAgentOptions};

        let dir = tempfile::tempdir().expect("tempdir for the attach socket");
        let sock = dir.path().join("attach.sock");
        let registry = Arc::new(AgentPtyRegistry::new());
        let (event_tx, _rx) = broadcast::channel(16);
        let state: SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));

        let server = {
            let sock = sock.clone();
            let registry = registry.clone();
            let state = state.clone();
            tokio::spawn(async move {
                let _ = run_attach_server_with_counter(
                    &sock,
                    registry,
                    event_tx,
                    Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    state,
                )
                .await;
            })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::net::UnixStream::connect(&sock).await.is_err() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "attach socket never came up at {}",
                sock.display()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // A role pane, so the role-map cleanup `StopAgent` owes is observable
        // too — that is the half `agent_records()`' exited filter silently
        // skipped.
        let pane_id = "dead-pane-454";
        let client = DaemonClient::new(sock.clone());
        let agent_id = client
            .start_agent(StartAgentOptions {
                command: Some("/usr/bin/true".to_string()),
                cwd: Some(dir.path().to_string_lossy().into_owned()),
                env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane_id.to_string())],
                tab_membership: Some(crate::agent_pty::TabMembership::Orchestration {
                    name: "dead-orch-454".to_string(),
                    role_index: 0,
                    role_name: "worker".to_string(),
                    is_start_role: false,
                    orchestration_cwd: Some(dir.path().to_string_lossy().into_owned()),
                    display_title: None,
                    orchestration_id: Some("orch-454".to_string()),
                }),
                ..StartAgentOptions::default()
            })
            .await
            .expect("spawn a short-lived role pane through the attach socket");

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while registry.live_count() != 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the child never exited"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // Half one — natural exit WITHOUT a stop. The role registration still
        // stands (nothing has taken it back yet), and the retired generation
        // still owns its OWN pane, because its final report can still be in
        // flight (round-2 reviewer blocker B). What it does NOT do is speak for
        // anyone else's id, and once the role entry AND the registry record are
        // gone below, the dead pane admits nothing at all.
        assert!(
            registry.generation_ownership(Some(pane_id), Some(&agent_id))
                == crate::state::Ownership::Owned,
            "a retired generation still owns its own pane until something \
             claims or reaps it"
        );
        assert!(
            registry.generation_ownership(Some(pane_id), Some("some-other-id-454"))
                == crate::state::Ownership::Unclaimed,
            "but it does not make the pane a bearer token for any other id"
        );

        // Half two — the later `StopAgent` still finds the metadata it needs.
        client
            .stop_agent(&agent_id)
            .await
            .expect("stop the already-dead agent");

        {
            let mut guard = state.write().await;
            assert!(
                !guard.managed_pane_ids.contains(pane_id),
                "StopAgent must unregister a naturally-exited agent's pane; \
                 managed={:?}",
                guard.managed_pane_ids
            );
            assert!(
                !guard.pane_role_map.contains_key(pane_id),
                "StopAgent must take back the dead pane's ROLE, or a later \
                 delegate still resolves it"
            );
            guard.apply_event(thinking_event_454(pane_id, &agent_id));
            assert!(
                guard.sessions.is_empty(),
                "a report naming the dead pane must be refused; sessions={:?}",
                guard.sessions.keys().collect::<Vec<_>>()
            );
        }

        registry.shutdown_all();
        server.abort();
    }

    /// Round-2 audit, blocker C — and a regression the round-1 fix INTRODUCED,
    /// which is why it is worth a test of its own rather than a clause in the
    /// one above.
    ///
    /// `agent_record_any` deliberately resolves a dead agent's pane so that
    /// `StopAgent` can clean up after a child that died on its own. But every
    /// cleanup step downstream of that lookup is PANE-scoped while the agent
    /// being stopped is not, and the registry explicitly permits a live agent to
    /// reuse a dead one's pane id. So: A dies, B takes pane P, a stale
    /// `StopAgent(A)` arrives — and the handler marked P closing, cancelled
    /// every delegation touching it, and `unregister_pane`d B's role, cwd,
    /// orchestrator marker and routing identity. Reachable through ordinary
    /// lifecycle ordering, not only a malicious client.
    ///
    /// On `main` this could not happen for the opposite reason: the filtered
    /// lookup found nothing for A, so cleanup was skipped entirely. Stale state
    /// leaked, but no LIVE agent's state was ever deleted. The fix has to keep
    /// the first behaviour without buying the second, so the pane travels into
    /// the cleanup only while it is still A's to give up.
    ///
    /// The ORDER is the finding: A exits, B claims the pane, and only then is A
    /// stopped.
    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_a_retired_agent_leaves_its_panes_new_occupant_alone() {
        use crate::daemon_client::{DaemonClient, StartAgentOptions};

        let dir = tempfile::tempdir().expect("tempdir for the attach socket");
        let sock = dir.path().join("attach.sock");
        let registry = Arc::new(AgentPtyRegistry::new());
        let (event_tx, _rx) = broadcast::channel(16);
        let state: SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));

        let server = {
            let sock = sock.clone();
            let registry = registry.clone();
            let state = state.clone();
            tokio::spawn(async move {
                let _ = run_attach_server_with_counter(
                    &sock,
                    registry,
                    event_tx,
                    Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    state,
                )
                .await;
            })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::net::UnixStream::connect(&sock).await.is_err() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "attach socket never came up at {}",
                sock.display()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let pane_id = "handover-pane-454";
        let client = DaemonClient::new(sock.clone());
        let role_spawn = |command: &str, role: &str| {
            let dir_path = dir.path().to_string_lossy().into_owned();
            StartAgentOptions {
                command: Some(command.to_string()),
                cwd: Some(dir_path.clone()),
                env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane_id.to_string())],
                tab_membership: Some(crate::agent_pty::TabMembership::Orchestration {
                    name: "handover-orch-454".to_string(),
                    role_index: 0,
                    role_name: role.to_string(),
                    is_start_role: false,
                    orchestration_cwd: Some(dir_path),
                    display_title: None,
                    orchestration_id: Some("orch-handover-454".to_string()),
                }),
                ..StartAgentOptions::default()
            }
        };

        // Generation A takes the pane and immediately dies.
        let old_id = client
            .start_agent(role_spawn("/usr/bin/true", "worker-a"))
            .await
            .expect("spawn the first role pane");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while registry.live_count() != 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the first child never exited"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // Generation B takes the pane over — which the registry allows and the
        // daemon re-registers under B's own role.
        let new_id = client
            .start_agent(role_spawn("/bin/sh", "worker-b"))
            .await
            .expect("the pane must be reusable once its child is gone");
        assert_eq!(
            registry.pane_current_agent_id(pane_id).as_deref(),
            Some(new_id.as_str()),
            "precondition: the live agent on the pane is the second generation"
        );

        // B has work outstanding against it, which is what the pane-scoped
        // cleanup would sweep.
        let armed = registry
            .arm_outstanding_delegation(
                pane_id,
                "worker-b",
                "orchestrator-pane-454",
                "orchestrator-agent-454",
                None,
            )
            .expect("precondition: arming a delegation on the live pane must succeed");

        // Only now does the stale stop for the RETIRED generation arrive.
        client
            .stop_agent(&old_id)
            .await
            .expect("stop the already-dead first generation");

        assert_eq!(
            registry.pane_current_agent_id(pane_id).as_deref(),
            Some(new_id.as_str()),
            "stopping a retired generation must not touch the live agent that \
             took its pane"
        );
        assert!(
            registry
                .take_outstanding_delegation_if(pane_id, armed.seq)
                .is_some(),
            "the live agent's outstanding delegation must survive — the \
             pane-scoped `begin_pane_close` sweep would have cancelled it, \
             silently dropping in-flight orchestration work"
        );
        assert!(
            !registry.is_pane_closing(pane_id),
            "the live agent's pane must not be left marked closing"
        );

        {
            let guard = state.read().await;
            assert!(
                guard.managed_pane_ids.contains(pane_id),
                "the live agent's pane must stay registered; managed={:?}",
                guard.managed_pane_ids
            );
            assert_eq!(
                guard.pane_role_map.get(pane_id).map(String::as_str),
                Some("worker-b"),
                "the live agent's ROLE must survive — losing it means every \
                 later delegate to `worker-b` resolves nothing"
            );
            assert!(guard.pane_cwd_map.contains_key(pane_id), "…and its cwd");
            assert!(
                guard.pane_orchestration_map.contains_key(pane_id),
                "…and its routing identity"
            );
        }

        registry.shutdown_all();
        server.abort();
    }

    /// PRD #1223: a successful `StopAgent` announces the closed pane to EVERY
    /// subscriber — not only the client that asked, which is how a desktop stop
    /// left an attached TUI's card up forever — naming the stopped agent, after
    /// the daemon has unregistered the pane. A stale stop for a retired
    /// generation whose pane a successor has since taken announces nothing: the
    /// removal would otherwise take the LIVE successor's card off every TUI.
    #[cfg(unix)]
    #[tokio::test]
    async fn stop_agent_announces_the_closed_pane_but_a_stale_stop_announces_nothing() {
        use crate::daemon_client::{DaemonClient, StartAgentOptions};

        let dir = tempfile::tempdir().expect("tempdir for the attach socket");
        let sock = dir.path().join("attach.sock");
        let registry = Arc::new(AgentPtyRegistry::new());
        let (event_tx, mut rx) = broadcast::channel(64);
        let state: SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));

        let server = {
            let sock = sock.clone();
            let registry = registry.clone();
            let state = state.clone();
            tokio::spawn(async move {
                let _ = run_attach_server_with_counter(
                    &sock,
                    registry,
                    event_tx,
                    Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    state,
                )
                .await;
            })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::net::UnixStream::connect(&sock).await.is_err() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "attach socket never came up at {}",
                sock.display()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let client = DaemonClient::new(sock.clone());
        let spawn_on = |command: &str, pane_id: &str| StartAgentOptions {
            command: Some(command.to_string()),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane_id.to_string())],
            ..StartAgentOptions::default()
        };
        let closures = |rx: &mut broadcast::Receiver<BroadcastMsg>| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .filter_map(|msg| match msg {
                    BroadcastMsg::Event(e) if e.is_daemon_pane_closed() => Some(e),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        // The ordinary stop.
        let pane_id = "stopped-pane-1223";
        let agent_id = client
            .start_agent(spawn_on("/bin/cat", pane_id))
            .await
            .expect("spawn a live pane");
        let _ = closures(&mut rx);
        client.stop_agent(&agent_id).await.expect("stop it");
        let announced = closures(&mut rx);
        let [closure] = announced.as_slice() else {
            panic!("expected exactly one pane-closed announcement, got {announced:#?}");
        };
        assert_eq!(closure.pane_id.as_deref(), Some(pane_id));
        assert_eq!(closure.agent_id.as_deref(), Some(agent_id.as_str()));
        assert_eq!(
            closure.session_id,
            crate::state::placeholder_session_id(pane_id),
            "filed under the placeholder key the start's card uses"
        );
        assert!(
            !state.read().await.managed_pane_ids.contains(pane_id),
            "announced only once the daemon itself has let the pane go"
        );

        // The stale stop: A dies, B takes the pane, only then is A stopped.
        let pane_id = "handover-pane-1223";
        let old_id = client
            .start_agent(spawn_on("/usr/bin/true", pane_id))
            .await
            .expect("spawn the first generation");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while registry.live_count() != 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the first child never exited"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let new_id = client
            .start_agent(spawn_on("/bin/cat", pane_id))
            .await
            .expect("the pane is reusable once its child is gone");
        let _ = closures(&mut rx);
        client
            .stop_agent(&old_id)
            .await
            .expect("stop the retired generation");
        let announced = closures(&mut rx);
        assert!(
            announced.is_empty(),
            "a stale stop must not announce the successor's pane closed: {announced:#?}"
        );
        assert_eq!(
            registry.pane_current_agent_id(pane_id).as_deref(),
            Some(new_id.as_str())
        );

        registry.shutdown_all();
        server.abort();
    }

    /// PR #1735 third review, finding 1: a start whose seed is refused after
    /// the agent's own `SessionStart` hook already surfaced its card. The hook
    /// lands while the start is paused between its spawn and its seed post,
    /// and the deck fills in the same window, so the post is refused. The
    /// failed start must take the card back off every attached client — one
    /// pane-closed announcement naming the agent — and leave nothing of the
    /// pane registered in the daemon, the session the hook created included.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_start_whose_seed_is_refused_after_its_hook_surfaced_it_announces_the_pane_closed() {
        use crate::daemon_client::{DaemonClient, StartAgentOptions};

        let dir = tempfile::tempdir().expect("tempdir for the attach socket");
        let sock = dir.path().join("attach.sock");
        let registry = Arc::new(AgentPtyRegistry::new());
        let (event_tx, mut rx) = broadcast::channel(4096);
        let state: SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));

        let server = {
            let sock = sock.clone();
            let registry = registry.clone();
            let state = state.clone();
            let event_tx = event_tx.clone();
            tokio::spawn(async move {
                let _ = run_attach_server_with_counter(
                    &sock,
                    registry,
                    event_tx,
                    Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    state,
                )
                .await;
            })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::net::UnixStream::connect(&sock).await.is_err() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "attach socket never came up at {}",
                sock.display()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let pane_id = "seed-refused-after-hook";
        let reached = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        SEED_POST_PAUSES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((pane_id.to_string(), reached.clone(), resume.clone()));
        let start = {
            let client = DaemonClient::new(sock.clone());
            let cwd = dir.path().to_string_lossy().into_owned();
            tokio::spawn(async move {
                client
                    .start_agent(StartAgentOptions {
                        command: Some("/bin/cat".to_string()),
                        cwd: Some(cwd),
                        env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane_id.to_string())],
                        seed: Some("the task this agent was started for".to_string()),
                        ..StartAgentOptions::default()
                    })
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(10), reached.notified())
            .await
            .expect("the start reaches its seed post");
        let agent_id = registry
            .pane_current_agent_id(pane_id)
            .expect("the agent is live while its start is paused");

        // The agent's own SessionStart lands first, and is broadcast as a card.
        let hook = crate::event::AgentEvent {
            session_id: "seed-refused-session".to_string(),
            event_type: crate::event::EventType::SessionStart,
            agent_type: crate::event::AgentType::ClaudeCode,
            ..thinking_event_454(pane_id, &agent_id)
        };
        crate::daemon::ingest_event(&state, &event_tx, &registry, hook).await;
        let surfaced = std::iter::from_fn(|| rx.try_recv().ok()).any(|msg| {
            matches!(msg, BroadcastMsg::Event(ref e)
                if e.event_type == crate::event::EventType::SessionStart
                    && e.pane_id.as_deref() == Some(pane_id))
        });
        assert!(surfaced, "the hook surfaced the pane to attached clients");
        let sessions_on_pane = |guard: &crate::state::AppState| {
            guard
                .sessions
                .values()
                .filter(|s| s.pane_id.as_deref() == Some(pane_id))
                .count()
        };
        assert_eq!(
            sessions_on_pane(&*state.read().await),
            1,
            "the hook created the pane's session in the daemon"
        );

        // Then the deck fills, so the seed post is refused.
        let limits = registry.inbox().limits();
        'fill: for pane in 0.. {
            let to = crate::inbox::Recipient::bound(format!("filler-{pane}"), "filler");
            for n in 0..limits.max_per_recipient {
                if registry
                    .inbox()
                    .post_direct(
                        to.clone(),
                        crate::inbox::Content::from_deck("test", format!("filler {n}"), "x"),
                    )
                    .is_err()
                {
                    break 'fill;
                }
            }
        }
        resume.notify_one();
        let refused = tokio::time::timeout(Duration::from_secs(15), start)
            .await
            .expect("the start answers")
            .expect("the start task");
        let error = refused.expect_err("a start that lost its seed fails");
        assert!(
            error.to_string().contains("first prompt"),
            "the refusal names the first prompt: {error}"
        );

        let closures: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|msg| match msg {
                BroadcastMsg::Event(e) if e.is_daemon_pane_closed() => Some(e),
                _ => None,
            })
            .collect();
        let [closure] = closures.as_slice() else {
            panic!("expected exactly one pane-closed announcement, got {closures:#?}");
        };
        assert_eq!(closure.pane_id.as_deref(), Some(pane_id));
        assert_eq!(closure.agent_id.as_deref(), Some(agent_id.as_str()));
        let guard = state.read().await;
        assert!(
            !guard.managed_pane_ids.contains(pane_id),
            "the failed start leaves the pane unregistered"
        );
        assert_eq!(
            sessions_on_pane(&guard),
            0,
            "nor any session of the start that failed"
        );
        drop(guard);
        assert_eq!(registry.pane_current_agent_id(pane_id), None);

        registry.shutdown_all();
        server.abort();
    }

    /// Round-3 review, blocker 1 — the same finding as the test above, one
    /// ordering earlier, which is the ordering the fix for it MISSED.
    ///
    /// The gate that decided whether the stopping agent still owed its pane any
    /// cleanup asked `pane_current_agent_id`, and that lookup sees only
    /// PUBLISHED, non-exited agents. A successor that has RESERVED the pane and
    /// not published yet — the window `spawn_agent` occupies between taking its
    /// reservation and inserting its record, which every spawn passes through —
    /// therefore came back `None`, and `None` was read as "nobody holds this
    /// pane, so it is still mine to give up". The handler then marked the pane
    /// closing, cancelled every delegation touching it, and `unregister_pane`d
    /// the pane's role, cwd, orchestrator marker and routing identity, all of
    /// which the successor was in the middle of claiming.
    ///
    /// The sibling above places the successor fully LIVE before the stop, so it
    /// catches neither this ordering nor the check-then-act one (the successor
    /// reserving after the gate but before `unregister_pane`, across a
    /// `close_agent` that can spend the full three-second termination grace).
    /// Both are answered the same way, by the durable hold whose own two
    /// properties are pinned in `crate::agent_pty`'s tests; this one pins that
    /// the HANDLER actually takes it.
    ///
    /// What survives here is the predecessor's own registration, because the
    /// successor has not published yet — and that is the correct outcome, not a
    /// leak: the pane is the successor's, so the successor's `StartAgent`
    /// overwrites every one of these entries the moment it publishes, and its
    /// own close is what takes them back.
    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_a_retired_agent_leaves_a_pane_its_successor_has_reserved_alone() {
        use crate::daemon_client::{DaemonClient, StartAgentOptions};

        let dir = tempfile::tempdir().expect("tempdir for the attach socket");
        let sock = dir.path().join("attach.sock");
        let registry = Arc::new(AgentPtyRegistry::new());
        let (event_tx, _rx) = broadcast::channel(16);
        let state: SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));

        let server = {
            let sock = sock.clone();
            let registry = registry.clone();
            let state = state.clone();
            tokio::spawn(async move {
                let _ = run_attach_server_with_counter(
                    &sock,
                    registry,
                    event_tx,
                    Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    state,
                )
                .await;
            })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::net::UnixStream::connect(&sock).await.is_err() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "attach socket never came up at {}",
                sock.display()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let pane_id = "reserved-handover-pane-454";
        let client = DaemonClient::new(sock.clone());
        let dir_path = dir.path().to_string_lossy().into_owned();
        let old_id = client
            .start_agent(StartAgentOptions {
                command: Some("/usr/bin/true".to_string()),
                cwd: Some(dir_path.clone()),
                env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane_id.to_string())],
                tab_membership: Some(crate::agent_pty::TabMembership::Orchestration {
                    name: "reserved-orch-454".to_string(),
                    role_index: 0,
                    role_name: "worker-a".to_string(),
                    is_start_role: false,
                    orchestration_cwd: Some(dir_path),
                    display_title: None,
                    orchestration_id: Some("orch-reserved-454".to_string()),
                }),
                ..StartAgentOptions::default()
            })
            .await
            .expect("spawn the first role pane");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while registry.live_count() != 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the first child never exited"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // The successor is mid-spawn: it holds the pane's reservation and has
        // not published a record yet.
        registry.reserve_pane_for_test("successor-454", pane_id);
        assert!(
            registry.pane_current_agent_id(pane_id).is_none(),
            "precondition: the old gate's question answers None in exactly this \
             state, which is why it authorised the cleanup"
        );

        // Work outstanding against the pane — what the pane-scoped
        // `begin_pane_close` sweep would silently drop.
        let armed = registry
            .arm_outstanding_delegation(
                pane_id,
                "worker-a",
                "orchestrator-pane-454",
                "orchestrator-agent-454",
                None,
            )
            .expect("precondition: arming a delegation on the pane must succeed");

        client
            .stop_agent(&old_id)
            .await
            .expect("stop the already-dead first generation");

        assert!(
            registry
                .take_outstanding_delegation_if(pane_id, armed.seq)
                .is_some(),
            "the pane's outstanding delegation must survive — `begin_pane_close` \
             would have cancelled it on behalf of an agent that no longer owns \
             the pane"
        );
        assert!(
            !registry.is_pane_closing(pane_id),
            "the successor's pane must not be left marked closing"
        );
        {
            let guard = state.read().await;
            assert!(
                guard.managed_pane_ids.contains(pane_id),
                "a pane a successor has already reserved must not be \
                 unregistered by its predecessor's close; managed={:?}",
                guard.managed_pane_ids
            );
            assert_eq!(
                guard.pane_role_map.get(pane_id).map(String::as_str),
                Some("worker-a"),
                "…nor may its ROLE be taken back: the successor's `StartAgent` \
                 is about to overwrite this entry, and deleting it afterwards \
                 leaves every delegate to that role resolving nothing"
            );
            assert!(guard.pane_cwd_map.contains_key(pane_id), "…nor its cwd");
            assert!(
                guard.pane_orchestration_map.contains_key(pane_id),
                "…nor its routing identity"
            );
        }

        registry.shutdown_all();
        server.abort();
    }

    /// PRD #20 Greptile finding #6 (coder-authored): the per-attach STREAM_IN
    /// rejection channel must be BOUNDED so a client flooding a history-only /
    /// view-only target with keystrokes — while the output task biases toward PTY
    /// output and drains rejections slowly — cannot grow the daemon's memory
    /// without limit. Flood the channel far past its capacity WITHOUT draining
    /// (modeling exactly that backlog) and prove: every enqueue returns without
    /// blocking, and the queue never holds more than [`REJECT_QUEUE_CAP`] items —
    /// the flood is dropped/coalesced, not buffered. Before the fix the channel
    /// was `unbounded_channel`, so this backlog would hold all
    /// `REJECT_QUEUE_CAP * 100` items instead of the cap.
    #[tokio::test]
    async fn reject_queue_is_bounded_under_flood() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(REJECT_QUEUE_CAP);
        // A flooding client keeps typing into a non-live target; the receiver
        // (output task) is busy with PTY output and never drains here.
        let flood = REJECT_QUEUE_CAP * 100;
        for _ in 0..flood {
            // `enqueue_reject` must be strictly non-blocking; if it ever awaited
            // or panicked on a full queue, this loop would hang or fail.
            enqueue_reject(&tx, b"history-only");
        }
        let mut buffered = 0usize;
        while rx.try_recv().is_ok() {
            buffered += 1;
        }
        assert!(
            buffered <= REJECT_QUEUE_CAP,
            "reject queue grew past its bound: buffered {buffered} > cap {REJECT_QUEUE_CAP} \
             (a flood of {flood} rejections must be coalesced/dropped, not buffered)"
        );
        assert_eq!(
            buffered, REJECT_QUEUE_CAP,
            "an undrained flood should fill the bounded queue exactly to its cap"
        );
    }

    #[tokio::test]
    async fn frame_round_trip() {
        let mut buf: Vec<u8> = Vec::new();
        write_frame(&mut buf, KIND_STREAM_OUT, b"hello")
            .await
            .unwrap();
        let mut cursor = std::io::Cursor::new(buf);
        let (kind, payload) = read_frame(&mut cursor).await.unwrap().unwrap();
        assert_eq!(kind, KIND_STREAM_OUT);
        assert_eq!(payload, b"hello");
    }

    #[tokio::test]
    async fn frame_eof_returns_none() {
        let buf: Vec<u8> = Vec::new();
        let mut cursor = std::io::Cursor::new(buf);
        assert!(read_frame(&mut cursor).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn frame_partial_header_returns_err() {
        // 1, 2, 3, 4 bytes followed by EOF must each be reported as a
        // truncated frame (Err), not a clean disconnect (Ok(None)). Only
        // 0-bytes-then-EOF is a clean disconnect.
        for n in 1usize..=4 {
            let buf: Vec<u8> = vec![0u8; n];
            let mut cursor = std::io::Cursor::new(buf);
            let err = read_frame(&mut cursor)
                .await
                .expect_err(&format!("expected Err for {n}-byte partial header"));
            assert_eq!(
                err.kind(),
                io::ErrorKind::UnexpectedEof,
                "wrong error kind for {n}-byte partial header"
            );
        }
    }

    #[tokio::test]
    async fn frame_partial_body_returns_err() {
        // Header claims 16 bytes of payload; only 5 supplied before EOF.
        // The body read must fail as truncated.
        let mut buf: Vec<u8> = Vec::new();
        buf.push(KIND_STREAM_OUT);
        buf.extend_from_slice(&16u32.to_be_bytes());
        buf.extend_from_slice(b"hello"); // 5 bytes — short
        let mut cursor = std::io::Cursor::new(buf);
        let err = read_frame(&mut cursor)
            .await
            .expect_err("expected Err for truncated body");
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[tokio::test]
    async fn frame_zero_length_payload() {
        let mut buf: Vec<u8> = Vec::new();
        write_frame(&mut buf, KIND_STREAM_END, &[]).await.unwrap();
        let mut cursor = std::io::Cursor::new(buf);
        let (kind, payload) = read_frame(&mut cursor).await.unwrap().unwrap();
        assert_eq!(kind, KIND_STREAM_END);
        assert!(payload.is_empty());
    }

    #[tokio::test]
    async fn frame_rejects_oversize() {
        // Hand-crafted header claiming 32 MiB payload — must be rejected
        // before any allocation happens.
        let mut buf: Vec<u8> = vec![KIND_STREAM_OUT];
        buf.extend_from_slice(&((MAX_FRAME_LEN as u32 + 1).to_be_bytes()));
        let mut cursor = std::io::Cursor::new(buf);
        let err = read_frame(&mut cursor).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn request_serde_round_trip() {
        let req = AttachRequest::StartAgent {
            command: Some("/bin/sh".into()),
            cwd: None,
            rows: 24,
            cols: 80,
            env: vec![("FOO".into(), "BAR".into())],
            display_name: Some("auditor".into()),
            tab_membership: None,
            agent_type: None,
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: AttachRequest = serde_json::from_str(&json).unwrap();
        match back {
            AttachRequest::StartAgent {
                command,
                env,
                display_name,
                tab_membership,
                ..
            } => {
                assert_eq!(command.as_deref(), Some("/bin/sh"));
                assert_eq!(env, vec![("FOO".to_string(), "BAR".to_string())]);
                assert_eq!(display_name.as_deref(), Some("auditor"));
                assert!(tab_membership.is_none());
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn start_agent_omits_display_name_when_none() {
        // Forward compat: older daemons must accept a StartAgent payload
        // that doesn't carry `display_name`, and the field must not be
        // present in JSON when it's None.
        let req = AttachRequest::StartAgent {
            command: Some("/bin/sh".into()),
            cwd: None,
            rows: 24,
            cols: 80,
            env: vec![],
            display_name: None,
            tab_membership: None,
            agent_type: None,
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        };
        let v: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&req).unwrap()).unwrap();
        assert!(
            !v.as_object().unwrap().contains_key("display_name"),
            "display_name=None should be omitted from the wire payload"
        );
        assert!(
            !v.as_object().unwrap().contains_key("tab_membership"),
            "tab_membership=None should be omitted from the wire payload"
        );
        assert!(
            !v.as_object().unwrap().contains_key("agent_type"),
            "agent_type=None should be omitted from the wire payload"
        );
        // PRD #201: the additive `seed` field is `skip_serializing_if`, so a
        // no-seed StartAgent keeps the exact legacy wire shape an older daemon
        // parses — the reason `get-seed`/`seed` need no `PROTOCOL_VERSION` bump.
        assert!(
            !v.as_object().unwrap().contains_key("seed"),
            "seed=None should be omitted from the wire payload"
        );
    }

    #[test]
    fn start_agent_with_mode_tab_membership_round_trip() {
        // PRD #76 M2.12: tab_membership round-trips through the wire format
        // and survives `serde_json::from_str` on a foreign client.
        let req = AttachRequest::StartAgent {
            command: Some("claude".into()),
            cwd: Some("/work".into()),
            rows: 24,
            cols: 80,
            env: vec![],
            display_name: Some("k8s-ops".into()),
            tab_membership: Some(TabMembership::Mode {
                name: "k8s-ops".into(),
            }),
            agent_type: None,
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        };
        let json = serde_json::to_string(&req).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        // Wire shape sanity: tagged enum with snake_case kind.
        assert_eq!(v["tab_membership"]["kind"], "mode");
        assert_eq!(v["tab_membership"]["name"], "k8s-ops");
        let back: AttachRequest = serde_json::from_str(&json).unwrap();
        match back {
            AttachRequest::StartAgent { tab_membership, .. } => {
                assert_eq!(
                    tab_membership,
                    Some(TabMembership::Mode {
                        name: "k8s-ops".into()
                    })
                );
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn start_agent_with_orchestration_tab_membership_round_trip() {
        let req = AttachRequest::StartAgent {
            command: Some("claude".into()),
            cwd: Some("/work".into()),
            rows: 24,
            cols: 80,
            env: vec![],
            display_name: Some("coder".into()),
            tab_membership: Some(TabMembership::Orchestration {
                name: "tdd-cycle".into(),
                role_index: 2,
                role_name: "coder".into(),
                is_start_role: false,
                orchestration_cwd: None,
                display_title: None,
                orchestration_id: Some("orch-test-0".to_string()),
            }),
            agent_type: None,
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        };
        let json = serde_json::to_string(&req).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["tab_membership"]["kind"], "orchestration");
        assert_eq!(v["tab_membership"]["name"], "tdd-cycle");
        assert_eq!(v["tab_membership"]["role_index"], 2);
        assert_eq!(v["tab_membership"]["role_name"], "coder");
        assert_eq!(v["tab_membership"]["is_start_role"], false);
        let back: AttachRequest = serde_json::from_str(&json).unwrap();
        match back {
            AttachRequest::StartAgent { tab_membership, .. } => {
                assert_eq!(
                    tab_membership,
                    Some(TabMembership::Orchestration {
                        name: "tdd-cycle".into(),
                        role_index: 2,
                        role_name: "coder".into(),
                        is_start_role: false,
                        orchestration_cwd: None,
                        display_title: None,
                        orchestration_id: Some("orch-test-0".to_string()),
                    })
                );
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn agent_record_with_tab_membership_round_trip() {
        // PRD #76 M2.12: the daemon's echo via `list_agents` must serialize
        // tab_membership so the TUI can rebuild tabs on reconnect. Older
        // clients ignore the unknown field; older daemons omit it (None).
        let rec = AgentRecord {
            id: "7".into(),
            pane_id_env: Some("pid-7".into()),
            display_name: Some("coder".into()),
            cwd: Some("/work".into()),
            tab_membership: Some(TabMembership::Orchestration {
                name: "tdd-cycle".into(),
                role_index: 1,
                role_name: "coder".into(),
                is_start_role: false,
                orchestration_cwd: None,
                display_title: None,
                orchestration_id: Some("orch-test-0".to_string()),
            }),
            agent_type: None,
            rows: 0,
            cols: 0,
            live: None,
            spawned_at_ms: None,
            cli_name: None,
            prompt_keys: None,
            crashed: None,
            orchestrator_context_path: None,
            authoring_kind: None,
            inbox: None,
            input_held: None,
            input_discarded: None,
            project_config_exists: None,
            restore_warning: None,
        };
        let json = serde_json::to_string(&rec).unwrap();
        let back: AgentRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(back.tab_membership, rec.tab_membership);
    }

    #[test]
    fn agent_record_omits_tab_membership_when_none() {
        let rec = AgentRecord {
            id: "1".into(),
            pane_id_env: None,
            display_name: None,
            cwd: None,
            tab_membership: None,
            agent_type: None,
            rows: 0,
            cols: 0,
            live: None,
            spawned_at_ms: None,
            cli_name: None,
            prompt_keys: None,
            crashed: None,
            orchestrator_context_path: None,
            authoring_kind: None,
            inbox: None,
            input_held: None,
            input_discarded: None,
            project_config_exists: None,
            restore_warning: None,
        };
        let v: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&rec).unwrap()).unwrap();
        assert!(
            !v.as_object().unwrap().contains_key("tab_membership"),
            "tab_membership=None should be omitted from the wire payload"
        );
        let back: AgentRecord =
            serde_json::from_str(&serde_json::to_string(&rec).unwrap()).unwrap();
        assert!(back.tab_membership.is_none());
    }

    #[test]
    fn agent_record_without_tab_membership_field_deserializes() {
        // Forward compat: an older daemon that doesn't know about
        // tab_membership omits the field. A newer TUI must deserialize the
        // payload with `tab_membership: None` and treat the agent as a
        // dashboard pane on hydration.
        let json = r#"{"id":"1","display_name":"foo","cwd":"/tmp"}"#;
        let rec: AgentRecord = serde_json::from_str(json).unwrap();
        assert!(rec.tab_membership.is_none());
    }

    #[test]
    fn start_agent_deserializes_old_client_shape_without_tab_membership() {
        // M2.12 fixup auditor #4: explicit compat test using a
        // hand-crafted JSON literal in the *old* client shape — no
        // `tab_membership` field at all. A newer daemon must accept
        // the payload and decode `tab_membership: None`. Asserting via
        // round-trip of the current struct doesn't catch this: it'd
        // serialize the (`skip_serializing_if = None`) field as
        // absent, but only because our struct produces that shape.
        // This test pins the actual wire surface an older client
        // would send.
        let json = r#"{
            "op": "start-agent",
            "command": "/bin/sh",
            "cwd": "/tmp",
            "rows": 24,
            "cols": 80,
            "env": [],
            "display_name": "auditor"
        }"#;
        let req: AttachRequest = serde_json::from_str(json).unwrap();
        match req {
            AttachRequest::StartAgent {
                command,
                cwd,
                display_name,
                tab_membership,
                rows,
                cols,
                ..
            } => {
                assert_eq!(command.as_deref(), Some("/bin/sh"));
                assert_eq!(cwd.as_deref(), Some("/tmp"));
                assert_eq!(display_name.as_deref(), Some("auditor"));
                assert_eq!(rows, 24);
                assert_eq!(cols, 80);
                assert!(
                    tab_membership.is_none(),
                    "old-client payload without tab_membership must decode as None"
                );
            }
            _ => panic!("expected StartAgent variant, got {req:?}"),
        }
    }

    #[test]
    fn agent_record_deserializes_old_daemon_shape_without_tab_membership() {
        // M2.12 fixup auditor #4 (sibling case): hand-crafted JSON
        // literal in the *old* daemon shape — `AgentRecord` without a
        // `tab_membership` field. A newer TUI must accept the payload
        // and decode `tab_membership: None`, treating the agent as a
        // dashboard pane on hydration.
        let json = r#"{
            "id": "42",
            "pane_id_env": "pid-42",
            "display_name": "auditor",
            "cwd": "/work"
        }"#;
        let rec: AgentRecord = serde_json::from_str(json).unwrap();
        assert_eq!(rec.id, "42");
        assert_eq!(rec.pane_id_env.as_deref(), Some("pid-42"));
        assert_eq!(rec.display_name.as_deref(), Some("auditor"));
        assert_eq!(rec.cwd.as_deref(), Some("/work"));
        assert!(
            rec.tab_membership.is_none(),
            "old-daemon record without tab_membership must decode as None"
        );
    }

    /// Scenario: Build a `SessionSnapshot` for every `SessionStatus` variant
    /// and round-trip it through JSON, asserting the status (and the agent
    /// type / active tool / tool count / prompts) survive; attach one to an
    /// `AgentRecord` and confirm `live` round-trips as `Some`; finally decode
    /// an older-daemon `AgentRecord` JSON that predates the `live` field and
    /// assert it deserializes with `live == None` (additive optional — no
    /// `PROTOCOL_VERSION` bump).
    #[spec("session/live/001")]
    #[test]
    fn live_001_session_snapshot_serde_and_agent_record_back_compat() {
        use crate::event::AgentType;
        use crate::state::{ActiveTool, SessionSnapshot, SessionStatus};

        // (a) Every SessionStatus variant survives a SessionSnapshot round-trip.
        for status in [
            SessionStatus::Idle,
            SessionStatus::Working,
            SessionStatus::Thinking,
            SessionStatus::WaitingForInput,
            SessionStatus::Compacting,
            SessionStatus::Error,
        ] {
            let snap = SessionSnapshot {
                output_set_status: false,
                subagent_wait: None,
                status: status.clone(),
                agent_type: Some(AgentType::ClaudeCode),
                active_tool: Some(ActiveTool {
                    name: "Read".into(),
                    detail: Some("src/main.rs".into()),
                }),
                tool_count: 3,
                first_prompts: vec!["build the feature".into()],
                last_user_prompt: Some("build the feature".into()),
                live_target: None,
                last_activity_ms: None,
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
            };
            let json = serde_json::to_string(&snap).expect("SessionSnapshot serializes");
            let back: SessionSnapshot =
                serde_json::from_str(&json).expect("SessionSnapshot deserializes");
            assert_eq!(back.status, status, "status must round-trip for {status:?}");
            assert_eq!(back.agent_type, Some(AgentType::ClaudeCode));
            assert_eq!(
                back.active_tool.as_ref().map(|t| t.name.as_str()),
                Some("Read"),
                "active tool name must round-trip"
            );
            assert_eq!(back.tool_count, 3);
            assert_eq!(back.first_prompts, vec!["build the feature".to_string()]);
            assert_eq!(back.last_user_prompt.as_deref(), Some("build the feature"));
        }

        // (b) An AgentRecord carrying a live snapshot round-trips with live == Some.
        let rec = AgentRecord {
            input_held: None,
            input_discarded: None,
            project_config_exists: None,
            restore_warning: None,
            id: "9".into(),
            pane_id_env: Some("pane-9".into()),
            display_name: None,
            cwd: None,
            tab_membership: None,
            agent_type: None,
            rows: 0,
            cols: 0,
            live: Some(SessionSnapshot {
                output_set_status: false,
                subagent_wait: None,
                status: SessionStatus::Working,
                agent_type: Some(AgentType::ClaudeCode),
                active_tool: None,
                tool_count: 0,
                first_prompts: Vec::new(),
                last_user_prompt: None,
                live_target: None,
                last_activity_ms: None,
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
            }),
            spawned_at_ms: None,
            cli_name: None,
            prompt_keys: None,
            crashed: None,
            orchestrator_context_path: None,
            authoring_kind: None,
            inbox: None,
        };
        let json = serde_json::to_string(&rec).expect("AgentRecord serializes");
        let back: AgentRecord = serde_json::from_str(&json).expect("AgentRecord deserializes");
        let live = back
            .live
            .expect("live snapshot must survive the AgentRecord round-trip");
        assert_eq!(live.status, SessionStatus::Working);
        assert_eq!(live.agent_type, Some(AgentType::ClaudeCode));

        // (c) Back-compat: an older daemon's AgentRecord JSON has no `live`
        // field at all. It must decode via `#[serde(default)]` with
        // live == None — additive optional, no PROTOCOL_VERSION bump.
        let legacy = r#"{
            "id": "42",
            "pane_id_env": "pid-42",
            "display_name": "auditor",
            "cwd": "/work"
        }"#;
        let old: AgentRecord = serde_json::from_str(legacy)
            .expect("older daemon shape must decode via #[serde(default)] on live");
        assert!(
            old.live.is_none(),
            "older AgentRecord without a live field must decode as None"
        );
    }

    /// Scenario: Build a live `SessionState` whose `last_activity` is an hour
    /// in the past, snapshot it, and assert the wire carries THAT instant as
    /// epoch milliseconds rather than anything resembling `now` — the honesty
    /// property that separates `last_activity` from the rejected session
    /// duration. Then serialize a snapshot with no activity time and confirm
    /// the key is absent from the JSON entirely, and decode an older peer's
    /// payload that predates the field and confirm it arrives as `None`
    /// (additive optional — no `PROTOCOL_VERSION` bump).
    #[spec("session/live/013")]
    #[test]
    fn live_013_last_activity_is_event_derived_and_additive() {
        use crate::event::AgentType;
        use crate::state::{SessionSnapshot, SessionState, SessionStatus};
        use std::collections::VecDeque;

        // (a) POPULATED, and populated from the session's OWN recorded instant.
        //
        // This is the check that decided the milestone. `SessionState.started_at`
        // was rejected as a column because the hydration path invents it as
        // `now`, so a duration resets under a restarted daemon and silently
        // lies about long-running work. `last_activity` does not have that
        // defect: `apply_event` sets it from the observed `AgentEvent.timestamp`
        // and only ever advances it, so an agent quiet for an hour snapshots as
        // quiet for an hour. Pinning an hour-old instant is what would fail if
        // anyone ever "helpfully" stamped this at snapshot time.
        let quiet_since = chrono::Utc::now() - chrono::Duration::hours(1);
        let session = SessionState {
            session_id: "sess-745".into(),
            agent_type: AgentType::ClaudeCode,
            cwd: None,
            status: SessionStatus::Idle,
            blocked: None,
            active_tool: None,
            started_at: quiet_since,
            last_activity: quiet_since,
            recent_events: VecDeque::new(),
            tool_count: 0,
            last_user_prompt: None,
            first_prompts: Vec::new(),
            pane_id: Some("pane-745".into()),
            agent_id: Some("agent-745".into()),
            display_name: None,
            shell_synthetic_working: false,
            native_hooks_reported: false,
            last_native_hook_at: None,
            orchestration_orphaned: false,
            subagent_wait: None,
            output_set_status: false,
            pending_question: None,
            pull_request: None,
            pull_request_revision: 0,
            incarnation: Default::default(),
        };
        let snap = session.live_snapshot();
        assert_eq!(
            snap.last_activity_ms,
            Some(quiet_since.timestamp_millis()),
            "the snapshot must carry the session's own last_activity, not a \
             timestamp minted when the snapshot was taken"
        );

        // Round-trips as an exact integer: epoch milliseconds is the wire
        // representation precisely so there is no format to lose anything to.
        let json = serde_json::to_string(&snap).expect("SessionSnapshot serializes");
        let back: SessionSnapshot = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back.last_activity_ms, snap.last_activity_ms);

        // (b) OMITTED when absent. `skip_serializing_if` keeps the key off the
        // wire, so a peer sees absence rather than a null it would have to
        // special-case — and the overview renders nothing at all for it.
        let mut absent = snap.clone();
        absent.last_activity_ms = None;
        let json = serde_json::to_string(&absent).expect("serializes");
        let value: serde_json::Value = serde_json::from_str(&json).expect("is JSON");
        assert!(
            value.get("last_activity_ms").is_none(),
            "an absent activity time must have no key at all; got {json}"
        );

        // (c) FORWARD-COMPATIBLE with an older peer, which is the entire basis
        // of the do-not-bump decision — proven rather than asserted. An older
        // daemon's snapshot payload has no `last_activity_ms` key, and it must
        // decode via `#[serde(default)]` with every other field intact.
        let legacy = r#"{
            "status": "Working",
            "agent_type": "claude_code",
            "tool_count": 7
        }"#;
        let old: SessionSnapshot = serde_json::from_str(legacy)
            .expect("an older peer's snapshot must decode via #[serde(default)]");
        assert!(
            old.last_activity_ms.is_none(),
            "an older peer reports no activity time, which must read as absent"
        );
        assert_eq!(old.status, SessionStatus::Working);
        assert_eq!(old.tool_count, 7);

        // And the other direction: a NEWER peer's payload carrying the key must
        // not disturb the fields an older reader does understand.
        let newer = r#"{
            "status": "Idle",
            "tool_count": 0,
            "last_activity_ms": 1756684800123
        }"#;
        let forward: SessionSnapshot =
            serde_json::from_str(newer).expect("a newer peer's snapshot must decode");
        assert_eq!(forward.last_activity_ms, Some(1_756_684_800_123));
    }

    /// Scenario: Spawn a real agent through the registry, read it back out of
    /// `agent_records()`, and assert the wire carries the instant the daemon
    /// forked that child — bracketed by two `Utc::now()` readings taken either
    /// side of the spawn, so a value minted at snapshot time or copied from a
    /// session would fall outside. Then register an agent the registry did NOT
    /// spawn and confirm its record reports no spawn time at all and omits the
    /// key from the JSON entirely, and decode an older peer's `AgentRecord`
    /// payload that predates the field and confirm it arrives as `None` with
    /// every other field intact (additive optional — no `PROTOCOL_VERSION`
    /// bump).
    #[spec("session/live/014")]
    #[test]
    fn live_014_spawn_time_is_observed_and_additive() {
        use crate::agent_pty::{AgentPtyRegistry, AgentRecord, SpawnOptions};
        use portable_pty::{CommandBuilder, PtySize, PtySystem};

        // Issue #959: this test was killed once by nextest's default 3 x 60s
        // window on `build-macos`, at `time="180.616"`, against 0.194s for the
        // same test on the same runner image in the same run's passing
        // re-attempt — 931x. Where it stalled was unknown at the time, because
        // the test printed nothing and a kill leaves no assertion behind:
        // nextest's JUnit records a timeout as `<failure type="test timeout"/>`
        // with no message of its own, so the artifact said only that 180.6
        // seconds had gone somewhere.
        //
        // These markers are what answered it, and they are why the fix below is
        // one line rather than a guess. nextest stores a FAILED or TIMED-OUT
        // test's stdout and stderr and drops a passing one's
        // (`store-success-output` is at its default of false — see
        // `.config/nextest.toml`), so they cost nothing on the green path and
        // name the last phase entered on the red one, in the JUnit artifact CI
        // uploads per attempt as well as in the terminal. Stressed on a real
        // `macos-latest` runner, 18 of 4500 executions stalled and all 18 named
        // the same phase.
        //
        // One marker per UNBOUNDED wait, which is what each phase below
        // contains — that is also why no `slow-timeout` carve-out would have
        // helped, and `.config/nextest.toml` carries a tombstone saying so.
        // `spawn_agent` blocks inside `Command::spawn` until the forked child
        // clears portable-pty's `pre_exec` hook, with no timeout anywhere on
        // that path: measured directly, a `pre_exec` that sleeps 3000 ms makes
        // the parent's `spawn()` return in 3000.8 ms, and a hook that never
        // returns is never given up on. `shutdown_all` polls `try_wait` in a
        // loop that has no deadline either — which is the one that hung. Keep
        // the markers: they are the only thing that would name a NEW stall
        // site, and neither wait has grown a bound since.
        let started = std::time::Instant::now();
        let phase = |name: &str| {
            eprintln!("live_014 phase: {name} (t+{:?})", started.elapsed());
        };

        // (a) RECORDED, and recorded as an OBSERVATION of our own fork.
        //
        // This is the property that made a duration shippable where the PRD had
        // rejected one. `SessionState.started_at` is event-derived — a session
        // exists only once a hook event has arrived, and the hydration path
        // invents it as `Utc::now()` when `pane_started_at` has no entry — so an
        // agent that has never emitted an event has no start instant at all.
        // A spawn is something the daemon DID, so it needs no signal and no
        // inference. Bracketing the spawn is what would fail if anyone ever
        // "helpfully" stamped this at snapshot time instead.
        phase("spawn_agent");
        let before = chrono::Utc::now().timestamp_millis();
        let registry = Arc::new(AgentPtyRegistry::new());
        let id = registry
            .spawn_agent(SpawnOptions::default())
            .expect("spawn should succeed");
        let after = chrono::Utc::now().timestamp_millis();

        let records = registry.agent_records();
        let rec = records.iter().find(|r| r.id == id).expect("agent missing");
        let spawned_at_ms = rec
            .spawned_at_ms
            .expect("the daemon forked this child, so it must report when");
        assert!(
            (before..=after).contains(&spawned_at_ms),
            "the spawn instant must lie inside the spawn call itself \
             ({before} ..= {after}), got {spawned_at_ms}"
        );

        // And it does not MOVE. The bracket above already rules out a value
        // minted at snapshot time, but only to the resolution of a millisecond
        // on a fast machine; reading the same record again a few milliseconds
        // later settles it outright — a `Utc::now()` anywhere on the read path
        // reports a different number here, whatever the clock's granularity.
        std::thread::sleep(Duration::from_millis(5));
        let again = registry.agent_records();
        let again = again.iter().find(|r| r.id == id).expect("agent missing");
        assert_eq!(
            again.spawned_at_ms,
            Some(spawned_at_ms),
            "the spawn instant is recorded once and read back, never recomputed"
        );

        // Round-trips as an exact integer: epoch milliseconds is the wire
        // representation precisely so there is no format to lose anything to.
        let json = serde_json::to_string(rec).expect("AgentRecord serializes");
        let back: AgentRecord = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back.spawned_at_ms, Some(spawned_at_ms));
        phase("shutdown_all (spawned agent)");
        registry.shutdown_all();

        // (b) ABSENT when this registry did not do the spawning, and omitted
        // from the wire entirely rather than sent as a null. There is no
        // `Utc::now()` fallback anywhere on this path — an invented value is
        // exactly the failure the PRD's original duration rejection was about.
        phase("openpty + spawn_command (adopted child)");
        let adopted = Arc::new(AgentPtyRegistry::new());
        let pair = portable_pty::NativePtySystem::default()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("openpty");
        let child = pair
            .slave
            .spawn_command(CommandBuilder::new("sleep"))
            .expect("spawn a child the registry did not fork");
        // Issue #959: drop BOTH ends of this PTY the moment the child owns its
        // own copies, and do it here rather than at the end of the test.
        //
        // This is what the production spawn path does — `agent_pty::spawn`
        // drops the slave as soon as `spawn_command` returns, and `spawn_agent`
        // starts a `pump_reader` thread that drains the master for the agent's
        // whole life. Nothing needs either handle here: `insert_test_agent`
        // opens a PTY of its OWN for the synthetic `RunningAgent`, so this pair
        // exists only to give the child a terminal to be born on.
        //
        // Holding them and reading neither is what wedged this test. The child
        // is a bare `sleep`, which writes a usage line to this slave and exits;
        // on macOS it then got stuck in the kernel's exit path (`ps` state
        // `?<Es`, "trying to exit") often enough to matter, and
        // `shutdown_all` -> `force_kill_and_reap_all` polls `try_wait` in a loop
        // with no deadline, so the test sat there until nextest killed it at
        // 180 seconds. It was NOT slow and it was NOT the spawn: measured on
        // `macos-latest`, 18 of 4500 executions stalled, every one of them in
        // this phase and with the child in that state, against 0 of 4500 on
        // `ubuntu-latest`. With this `drop`, the same 4500-execution stress on
        // the same runner type stalled 0 times.
        //
        // The shape needs four things at once, isolated on `macos-latest` by
        // varying one at a time: the child WRITES to the PTY, NOBODY drains it,
        // BOTH ends are still open, and the child is EXITING of its own accord
        // when the kill lands. A standalone reproduction of all four stalls 40
        // of 40 times; swap the child for `/usr/bin/true`, drop either end, add
        // a draining thread, or use a `sleep 300` that is still running when
        // killed, and each is 0 of 800. The last of those is also why the real
        // test stalled on only 0.4% of executions: the markers above put ~1.3 ms
        // between this spawn and the kill, so the SIGKILL usually wins the race
        // and the child never reaches the exit path it gets stuck in.
        // `.config/nextest.toml`'s #959 tombstone has the table.
        drop(pair);
        let adopted_id = adopted.insert_test_agent(child);
        let adopted_records = adopted.agent_records();
        let adopted_rec = adopted_records
            .iter()
            .find(|r| r.id == adopted_id)
            .expect("adopted agent missing");
        assert!(
            adopted_rec.spawned_at_ms.is_none(),
            "a child this registry did not fork has no spawn time to report"
        );
        let json = serde_json::to_string(adopted_rec).expect("serializes");
        let value: serde_json::Value = serde_json::from_str(&json).expect("is JSON");
        assert!(
            value.get("spawned_at_ms").is_none(),
            "an absent spawn time must have no key at all; got {json}"
        );
        phase("shutdown_all (adopted agent)");
        adopted.shutdown_all();

        // (c) FORWARD-COMPATIBLE with an older peer, which is the entire basis
        // of the do-not-bump decision — proven rather than asserted. An older
        // daemon's `AgentRecord` has no `spawned_at_ms` key, and it must decode
        // via `#[serde(default)]` with every other field intact.
        let legacy = r#"{
            "id": "3",
            "pane_id_env": "pane-3",
            "display_name": "coder"
        }"#;
        let old: AgentRecord = serde_json::from_str(legacy)
            .expect("an older peer's record must decode via #[serde(default)]");
        assert!(
            old.spawned_at_ms.is_none(),
            "an older peer reports no spawn time, which must read as absent"
        );
        assert_eq!(old.id, "3");
        assert_eq!(old.pane_id_env.as_deref(), Some("pane-3"));
        assert_eq!(old.display_name.as_deref(), Some("coder"));

        // And the other direction: a NEWER peer's payload carrying the key must
        // not disturb the fields an older reader does understand.
        let newer = r#"{
            "id": "4",
            "pane_id_env": "pane-4",
            "spawned_at_ms": 1756684800123
        }"#;
        let forward: AgentRecord =
            serde_json::from_str(newer).expect("a newer peer's record must decode");
        assert_eq!(forward.spawned_at_ms, Some(1_756_684_800_123));
        assert_eq!(forward.pane_id_env.as_deref(), Some("pane-4"));
        phase("done");
    }

    /// Issue #856: `AgentRecord.cli_name` is additive and optional in BOTH
    /// directions, which is the whole basis of the no-`PROTOCOL_VERSION`-bump
    /// decision — proven rather than asserted, the way `spawned_at_ms` above is.
    ///
    /// The absent case is not a formality here. Absence is the ONLY signal the
    /// desktop has that the daemon named no binary, and the disposition it must
    /// take is to render nothing: if the key were emitted as `null` or as an
    /// empty string, a client would have to special-case a value the daemon can
    /// also legitimately send.
    #[test]
    fn cli_name_is_additive_and_optional_in_both_directions() {
        let mut rec = AgentRecord {
            id: "3".into(),
            pane_id_env: Some("pane-3".into()),
            display_name: None,
            cwd: None,
            tab_membership: None,
            agent_type: Some(AgentType::ClaudeCode),
            rows: 0,
            cols: 0,
            live: None,
            spawned_at_ms: None,
            cli_name: Some("claude".into()),
            prompt_keys: None,
            crashed: None,
            orchestrator_context_path: None,
            authoring_kind: None,
            inbox: None,
            input_held: None,
            input_discarded: None,
            project_config_exists: None,
            restore_warning: None,
        };
        let value: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&rec).expect("serializes"))
                .expect("is JSON");
        assert_eq!(value["cli_name"], "claude");

        // Absent means NO KEY — not `null`, not `""`.
        rec.cli_name = None;
        let json = serde_json::to_string(&rec).expect("serializes");
        let value: serde_json::Value = serde_json::from_str(&json).expect("is JSON");
        assert!(
            value.get("cli_name").is_none(),
            "an unnamed binary must have no key at all; got {json}"
        );

        // An OLDER peer's record has no key, and must decode via
        // `#[serde(default)]` with every other field intact.
        let legacy = r#"{"id": "5", "pane_id_env": "pane-5", "display_name": "coder"}"#;
        let old: AgentRecord = serde_json::from_str(legacy)
            .expect("an older peer's record must decode via #[serde(default)]");
        assert!(old.cli_name.is_none());
        assert_eq!(old.display_name.as_deref(), Some("coder"));

        // And a NEWER peer's key must not disturb what an older reader does
        // understand.
        let newer = r#"{"id": "6", "pane_id_env": "pane-6", "cli_name": "claude-next"}"#;
        let forward: AgentRecord =
            serde_json::from_str(newer).expect("a newer peer's record must decode");
        assert_eq!(forward.cli_name.as_deref(), Some("claude-next"));
        assert_eq!(forward.pane_id_env.as_deref(), Some("pane-6"));
    }

    /// PRD #1541: `AgentRecord.prompt_keys` is additive and optional in both
    /// directions — the basis of the no-`PROTOCOL_VERSION`-bump decision, proven
    /// the way `cli_name` above is. Absent means NO KEY on the wire, and an
    /// older peer's record without it decodes to `None`, which a client reads as
    /// "this deck sent no keys" and refuses on.
    #[test]
    fn prompt_keys_are_additive_and_optional_in_both_directions() {
        let keys = crate::agent_registry::spec(&AgentType::OpenCode)
            .prompt_keys
            .clone()
            .expect("OpenCode carries prompt keys");
        let mut rec: AgentRecord =
            serde_json::from_str(r#"{"id": "3", "pane_id_env": "pane-3"}"#).expect("decodes");
        rec.prompt_keys = Some(keys.clone());
        let json = serde_json::to_string(&rec).expect("serializes");
        let back: AgentRecord = serde_json::from_str(&json).expect("round-trips");
        assert_eq!(back.prompt_keys, Some(keys));
        let value: serde_json::Value = serde_json::from_str(&json).expect("is JSON");
        assert_eq!(value["prompt_keys"]["interrupt"][0]["pause_after_ms"], 300);

        rec.prompt_keys = None;
        let json = serde_json::to_string(&rec).expect("serializes");
        let value: serde_json::Value = serde_json::from_str(&json).expect("is JSON");
        assert!(
            value.get("prompt_keys").is_none(),
            "no keys must mean no key at all; got {json}"
        );

        let legacy = r#"{"id": "5", "pane_id_env": "pane-5", "cli_name": "claude"}"#;
        let old: AgentRecord = serde_json::from_str(legacy)
            .expect("an older peer's record must decode via #[serde(default)]");
        assert!(old.prompt_keys.is_none());
        assert_eq!(old.cli_name.as_deref(), Some("claude"));
    }

    /// Issue #887: `AttachResponse.schedule_revision` is additive and optional
    /// in both directions, which is why it costs no `PROTOCOL_VERSION` bump.
    ///
    /// `Some(0)` and `None` are deliberately distinct and both must survive the
    /// round trip: 0 is the revision every daemon starts at, so a client that
    /// defaulted absence to 0 could not tell "no schedule has ever been
    /// registered here" from "this daemon does not answer the question" — and
    /// the second must leave the picker's behaviour exactly as it was.
    #[test]
    fn schedule_revision_is_additive_and_optional_in_both_directions() {
        let mut resp = AttachResponse::agent_records(Vec::new());
        resp.schedule_revision = Some(0);
        let json = serde_json::to_string(&resp).expect("serializes");
        let value: serde_json::Value = serde_json::from_str(&json).expect("is JSON");
        assert_eq!(value["schedule_revision"], 0);

        resp.schedule_revision = None;
        let json = serde_json::to_string(&resp).expect("serializes");
        let value: serde_json::Value = serde_json::from_str(&json).expect("is JSON");
        assert!(
            value.get("schedule_revision").is_none(),
            "a daemon that reports no revision must send no key; got {json}"
        );

        // An older daemon's reply omits it entirely and must still decode.
        let legacy = r#"{"ok": true, "agents": ["1"]}"#;
        let old: AttachResponse = serde_json::from_str(legacy)
            .expect("an older daemon's reply must decode via #[serde(default)]");
        assert!(old.schedule_revision.is_none());
        assert_eq!(old.agents.as_deref(), Some(&["1".to_string()][..]));

        // And a newer daemon's key must not disturb the rest of the reply.
        let newer = r#"{"ok": true, "agents": ["1"], "schedule_revision": 7}"#;
        let forward: AttachResponse =
            serde_json::from_str(newer).expect("a newer daemon's reply must decode");
        assert_eq!(forward.schedule_revision, Some(7));
        assert!(forward.ok);
    }

    /// Scenario: A newer daemon advertises an `AgentRecord` whose `live.status`
    /// is a `SessionStatus` string this (older) build does not know
    /// (`"Hibernating"`). Because `live` is a present field, an unknown status
    /// must NOT fail the whole `AgentRecord` deserialization:
    /// `serde_json::from_str::<AgentRecord>` must return `Ok` and the record
    /// must survive with its `id` / `pane_id_env` intact and usable. Pairs with
    /// session/live/001 (older-shape -> `live == None` back-compat); this pins
    /// newer-shape forward-compat. Mechanism-agnostic: it does NOT pin whether
    /// the fix maps the unknown status to a catch-all variant (so `live` stays
    /// `Some`) or drops `live` to `None` — only that the parse succeeds and the
    /// record is retained.
    #[spec("session/live/009")]
    #[test]
    fn live_009_unknown_session_status_does_not_fail_agent_record_parse() {
        // A newer daemon adds a future SessionStatus variant; this older TUI has
        // no matching enum arm. `live` is a PRESENT field, so a strict enum
        // decode would fail the ENTIRE AgentRecord parse rather than degrading.
        let payload = r#"{
            "id": "fwd-compat-9",
            "pane_id_env": "pane-fwd-9",
            "live": {
                "status": "Hibernating",
                "tool_count": 0
            }
        }"#;

        let parsed = serde_json::from_str::<AgentRecord>(payload);
        assert!(
            parsed.is_ok(),
            "an unknown SessionStatus string must degrade gracefully, not fail \
             the whole AgentRecord parse (forward-compat); got {:?}",
            parsed.as_ref().err()
        );

        // The agent record itself must survive and stay usable — regardless of
        // whether the fix keeps `live = Some(<catch-all>)` or drops it to `None`.
        let rec = parsed.expect("unknown SessionStatus must parse Ok");
        assert_eq!(
            rec.id, "fwd-compat-9",
            "the AgentRecord must be retained through the unknown-status parse"
        );
        assert_eq!(rec.pane_id_env.as_deref(), Some("pane-fwd-9"));
    }

    #[test]
    fn set_agent_label_serde_round_trip() {
        let req = AttachRequest::SetAgentLabel {
            id: "7".into(),
            display_name: Some("coder".into()),
            cwd: Some("/tmp/work".into()),
        };
        let json = serde_json::to_string(&req).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["op"], "set-agent-label");
        assert_eq!(v["id"], "7");
        assert_eq!(v["display_name"], "coder");
        assert_eq!(v["cwd"], "/tmp/work");
        let back: AttachRequest = serde_json::from_str(&json).unwrap();
        match back {
            AttachRequest::SetAgentLabel {
                id,
                display_name,
                cwd,
            } => {
                assert_eq!(id, "7");
                assert_eq!(display_name.as_deref(), Some("coder"));
                assert_eq!(cwd.as_deref(), Some("/tmp/work"));
            }
            _ => panic!("wrong variant"),
        }
    }

    /// PRD #882 — the new fields are ADDITIVE: a request from a client that
    /// predates the policy still decodes, and a request that carries them does
    /// not change the op name or the shape of what was already there.
    ///
    /// This is the compatibility contract the whole containment argument rests
    /// on, so it is pinned rather than assumed.
    #[test]
    fn attach_stream_and_resize_accept_the_pre_882_wire_shape() {
        // Pre-#882 attach: no viewport at all.
        let legacy: AttachRequest =
            serde_json::from_str(r#"{"op":"attach-stream","id":"a1"}"#).expect("legacy decodes");
        match legacy {
            AttachRequest::AttachStream {
                id,
                rows,
                cols,
                geometry_updates,
                client_id,
            } => {
                assert_eq!(id, "a1");
                assert_eq!(
                    client_id, None,
                    "an attach from a client predating PRD #1105 carries no identity, and its \
                     viewer takes part in sizing only through the per-axis-minimum fallback"
                );
                assert_eq!(
                    (rows, cols),
                    (None, None),
                    "an attach with no viewport must register no constraint — a guessed one \
                     would shrink the agent for every other client"
                );
                assert!(
                    !geometry_updates,
                    "a client predating #882 cannot opt in, and this default is the \
                     compatibility gate: it is what stops the daemon pushing that client a \
                     KIND_GEOMETRY frame, which `next_output` would read as end-of-stream \
                     and tear its pane down for"
                );
            }
            other => panic!("expected AttachStream, got {other:?}"),
        }

        // Pre-#882 resize: no viewer token.
        let legacy: AttachRequest =
            serde_json::from_str(r#"{"op":"resize","id":"a1","rows":40,"cols":120}"#)
                .expect("legacy decodes");
        match legacy {
            AttachRequest::Resize {
                id,
                rows,
                cols,
                viewer,
            } => {
                assert_eq!((id.as_str(), rows, cols), ("a1", 40, 120));
                assert_eq!(viewer, None, "no token means the unattributed path");
            }
            other => panic!("expected Resize, got {other:?}"),
        }

        // And a #882 client's own requests keep the same op names, with the new
        // fields present only when they carry a value.
        let json = serde_json::to_value(AttachRequest::AttachStream {
            id: "a1".into(),
            rows: None,
            cols: None,
            geometry_updates: false,
            client_id: None,
        })
        .unwrap();
        assert_eq!(json["op"], "attach-stream");
        assert!(
            json.get("rows").is_none()
                && json.get("cols").is_none()
                && json.get("geometry_updates").is_none()
                && json.get("client_id").is_none(),
            "a non-participating attach must not appear on the wire at all, so a daemon \
             predating #882 sees byte-for-byte what it saw before"
        );

        let json = serde_json::to_value(AttachRequest::AttachStream {
            id: "a1".into(),
            rows: Some(30),
            cols: Some(100),
            geometry_updates: false,
            client_id: None,
        })
        .unwrap();
        assert_eq!(json["rows"], 30);
        assert_eq!(json["cols"], 100);
    }

    /// PRD #882 — the mechanism the whole cross-version story rests on: this
    /// enum does **not** set `deny_unknown_fields`, so a peer decodes a request
    /// carrying fields it has never heard of and ignores them.
    ///
    /// That is what makes a NEW client safe against an OLD daemon. The daemon
    /// drops the `viewport` on the attach and the `viewer` on the resize, answers
    /// with neither a token nor an applied geometry, and the client falls back to
    /// its own request — which is correct, because a daemon with no policy has
    /// nothing to disagree with it about. Asserted rather than assumed, because
    /// adding `deny_unknown_fields` to this enum later would turn every such
    /// request into a hard protocol error and the failure would surface only
    /// against a version nobody tests against day to day.
    #[test]
    fn unknown_fields_are_ignored_so_a_newer_client_degrades_against_an_older_daemon() {
        let req: AttachRequest = serde_json::from_str(
            r#"{"op":"resize","id":"a1","rows":40,"cols":120,"viewer":"v7","fieldFromTheFuture":true}"#,
        )
        .expect("a request carrying unknown fields must still decode");
        match req {
            AttachRequest::Resize { id, rows, cols, .. } => {
                assert_eq!((id.as_str(), rows, cols), ("a1", 40, 120));
            }
            other => panic!("expected Resize, got {other:?}"),
        }

        let req: AttachRequest = serde_json::from_str(
            r#"{"op":"attach-stream","id":"a1","rows":30,"cols":100,"fieldFromTheFuture":true}"#,
        )
        .expect("an attach carrying unknown fields must still decode");
        assert!(matches!(req, AttachRequest::AttachStream { .. }));

        let resp: AttachResponse = serde_json::from_str(r#"{"ok":true,"fieldFromTheFuture":true}"#)
            .expect("a response carrying unknown fields must still decode");
        assert!(resp.ok);
    }

    /// Issue #1958 (U1): `keep_worktree` is omitted from the wire when
    /// `false`, so a plain stop or close is byte-for-byte what an older daemon
    /// already reads, and a request without it decodes as `false`.
    #[test]
    fn keep_worktree_is_omitted_when_false_and_defaults_to_false() {
        let plain = serde_json::to_value(AttachRequest::StopAgent {
            id: "a1".into(),
            keep_worktree: false,
        })
        .unwrap();
        assert_eq!(plain, serde_json::json!({"op": "stop-agent", "id": "a1"}));
        let keep = serde_json::to_value(AttachRequest::StopAgent {
            id: "a1".into(),
            keep_worktree: true,
        })
        .unwrap();
        assert_eq!(
            keep,
            serde_json::json!({"op": "stop-agent", "id": "a1", "keep_worktree": true})
        );
        let old: AttachRequest = serde_json::from_str(r#"{"op":"stop-agent","id":"a1"}"#).unwrap();
        assert!(matches!(
            old,
            AttachRequest::StopAgent {
                keep_worktree: false,
                ..
            }
        ));

        let close = |keep_worktree| {
            serde_json::to_value(AttachRequest::CloseAgents {
                selector: CloseSelector::AllUnits,
                caller: None,
                force: false,
                dry_run: true,
                keep_worktree,
            })
            .unwrap()
        };
        assert!(close(false).get("keep_worktree").is_none());
        assert_eq!(close(true)["keep_worktree"], true);
        let decoded: AttachRequest = serde_json::from_value(close(false)).unwrap();
        assert!(matches!(
            decoded,
            AttachRequest::CloseAgents {
                keep_worktree: false,
                ..
            }
        ));
        let decoded: AttachRequest = serde_json::from_value(close(true)).unwrap();
        assert!(matches!(
            decoded,
            AttachRequest::CloseAgents {
                keep_worktree: true,
                ..
            }
        ));
    }

    /// Issue #1958 (U1): the reporting half — the new verdict's wire name
    /// (and that an unknown one still decodes, which is how an older CLI reads
    /// it), `on_request` omitted when `false` and defaulted when absent, and
    /// the preview's `dispatched_worktree` omitted when `None`.
    #[test]
    fn keep_on_request_reporting_is_additive_on_the_wire() {
        assert_eq!(
            serde_json::to_value(WorktreeVerdictKind::KeptOnRequest).unwrap(),
            serde_json::json!("kept-on-request")
        );
        assert_eq!(
            serde_json::from_str::<WorktreeVerdictKind>(r#""kept-on-request""#).unwrap(),
            WorktreeVerdictKind::KeptOnRequest
        );
        assert_eq!(
            serde_json::from_str::<WorktreeVerdictKind>(r#""kept-for-a-reason-from-the-future""#)
                .unwrap(),
            WorktreeVerdictKind::Unknown
        );

        let measured = KeptWorktree {
            path: "/w".into(),
            confirmed_dirty: true,
            on_request: false,
            nested_worktrees: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(&measured).unwrap(),
            serde_json::json!({"path": "/w", "confirmed_dirty": true})
        );
        let requested = KeptWorktree::on_request(std::path::Path::new("/w"));
        assert_eq!(
            serde_json::to_value(&requested).unwrap(),
            serde_json::json!({"path": "/w", "confirmed_dirty": false, "on_request": true})
        );
        let old: KeptWorktree =
            serde_json::from_str(r#"{"path":"/w","confirmed_dirty":true}"#).unwrap();
        assert_eq!(old, measured);

        let resp = serde_json::to_value(AttachResponse::ok()).unwrap();
        assert!(resp.get("dispatched_worktree").is_none(), "{resp}");
        let resp = AttachResponse {
            dispatched_worktree: Some("/w".into()),
            ..AttachResponse::ok()
        };
        let round: AttachResponse =
            serde_json::from_value(serde_json::to_value(&resp).unwrap()).unwrap();
        assert_eq!(round.dispatched_worktree.as_deref(), Some("/w"));
        let old: AttachResponse = serde_json::from_str(r#"{"ok":true}"#).unwrap();
        assert_eq!(old.dispatched_worktree, None);
    }

    /// Issue #1958 (U1): the keep is advertised on every platform, since
    /// neither handler's keep path is `#[cfg]`-gated, under the name clients
    /// check.
    #[test]
    fn keep_worktree_is_advertised() {
        assert_eq!(CAP_KEEP_WORKTREE, "keep-worktree");
        assert!(DAEMON_CAPABILITIES.contains(&CAP_KEEP_WORKTREE));
    }

    /// PRD #882 — an `AttachResponse` from a daemon that predates the policy
    /// decodes with no viewer and no applied geometry, which is what tells a new
    /// client to fall back to its own request.
    #[test]
    fn attach_response_without_882_fields_decodes_as_no_policy() {
        let resp: AttachResponse = serde_json::from_str(r#"{"ok":true}"#).expect("decodes");
        assert!(resp.ok);
        assert_eq!(resp.viewer, None);
        assert_eq!((resp.applied_rows, resp.applied_cols), (None, None));
    }

    /// PRD #1105 — the focus claim's wire shape, pinned because the tester's
    /// contract names it: `{"op":"focus-gained","client_id":…}`, with the `op`
    /// spelled exactly as the capability that gates it.
    #[test]
    fn focus_gained_serializes_as_its_capability_with_a_required_client_id() {
        let json = serde_json::to_value(AttachRequest::FocusGained {
            client_id: "c-0123".into(),
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"op": "focus-gained", "client_id": "c-0123"}),
            "the focus claim carries exactly its op and the claiming client's id"
        );
        assert_eq!(
            json["op"], CAP_FOCUS_GAINED,
            "the capability string is the op name, per PRD #819's convention — two spellings \
             could drift and a client would then withhold a verb the daemon answers"
        );

        let decoded: AttachRequest =
            serde_json::from_str(r#"{"op":"focus-gained","client_id":"c-0123"}"#)
                .expect("the claim decodes");
        assert!(
            matches!(decoded, AttachRequest::FocusGained { client_id } if client_id == "c-0123")
        );

        serde_json::from_str::<AttachRequest>(r#"{"op":"focus-gained"}"#).expect_err(
            "a focus claim with no identity names nothing, so it must not decode into a claim",
        );
    }

    /// PRD #1105 — a daemon at this build advertises `focus-gained` on its
    /// `Hello` reply, on every platform. A client withholds the claim without
    /// it, so dropping the string from the list would silently turn focus-driven
    /// sizing off for every client of this daemon.
    #[test]
    fn hello_advertises_focus_gained() {
        assert!(
            DAEMON_CAPABILITIES.contains(&CAP_FOCUS_GAINED),
            "`focus-gained` must be in this platform's advertised set"
        );
        let hello = AttachResponse::hello(PROTOCOL_VERSION).with_capabilities();
        assert!(
            hello
                .capabilities
                .as_ref()
                .is_some_and(|caps| caps.iter().any(|cap| cap == CAP_FOCUS_GAINED)),
            "the live `Hello` reply must name `focus-gained`: {:?}",
            hello.capabilities
        );
    }

    /// PRD #1105 — `client_id` on `attach-stream` is an additive key: present
    /// when a client names itself, absent (not `null`) when it does not, and
    /// decoded back to the same value.
    #[test]
    fn attach_stream_carries_client_id_as_an_optional_key() {
        let json = serde_json::to_value(AttachRequest::AttachStream {
            id: "a1".into(),
            rows: Some(13),
            cols: Some(46),
            geometry_updates: true,
            client_id: Some("c-desktop".into()),
        })
        .unwrap();
        assert_eq!(json["op"], "attach-stream");
        assert_eq!(json["client_id"], "c-desktop");

        let decoded: AttachRequest = serde_json::from_str(
            r#"{"op":"attach-stream","id":"a1","rows":13,"cols":46,"geometry_updates":true,"client_id":"c-desktop"}"#,
        )
        .expect("an attach naming its client decodes");
        match decoded {
            AttachRequest::AttachStream { client_id, .. } => {
                assert_eq!(client_id.as_deref(), Some("c-desktop"));
            }
            other => panic!("expected AttachStream, got {other:?}"),
        }
    }

    /// PRD #1105 — the client-id grammar: 1 to `MAX_CLIENT_ID_LEN` bytes of
    /// ASCII letters, digits, `-` and `_`, and nothing that would need escaping
    /// where the daemon stores or logs it. The generated form must sit inside it.
    #[test]
    fn client_id_validation_accepts_the_generated_form_and_bounds_everything_else() {
        let generated = crate::daemon_client::generate_client_id();
        assert!(
            is_valid_client_id(&generated),
            "the id this crate generates must be one this daemon accepts: {generated:?}"
        );
        assert_eq!(
            generated.len(),
            34,
            "`c-` plus 32 hex digits: {generated:?}"
        );
        assert_ne!(
            generated,
            crate::daemon_client::generate_client_id(),
            "two generated ids must differ, or two clients would share one identity"
        );

        assert!(is_valid_client_id("c-A_z9"));
        assert!(is_valid_client_id(&"a".repeat(MAX_CLIENT_ID_LEN)));
        for bad in [
            String::new(),
            "a".repeat(MAX_CLIENT_ID_LEN + 1),
            "c 1".into(),
            "c\n1".into(),
            "c/1".into(),
            "c.1".into(),
            "c-ü".into(),
            "\u{1b}[31m".into(),
        ] {
            assert!(!is_valid_client_id(&bad), "{bad:?} must be refused");
        }
    }

    /// PRD #882 — `KIND_GEOMETRY` payloads decode, and a malformed one is
    /// dropped rather than half-read.
    ///
    /// The value decides how every subsequent byte is interpreted, so guessing
    /// at a partial frame would mis-parse the agent's screen — the exact failure
    /// PRD #104 exists to prevent. Ignoring it leaves the previous, known-good
    /// geometry in place until the next push.
    #[test]
    fn geometry_frames_decode_or_are_dropped_whole() {
        assert_eq!(
            parse_geometry_frame(br#"{"rows":30,"cols":100}"#),
            Some((30, 100))
        );
        for bad in [
            &br#"{"rows":30}"#[..],
            &br#"{"cols":100}"#[..],
            &br#"{"rows":-1,"cols":100}"#[..],
            &br#"{"rows":70000,"cols":100}"#[..],
            &br#"not json at all"#[..],
            &b""[..],
        ] {
            assert_eq!(
                parse_geometry_frame(bad),
                None,
                "a geometry frame that does not fully decode must be dropped, not guessed at"
            );
        }
    }

    #[test]
    fn resize_request_serde_round_trip() {
        // Wire shape must be `op = "resize"` (kebab-case) so existing
        // dispatcher matches the same way as start-agent / stop-agent.
        let req = AttachRequest::Resize {
            id: "agent-7".into(),
            rows: 50,
            cols: 200,
            viewer: None,
        };
        let json = serde_json::to_string(&req).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["op"], "resize");
        assert_eq!(v["id"], "agent-7");
        assert_eq!(v["rows"], 50);
        assert_eq!(v["cols"], 200);

        let back: AttachRequest = serde_json::from_str(&json).unwrap();
        match back {
            AttachRequest::Resize { id, rows, cols, .. } => {
                assert_eq!(id, "agent-7");
                assert_eq!(rows, 50);
                assert_eq!(cols, 200);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn subscribe_events_request_serde_round_trip() {
        // PRD #76 M2.17: SubscribeEvents has no payload fields, so the
        // wire shape is just `{"op": "subscribe-events"}`. Older daemons
        // would respond with `expected REQ frame, got kind 0x...` —
        // adding the variant doesn't break the existing dispatch.
        let req = AttachRequest::SubscribeEvents { agent_cards: false };
        let json = serde_json::to_string(&req).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["op"], "subscribe-events");
        let back: AttachRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            back,
            AttachRequest::SubscribeEvents { agent_cards: false }
        ));
    }

    #[tokio::test]
    async fn kind_event_frame_round_trip() {
        // The KIND_EVENT payload is a JSON-encoded BroadcastMsg.
        // PRD #93 round-5: only the Event variant rides this channel
        // now — Delegate / WorkDone are dispatched directly into PTYs
        // by the daemon. Pin the on-wire shape so a future rename of
        // the enum tag or the variant name trips the build instead of
        // silently breaking remote-mode TUIs.
        use crate::event::{AgentEvent, AgentType, BroadcastMsg, EventType};
        use chrono::Utc;
        use std::collections::HashMap;

        let event = AgentEvent {
            session_id: "sess-1".into(),
            agent_type: AgentType::ClaudeCode,
            event_type: EventType::ToolStart,
            tool_name: Some("Read".into()),
            tool_detail: Some("src/main.rs".into()),
            cwd: Some("/work".into()),
            timestamp: Utc::now(),
            user_prompt: Some("fix the login bug".into()),
            metadata: HashMap::new(),
            pane_id: Some("7".into()),
            agent_id: None,
            agent_version: None,
            schema_version: None,
            live_target: None,
            background: None,
            background_revision: None,
        };
        let payload = serde_json::to_vec(&BroadcastMsg::Event(event)).unwrap();

        // Pin the on-wire JSON shape. A self-symmetric round-trip
        // would pass even if someone renamed `#[serde(tag = "kind")]`
        // to `tag = "type"` or renamed the `Event` variant rename
        // from `"event"`. Spell the contract out so a future
        // structural rename trips the test.
        //
        // The TUI's `apply_event` reads `tool_detail`, `cwd`,
        // `timestamp`, and `user_prompt` in addition to the discriminator
        // fields, so pin those too — a self-symmetric round-trip would
        // otherwise hide a rename or omission that breaks the remote UI.
        let wire: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(wire["kind"], "event");
        assert_eq!(wire["session_id"], "sess-1");
        assert_eq!(wire["agent_type"], "claude_code");
        assert_eq!(wire["event_type"], "tool_start");
        assert_eq!(wire["tool_name"], "Read");
        assert_eq!(wire["tool_detail"], "src/main.rs");
        assert_eq!(wire["cwd"], "/work");
        assert!(wire["timestamp"].is_string());
        assert_eq!(wire["user_prompt"], "fix the login bug");
        assert_eq!(wire["pane_id"], "7");

        let mut buf: Vec<u8> = Vec::new();
        write_frame(&mut buf, KIND_EVENT, &payload).await.unwrap();
        let mut cursor = std::io::Cursor::new(buf);
        let (kind, body) = read_frame(&mut cursor).await.unwrap().unwrap();
        assert_eq!(kind, KIND_EVENT);
        let back: BroadcastMsg = serde_json::from_slice(&body).unwrap();
        let BroadcastMsg::Event(e) = back else {
            panic!("expected a BroadcastMsg::Event");
        };
        assert_eq!(e.session_id, "sess-1");
        assert_eq!(e.event_type, EventType::ToolStart);
        assert_eq!(e.tool_name.as_deref(), Some("Read"));
        assert_eq!(e.pane_id.as_deref(), Some("7"));
    }

    #[test]
    fn response_helpers() {
        let r = AttachResponse::ok();
        assert!(r.ok);
        assert!(r.error.is_none());

        let r = AttachResponse::err("nope");
        assert!(!r.ok);
        assert_eq!(r.error.as_deref(), Some("nope"));

        let r = AttachResponse::agents(vec!["1".into(), "2".into()]);
        assert!(r.ok);
        assert_eq!(
            r.agents.as_deref(),
            Some(&["1".to_string(), "2".to_string()][..])
        );

        let r = AttachResponse::with_id("42".into());
        assert!(r.ok);
        assert_eq!(r.id.as_deref(), Some("42"));
    }

    #[test]
    fn hello_request_serde_round_trip() {
        // PRD #76 M2.21: pin the on-wire JSON shape so a future structural
        // change to the AttachRequest enum trips the test rather than
        // silently breaking the handshake. Mirrors the
        // `kind_event_frame_round_trip` precedent.
        let req = AttachRequest::Hello {
            client_version: PROTOCOL_VERSION,
            client_build_version: Some(env!("DAD_BUILD_ID").to_string()),
            follow_on: false,
        };
        let json = serde_json::to_string(&req).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["op"], "hello");
        assert_eq!(v["client_version"], PROTOCOL_VERSION);
        assert_eq!(v["client_build_version"], env!("DAD_BUILD_ID"));

        let back: AttachRequest = serde_json::from_str(&json).unwrap();
        match back {
            AttachRequest::Hello {
                client_version,
                client_build_version,
                ..
            } => {
                assert_eq!(client_version, PROTOCOL_VERSION);
                assert_eq!(client_build_version.as_deref(), Some(env!("DAD_BUILD_ID")));
            }
            other => panic!("expected Hello, got {other:?}"),
        }
    }

    #[test]
    fn hello_request_omits_client_build_version_when_none() {
        // PRD #103 M1.2: when a (legacy) client doesn't populate
        // `client_build_version`, the wire payload must not carry the
        // field. Older daemons would reject any unknown key as a strictness
        // failure (they don't, but the contract holds anyway).
        let req = AttachRequest::Hello {
            client_version: PROTOCOL_VERSION,
            client_build_version: None,
            follow_on: false,
        };
        let json = serde_json::to_string(&req).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(
            !v.as_object().unwrap().contains_key("client_build_version"),
            "client_build_version=None must be omitted from the wire payload"
        );
    }

    #[test]
    fn hello_request_deserializes_legacy_shape_without_client_build_version() {
        // PRD #103 M1.2: a pre-PRD-103 client emits only `client_version`.
        // The daemon side must accept the payload and decode
        // `client_build_version` as None — `#[serde(default)]` makes this
        // work, but the test pins the wire contract.
        let json = r#"{"op":"hello","client_version":2}"#;
        let req: AttachRequest = serde_json::from_str(json).unwrap();
        match req {
            AttachRequest::Hello {
                client_version,
                client_build_version,
                ..
            } => {
                assert_eq!(client_version, 2);
                assert!(client_build_version.is_none());
            }
            other => panic!("expected Hello, got {other:?}"),
        }
    }

    #[test]
    fn hello_response_serde_round_trip() {
        let resp = AttachResponse::hello(PROTOCOL_VERSION);
        let json = serde_json::to_string(&resp).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["server_version"], PROTOCOL_VERSION);
        // PRD #103 M1.1: hello() must populate `build_version` from the
        // daemon's compiled-in DAD_BUILD_ID so the laptop can detect
        // handler-code skew. The exact value is build-time-derived; we just
        // require it's present and non-empty here.
        let wire_build_version = v["build_version"]
            .as_str()
            .expect("hello() must emit build_version on the wire");
        assert!(
            !wire_build_version.is_empty(),
            "build_version must be non-empty"
        );
        assert_eq!(wire_build_version, env!("DAD_BUILD_ID"));

        let back: AttachResponse = serde_json::from_str(&json).unwrap();
        assert!(back.ok);
        assert_eq!(back.server_version, Some(PROTOCOL_VERSION));
        assert_eq!(back.build_version.as_deref(), Some(env!("DAD_BUILD_ID")));
    }

    /// PRD #1487: `instance_id` is an additive optional field — the plain
    /// `hello()` (what the static `daemon hello` probe prints) leaves it off
    /// the wire, a reply from a daemon predating it decodes as `None`, and the
    /// live handler's `with_instance_id` sets this process's identity.
    /// PRD #1666 S3: `ListInbox` is spelled `list-inbox` with an optional
    /// pane, and `deck_id` / `inbox_messages` are additive on the reply.
    #[test]
    fn list_inbox_and_deck_id_wire_shapes() {
        let all: AttachRequest = serde_json::from_str(r#"{"op":"list-inbox"}"#).unwrap();
        assert!(matches!(
            all,
            AttachRequest::ListInbox {
                pane_id: None,
                bodies: false
            }
        ));
        let one = AttachRequest::ListInbox {
            pane_id: Some("w".to_string()),
            bodies: false,
        };
        assert_eq!(
            serde_json::to_value(&one).unwrap(),
            serde_json::json!({"op":"list-inbox","pane_id":"w"})
        );
        // PRD #1666 S5: `bodies` is additive and left off the wire when false.
        let with_bodies = AttachRequest::ListInbox {
            pane_id: None,
            bodies: true,
        };
        assert_eq!(
            serde_json::to_value(&with_bodies).unwrap(),
            serde_json::json!({"op":"list-inbox","bodies":true})
        );
        let plain = serde_json::to_value(AttachResponse::hello(PROTOCOL_VERSION)).unwrap();
        assert!(!plain.as_object().unwrap().contains_key("deck_id"));
        assert!(!plain.as_object().unwrap().contains_key("inbox_messages"));
        let legacy: AttachResponse =
            serde_json::from_str(r#"{"ok":true,"server_version":11}"#).unwrap();
        assert!(legacy.deck_id.is_none() && legacy.inbox_messages.is_none());
    }

    /// One summary element as an older daemon wrote it, `ack_how` and
    /// `extra` keys spliced in.
    fn frozen_summary(ack_how: &str, extra: &str) -> String {
        format!(
            r#"{{"id":"m-k3xzq2ab-0123456789abcdef","kind":"direct","to":"inbox.k3xzq2ab.p","recipient":{{"pane_id":"p","agent_id":"a"}},"from":{{"type":"deck","reason":"seed"}},"subject":"legacy history","body_trust":"trusted","state":"acknowledged","ack_how":"{ack_how}","deliveries":1,"age_ms":12{extra}}}"#
        )
    }

    /// Every `ack_how` spelling a daemon has written. The first three are the
    /// legacy policy's, which PRD #1666 part 3 (H5) removed: no new daemon
    /// produces them, and every build still reads them.
    const EVERY_ACK_HOW: [(&str, crate::inbox::AckHow); 7] = [
        ("prompt_observed", crate::inbox::AckHow::PromptObserved),
        ("hook_handover", crate::inbox::AckHow::HookHandover),
        ("fetched_by_cli", crate::inbox::AckHow::FetchedByCli),
        ("plugin_confirmed", crate::inbox::AckHow::PluginConfirmed),
        (
            "extension_confirmed",
            crate::inbox::AckHow::ExtensionConfirmed,
        ),
        ("explicit", crate::inbox::AckHow::Explicit),
        ("offer_completed", crate::inbox::AckHow::OfferCompleted),
    ];

    /// Scenario: A 0.47 reader decodes a message summary and an inbox notice this build writes with report provenance set, for every provenance kind. This build decodes a provenance kind, a dispatch phase, an outcome phase, cause, delivery and operation, and a work-done disposition it does not know as `unknown`; a task-scoped work-done whose mode it does not know is refused `unsupported_mode` and changes nothing.
    #[spec("inbox/boundary/074")]
    #[tokio::test]
    async fn boundary_074_report_provenance_crosses_versions() {
        use crate::report_recovery::{
            DispatchPhase, OutcomeCause, OutcomeDelivery, OutcomeOp, OutcomePhase, Producer,
            ReportProvenance,
        };
        // 0.47's readers, field for field (no `deny_unknown_fields`, as 0.47).
        #[allow(dead_code)]
        mod v047 {
            use serde::Deserialize;

            #[derive(Deserialize)]
            #[serde(rename_all = "snake_case")]
            pub enum StateName {
                Queued,
                Fetched,
                Claimed,
                Acknowledged,
                Undeliverable,
            }

            #[derive(Deserialize)]
            pub struct MessageSummary {
                pub id: String,
                pub kind: String,
                pub to: String,
                pub subject: String,
                pub state: StateName,
                pub deliveries: u32,
                pub age_ms: u64,
            }

            #[derive(Deserialize)]
            pub struct InboxNotice {
                pub pane_id: String,
                #[serde(default)]
                pub agent_id: Option<String>,
                pub message_id: String,
                pub subject: String,
                pub from_label: String,
                pub state: StateName,
                #[serde(default)]
                pub returned: bool,
            }
        }
        let producer = Producer {
            pane_id: "w".into(),
            agent_id: "2".into(),
            role: Some("coder".into()),
        };
        let every = [
            ReportProvenance::Task {
                task_id: "m-k3xzq2ab-0123456789abcdef".into(),
                report_id: "r".into(),
                producer: producer.clone(),
            },
            ReportProvenance::Terminal {
                unit_id: "u".into(),
                report_id: "r".into(),
                producer: producer.clone(),
            },
            ReportProvenance::Uncorrelated {
                report_id: "r".into(),
                producer,
            },
            ReportProvenance::DispatchResult {
                unit_id: Some("u".into()),
                phase: DispatchPhase::Ended,
                report_id: None,
            },
        ];
        let base: crate::inbox::MessageSummary =
            serde_json::from_str(&frozen_summary("explicit", "")).unwrap();
        for provenance in every {
            let summary = crate::inbox::MessageSummary {
                provenance: Some(provenance.clone()),
                ..base.clone()
            };
            let written = serde_json::to_string(&summary).unwrap();
            assert!(written.contains("provenance"), "{written}");
            serde_json::from_str::<v047::MessageSummary>(&written)
                .unwrap_or_else(|e| panic!("0.47 reads {written}: {e}"));
            let notice = serde_json::json!({
                "pane_id": "o",
                "agent_id": "1",
                "message_id": "m-k3xzq2ab-0123456789abcdef",
                "subject": "s",
                "from_label": "l",
                "state": "queued",
            });
            let mut notice: crate::event::InboxNotice = serde_json::from_value(notice).unwrap();
            notice.provenance = Some(provenance);
            let written = serde_json::to_string(&notice).unwrap();
            serde_json::from_str::<v047::InboxNotice>(&written)
                .unwrap_or_else(|e| panic!("0.47 reads {written}: {e}"));
        }

        // This build reads what a newer one may add.
        assert_eq!(
            serde_json::from_str::<ReportProvenance>(r#"{"kind":"later"}"#).unwrap(),
            ReportProvenance::Unknown
        );
        assert_eq!(
            serde_json::from_str::<DispatchPhase>(r#""later""#).unwrap(),
            DispatchPhase::Unknown
        );
        assert_eq!(
            serde_json::from_str::<OutcomePhase>(r#""later""#).unwrap(),
            OutcomePhase::Unknown
        );
        assert_eq!(
            serde_json::from_str::<OutcomeCause>(r#""later""#).unwrap(),
            OutcomeCause::Unknown
        );
        assert_eq!(
            serde_json::from_str::<OutcomeDelivery>(r#""later""#).unwrap(),
            OutcomeDelivery::Unknown
        );
        assert_eq!(
            serde_json::from_str::<OutcomeOp>(r#""later""#).unwrap(),
            OutcomeOp::Unknown
        );
        assert_eq!(
            serde_json::from_str::<crate::event::WorkDoneTaskReply>(r#"{"disposition":"later"}"#)
                .unwrap()
                .disposition,
            crate::event::WorkDoneDisposition::Unknown
        );
        let request: crate::event::WorkDoneTaskRequest = serde_json::from_str(
            r#"{"pane_id":"p","mode":{"kind":"later"},"report":"r","timestamp":"2026-01-01T00:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(request.mode, crate::event::WorkDoneMode::Unknown);
        let registry = std::sync::Arc::new(crate::agent_pty::AgentPtyRegistry::new());
        let completion = crate::task_completion::complete(
            &tokio::sync::RwLock::new(crate::state::AppState::default()),
            &registry,
            crate::task_completion::CompletionRequest {
                pane_id: request.pane_id,
                mode: request.mode,
                report: request.report,
            },
            &crate::hook_provenance::Provenance::Unattested,
        )
        .await;
        let crate::task_completion::Completion::Reply(reply) = completion else {
            panic!("an answer");
        };
        assert_eq!(reply.code.as_deref(), Some("unsupported_mode"));
        assert!(registry.inbox().deck_outcome_rows().is_empty());
    }

    /// Scenario: Frozen `ListInbox` answers as older daemons wrote them — one acknowledged message for each of the seven `ack_how` spellings, the three legacy ones together in one list, every state and undeliverable reason, both sender kinds, both trust levels, a minimal and a maximal summary, a body whose text opens like a block — are decoded by this build as an attach response, as a hook `inbox list` answer and as bare summaries; and a frozen copy of 0.47's reader, its nested types and closed enums included, decodes what this build writes as an attach response and as a hook `inbox list` answer: every state, undeliverable reason and `ack_how` spelling, both senders, each recipient shape, every wake, and a summary with every optional field set and one with none.
    #[spec("inbox/boundary/070")]
    #[test]
    fn boundary_070_an_older_daemons_inbox_listing_still_decodes() {
        use crate::inbox::{
            BodyTrust, MessageSummary, Recipient, Sender, StateName, UndeliverableReason,
        };
        for (spelling, how) in EVERY_ACK_HOW {
            let element = frozen_summary(spelling, "");
            let attach: AttachResponse =
                serde_json::from_str(&format!(r#"{{"ok":true,"inbox_messages":[{element}]}}"#))
                    .unwrap_or_else(|e| panic!("{spelling} in an attach answer: {e}"));
            let messages = attach.inbox_messages.expect("inbox_messages is read");
            assert_eq!(messages[0].ack_how, Some(how), "{spelling}");
            let hook: crate::event::InboxListReply =
                serde_json::from_str(&format!(r#"{{"messages":[{element}],"armed":0}}"#))
                    .unwrap_or_else(|e| panic!("{spelling} in a hook listing: {e}"));
            assert_eq!(hook.messages[0].ack_how, Some(how), "{spelling}");
            let bare: MessageSummary = serde_json::from_str(&element).unwrap();
            assert_eq!(bare.ack_how, Some(how), "{spelling}");
        }
        // One legacy value must not make the whole listing unreadable.
        let legacy = ["prompt_observed", "hook_handover", "fetched_by_cli"]
            .map(|spelling| frozen_summary(spelling, ""))
            .join(",");
        let attach: AttachResponse =
            serde_json::from_str(&format!(r#"{{"ok":true,"inbox_messages":[{legacy}]}}"#)).unwrap();
        assert_eq!(attach.inbox_messages.unwrap().len(), 3);
        let hook: crate::event::InboxListReply = serde_json::from_str(&format!(
            r#"{{"messages":[{legacy}],"armed":2,"wake":"native","component":"claude_waiter"}}"#
        ))
        .unwrap();
        assert_eq!((hook.messages.len(), hook.armed), (3, 2));

        // Every state, and every reason a message became undeliverable.
        for (spelling, state) in [
            ("queued", StateName::Queued),
            ("fetched", StateName::Fetched),
            ("claimed", StateName::Claimed),
            ("acknowledged", StateName::Acknowledged),
            ("undeliverable", StateName::Undeliverable),
        ] {
            let element = r#"{"id":"m-k3xzq2ab-0123456789abcdef","kind":"direct","to":"t","recipient":null,"from":{"type":"deck","reason":"r"},"subject":"s","body_trust":"trusted","state":"STATE","deliveries":0,"age_ms":0}"#
                .replace("STATE", spelling);
            let summary: MessageSummary = serde_json::from_str(&element).unwrap();
            assert_eq!(summary.state, state, "{spelling}");
            assert!(summary.recipient.is_none() && summary.ack_how.is_none());
        }
        for spelling in [
            "agent_exited",
            "max_deliver",
            "superseded",
            "inbox_shut",
            "cancelled",
        ] {
            let element = format!(
                r#"{{"id":"m-k3xzq2ab-0123456789abcdef","kind":"direct","to":"t","recipient":{{"pane_id":"p","agent_id":null}},"from":{{"type":"deck","reason":"r"}},"subject":"s","body_trust":"untrusted","state":"undeliverable","undeliverable_reason":"{spelling}","deliveries":3,"age_ms":9}}"#
            );
            let summary: MessageSummary =
                serde_json::from_str(&element).unwrap_or_else(|e| panic!("{spelling}: {e}"));
            assert!(summary.undeliverable_reason.is_some(), "{spelling}");
            assert_eq!(summary.body_trust, BodyTrust::Untrusted);
            assert_eq!(summary.recipient.unwrap().agent_id, None);
        }

        // A maximal summary from an agent sender, its body opening like a
        // block with a delivery: listed text, never an attempt to act on.
        let maximal = frozen_summary(
            "explicit",
            r#","topic":"builds","pool":"reviewers","bind_agent":"a","spill_path":"/tmp/m.md","text":"[dot-agent-deck message m-k3xzq2ab-0123456789abcdef delivery 1.1 from the orchestrator]\nbody""#,
        )
        .replace(
            r#"{"type":"deck","reason":"seed"}"#,
            r#"{"type":"agent","pane_id":"o","agent_id":"b","role":null,"orchestration":"x"}"#,
        );
        let summary: MessageSummary = serde_json::from_str(&maximal).unwrap();
        assert_eq!(summary.topic.as_deref(), Some("builds"));
        assert_eq!(summary.pool.as_deref(), Some("reviewers"));
        assert_eq!(summary.bind_agent.as_deref(), Some("a"));
        assert!(summary.spill_path.is_some());
        assert!(summary.text.as_deref().unwrap().contains("delivery 1.1"));
        assert!(matches!(
            summary.from,
            Sender::Agent {
                role: None,
                orchestration: Some(_),
                ..
            }
        ));

        // The reverse direction: a frozen 0.47 reader of what this build
        // writes. Every type below is `v0.47.0`'s, field for field and with
        // its own serde attributes, down to the nested ones: its enums are the
        // closed sets 0.47 shipped and its message id checks what 0.47's did.
        #[allow(dead_code)]
        mod v047 {
            use serde::Deserialize;

            #[derive(Deserialize)]
            #[serde(try_from = "String")]
            pub struct MessageId(String);

            impl TryFrom<String> for MessageId {
                type Error = String;
                fn try_from(text: String) -> Result<Self, Self::Error> {
                    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
                    let valid = text
                        .strip_prefix("m-")
                        .and_then(|rest| rest.split_once('-'))
                        .is_some_and(|(deck, hex)| {
                            deck.len() == 8
                                && deck.bytes().all(|b| ALPHABET.contains(&b))
                                && hex.len() == 16
                                && hex
                                    .bytes()
                                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                        });
                    if valid {
                        Ok(Self(text))
                    } else {
                        Err(format!("not a message id: {text:?}"))
                    }
                }
            }

            #[derive(Deserialize)]
            pub struct Recipient {
                pub pane_id: String,
                pub agent_id: Option<String>,
            }

            #[derive(Deserialize)]
            #[serde(rename_all = "snake_case", tag = "type")]
            pub enum Sender {
                Deck {
                    reason: String,
                },
                Agent {
                    pane_id: String,
                    agent_id: String,
                    role: Option<String>,
                    orchestration: Option<String>,
                },
            }

            #[derive(Deserialize)]
            #[serde(rename_all = "snake_case")]
            pub enum BodyTrust {
                Trusted,
                Untrusted,
            }

            #[derive(Deserialize)]
            #[serde(rename_all = "snake_case")]
            pub enum StateName {
                Queued,
                Fetched,
                Claimed,
                Acknowledged,
                Undeliverable,
            }

            #[derive(Deserialize)]
            #[serde(rename_all = "snake_case")]
            pub enum UndeliverableReason {
                AgentExited,
                MaxDeliver,
                Superseded,
                InboxShut,
                Cancelled,
            }

            #[derive(Deserialize)]
            #[serde(rename_all = "snake_case")]
            pub enum AckHow {
                PromptObserved,
                PluginConfirmed,
                ExtensionConfirmed,
                HookHandover,
                FetchedByCli,
                Explicit,
                OfferCompleted,
            }

            #[derive(Deserialize)]
            pub struct MessageSummary {
                pub id: MessageId,
                pub kind: String,
                #[serde(default)]
                pub topic: Option<String>,
                #[serde(default)]
                pub pool: Option<String>,
                pub to: String,
                pub recipient: Option<Recipient>,
                #[serde(default)]
                pub bind_agent: Option<String>,
                pub from: Sender,
                pub subject: String,
                pub body_trust: BodyTrust,
                #[serde(default)]
                pub spill_path: Option<std::path::PathBuf>,
                pub state: StateName,
                #[serde(default)]
                pub undeliverable_reason: Option<UndeliverableReason>,
                #[serde(default)]
                pub ack_how: Option<AckHow>,
                pub deliveries: u32,
                pub age_ms: u64,
                #[serde(default)]
                pub text: Option<String>,
            }

            #[derive(Deserialize)]
            #[serde(rename_all = "snake_case")]
            pub enum InboxWake {
                Native,
                TurnEnd,
                DoorbellOnly,
            }

            /// The two fields of 0.47's `AttachResponse` a listing reads.
            #[derive(Deserialize)]
            pub struct AttachResponse {
                pub ok: bool,
                #[serde(default)]
                pub inbox_messages: Option<Vec<MessageSummary>>,
            }

            #[derive(Deserialize)]
            pub struct InboxListReply {
                pub messages: Vec<MessageSummary>,
                pub armed: usize,
                #[serde(default)]
                pub wake: Option<InboxWake>,
                #[serde(default)]
                pub component: Option<String>,
            }
        }
        // What this build writes: every state, every undeliverable reason and
        // every ack spelling its types hold, both senders, each recipient
        // shape, and the optional fields both set and absent.
        let produced: MessageSummary = serde_json::from_str(&maximal).unwrap();
        let bare = MessageSummary {
            topic: None,
            pool: None,
            recipient: None,
            bind_agent: None,
            from: Sender::Deck {
                reason: "seed".to_string(),
            },
            body_trust: BodyTrust::Untrusted,
            spill_path: None,
            undeliverable_reason: None,
            ack_how: None,
            text: None,
            ..produced.clone()
        };
        let mut written = vec![produced.clone(), bare.clone()];
        for state in [
            StateName::Queued,
            StateName::Fetched,
            StateName::Claimed,
            StateName::Acknowledged,
            StateName::Undeliverable,
        ] {
            written.push(MessageSummary {
                state,
                recipient: Some(Recipient::bound("p", "a")),
                ..bare.clone()
            });
        }
        for reason in [
            UndeliverableReason::AgentExited,
            UndeliverableReason::MaxDeliver,
            UndeliverableReason::Superseded,
            UndeliverableReason::InboxShut,
            UndeliverableReason::Cancelled,
        ] {
            written.push(MessageSummary {
                state: StateName::Undeliverable,
                undeliverable_reason: Some(reason),
                recipient: Some(Recipient {
                    pane_id: "p".to_string(),
                    agent_id: None,
                }),
                ..produced.clone()
            });
        }
        for (_, how) in EVERY_ACK_HOW {
            written.push(MessageSummary {
                ack_how: Some(how),
                state: StateName::Acknowledged,
                ..produced.clone()
            });
        }
        for summary in &written {
            let wire = serde_json::to_string(&AttachResponse {
                inbox_messages: Some(vec![summary.clone()]),
                ..AttachResponse::hello(PROTOCOL_VERSION)
            })
            .unwrap();
            let old: v047::AttachResponse = serde_json::from_str(&wire)
                .unwrap_or_else(|e| panic!("a 0.47 reader of {wire}: {e}"));
            assert!(old.ok);
            assert_eq!(old.inbox_messages.map(|m| m.len()), Some(1), "{wire}");
        }
        for wake in [
            None,
            Some(crate::event::InboxWake::Native),
            Some(crate::event::InboxWake::TurnEnd),
            Some(crate::event::InboxWake::DoorbellOnly),
        ] {
            let wire = serde_json::to_string(&crate::event::InboxListReply {
                messages: written.clone(),
                armed: 2,
                wake,
                component: wake.map(|_| "claude_waiter".to_string()),
            })
            .unwrap();
            let old: v047::InboxListReply = serde_json::from_str(&wire)
                .unwrap_or_else(|e| panic!("a 0.47 hook listing reader of {wake:?}: {e}"));
            assert_eq!((old.messages.len(), old.armed), (written.len(), 2));
        }
    }

    /// PRD #1666 S3: `BroadcastMsg::Inbox` is internally tagged `inbox` with
    /// its fields flattened beside the tag, and round-trips.
    #[test]
    fn inbox_broadcast_is_flat_and_round_trips() {
        let msg = BroadcastMsg::Inbox(crate::event::InboxNotice {
            pane_id: "w".to_string(),
            agent_id: Some("7".to_string()),
            message_id: "m-k3xzq2ab-0f3c9a71d2e4b850".to_string(),
            subject: "task from orchestrator".to_string(),
            from_label: "the orchestrator".to_string(),
            state: crate::inbox::StateName::Undeliverable,
            reason: Some(crate::inbox::UndeliverableReason::AgentExited),
            returned: false,
            wake_stalled: false,
            wake_hold: None,
            hold_detail: None,
            wake_update: false,
            attention_update: false,
            requeued: false,
            notices: Default::default(),
            provenance: None,
            termination: None,
        });
        let value = serde_json::to_value(&msg).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"kind":"inbox","pane_id":"w","agent_id":"7",
                "message_id":"m-k3xzq2ab-0f3c9a71d2e4b850","subject":"task from orchestrator",
                "from_label":"the orchestrator","state":"undeliverable","reason":"agent_exited"})
        );
        let back: BroadcastMsg = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(back).unwrap(), value);
    }

    /// Scenario: a daemon that cannot read OS randomness names itself from the kernel's boot id, its pid and its start tick, so two processes, a recycled pid starting later, and a later boot are all told apart; a boot id or start time it cannot read gives it no identity, which the daemon refuses to start without.
    #[spec("lifecycle/handshake/013")]
    #[test]
    fn handshake_013_instance_id_without_randomness_is_the_kernels_process_identity() {
        let random = mint_instance_id(Some([0xab; 16]), || unreachable!()).unwrap();
        assert_eq!(random, "ab".repeat(16));
        // `/proc/<pid>/stat`: pid, `(comm)` with a space and a `)` in it, then
        // fields 3.. with the start time (field 22) set to `ticks`.
        let stat = |pid: u32, ticks: u64| {
            let mut fields = vec!["S".to_string()];
            fields.extend((4..=21).map(|n| n.to_string()));
            fields.push(ticks.to_string());
            fields.extend((23..=30).map(|n| n.to_string()));
            format!("{pid} (dot agent) deck) {}", fields.join(" "))
        };
        let boot = "6a1f0c2e-1111-4222-8333-944455556666\n";
        let id = |boot: &str, pid, ticks| {
            mint_instance_id(None, || process_identity_of(boot, pid, &stat(pid, ticks))).unwrap()
        };
        let a = id(boot, 41, 1_000);
        assert_eq!(
            a,
            "boot-6a1f0c2e-1111-4222-8333-944455556666-pid-41-start-1000"
        );
        assert_ne!(a, id(boot, 42, 1_000), "two live processes differ by pid");
        assert_ne!(
            a,
            id(boot, 41, 2_000),
            "a recycled pid starts at a later tick"
        );
        assert_ne!(
            a,
            id("0f0f0f0f-2222-4333-8444-955566667777", 41, 1_000),
            "a later boot differs by boot id"
        );
        assert_ne!(
            a.len(),
            random.len(),
            "never mistaken for a random identity"
        );
        assert!(process_identity_of(" \n", 41, &stat(41, 1_000)).is_err());
        assert!(process_identity_of(boot, 41, "41 (deck) S 1 2").is_err());
        assert!(process_identity_of(boot, 41, "garbled").is_err());
        #[cfg(target_os = "linux")]
        assert!(
            process_identity()
                .unwrap()
                .contains(&format!("-pid-{}-start-", std::process::id())),
            "this process reads its own identity"
        );
    }

    #[test]
    fn instance_id_is_additive_and_names_this_process() {
        let plain = serde_json::to_value(AttachResponse::hello(PROTOCOL_VERSION)).unwrap();
        assert!(
            !plain.as_object().unwrap().contains_key("instance_id"),
            "{plain}"
        );
        let legacy: AttachResponse =
            serde_json::from_str(r#"{"ok":true,"server_version":10}"#).unwrap();
        assert!(legacy.instance_id.is_none());

        let live = AttachResponse::hello(PROTOCOL_VERSION).with_instance_id();
        let id = live
            .instance_id
            .clone()
            .expect("this process has an identity");
        assert!(!id.is_empty());
        assert_eq!(daemon_instance_id(), id.as_str());
        let back: AttachResponse =
            serde_json::from_str(&serde_json::to_string(&live).unwrap()).unwrap();
        assert_eq!(back.instance_id, Some(id));
    }

    #[test]
    fn response_omits_build_version_when_none() {
        // PRD #103 M1.1: forward compat. An unrelated response (e.g.
        // list-agents) must NOT carry `build_version` on the wire — older
        // peers ignore the field, newer peers treat its absence on a hello
        // reply as "incompatible / recycle the daemon".
        let resp = AttachResponse::ok();
        let v: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&resp).unwrap()).unwrap();
        assert!(
            !v.as_object().unwrap().contains_key("build_version"),
            "build_version=None should be omitted from the wire payload"
        );
    }

    #[test]
    fn response_deserializes_legacy_shape_without_build_version() {
        // PRD #103 M1.1: a pre-PRD-103 daemon emits `server_version` but
        // not `build_version`. The newer client must accept the payload
        // and decode the field as None — which is what the mismatch logic
        // uses to flag "daemon too old / recycle it".
        let json = r#"{"ok":true,"server_version":2}"#;
        let resp: AttachResponse = serde_json::from_str(json).unwrap();
        assert!(resp.ok);
        assert_eq!(resp.server_version, Some(2));
        assert!(resp.build_version.is_none());
    }

    #[test]
    fn response_omits_server_version_when_none() {
        // Forward compat: an unrelated response (e.g. list-agents) must NOT
        // carry `server_version` on the wire. Pre-M2.21 clients/daemons
        // ignore the field; newer clients use its absence as the signal to
        // treat the peer as protocol-too-old.
        let resp = AttachResponse::ok();
        let v: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&resp).unwrap()).unwrap();
        assert!(
            !v.as_object().unwrap().contains_key("server_version"),
            "server_version=None should be omitted from the wire payload"
        );
    }

    #[test]
    fn response_deserializes_legacy_shape_without_server_version() {
        // A pre-M2.21 daemon never emits `server_version`. A newer client
        // must accept the payload and decode the field as None — which is
        // what the protocol-mismatch logic looks for to detect "remote too
        // old to know about the handshake".
        let json = r#"{"ok":true}"#;
        let resp: AttachResponse = serde_json::from_str(json).unwrap();
        assert!(resp.ok);
        assert!(resp.server_version.is_none());
    }

    /// Issue #1555 — the ordered subscription is advertised on every platform,
    /// under its variant's `op`, per PRD #819's convention.
    #[test]
    fn the_ordered_subscription_is_advertised_under_its_op_name() {
        assert!(DAEMON_CAPABILITIES.contains(&CAP_SUBSCRIBE_EVENTS_WITH_SNAPSHOT));
        assert_eq!(
            serde_json::to_value(AttachRequest::SubscribeEventsWithSnapshot).unwrap()["op"],
            CAP_SUBSCRIBE_EVENTS_WITH_SNAPSHOT
        );
    }

    /// PRD #1223 — both new-agent queries are advertised on every platform, and
    /// each capability string is its variant's `op`, per PRD #819's convention:
    /// two spellings could drift, and a client would then withhold a verb the
    /// daemon answers.
    #[test]
    fn new_agent_queries_are_advertised_under_their_op_names() {
        for capability in [CAP_LIST_DIRECTORIES, CAP_NEW_AGENT_OPTIONS] {
            assert!(
                DAEMON_CAPABILITIES.contains(&capability),
                "`{capability}` must be in this platform's advertised set"
            );
        }
        assert_eq!(CAP_LIST_DIRECTORIES, "list-directories");
        assert_eq!(CAP_NEW_AGENT_OPTIONS, "new-agent-options");
        assert_eq!(
            serde_json::to_value(plain_listing_request(None)).unwrap()["op"],
            CAP_LIST_DIRECTORIES
        );
        assert_eq!(
            serde_json::to_value(AttachRequest::NewAgentOptions {}).unwrap()["op"],
            CAP_NEW_AGENT_OPTIONS
        );
    }

    /// PRD #1223 M7 — `authoring-kind` is advertised on every platform, and the
    /// `StartAgent` field it gates is OMITTED when absent, so a plain start keeps
    /// the exact wire shape every older daemon already parses; set, it
    /// round-trips in its kebab-case spelling. An older client's payload decodes
    /// as `None`, and a kind this build does not know fails the frame rather than
    /// being read as `None` — which would start a seedless agent and report
    /// success, the very failure the gate exists for.
    #[test]
    fn authoring_kind_is_advertised_omitted_when_absent_and_round_trips() {
        use crate::authoring_seeds::AuthoringKind;

        assert!(DAEMON_CAPABILITIES.contains(&CAP_AUTHORING_KIND));
        assert_eq!(CAP_AUTHORING_KIND, "authoring-kind");

        let start = |authoring_kind| AttachRequest::StartAgent {
            command: Some("claude".into()),
            cwd: Some("/srv/repo".into()),
            rows: 24,
            cols: 80,
            env: vec![],
            display_name: None,
            tab_membership: None,
            agent_type: None,
            seed: None,
            authoring_kind,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        };
        let plain = serde_json::to_value(start(None)).unwrap();
        assert!(
            !plain.as_object().unwrap().contains_key("authoring_kind"),
            "authoring_kind=None must be omitted from the wire payload: {plain}"
        );
        for kind in AuthoringKind::ALL {
            let json = serde_json::to_value(start(Some(kind))).unwrap();
            assert_eq!(json["authoring_kind"], kind.as_str());
            match serde_json::from_value::<AttachRequest>(json).unwrap() {
                AttachRequest::StartAgent { authoring_kind, .. } => {
                    assert_eq!(authoring_kind, Some(kind));
                }
                other => panic!("expected StartAgent, got {other:?}"),
            }
        }

        match serde_json::from_str::<AttachRequest>(r#"{"op":"start-agent","command":"/bin/sh"}"#)
            .unwrap()
        {
            AttachRequest::StartAgent { authoring_kind, .. } => assert!(authoring_kind.is_none()),
            other => panic!("expected StartAgent, got {other:?}"),
        }
        assert!(
            serde_json::from_str::<AttachRequest>(
                r#"{"op":"start-agent","command":"/bin/sh","authoring_kind":"orchestration"}"#
            )
            .is_err(),
            "an unknown authoring kind must fail the decode, not start a seedless agent"
        );
    }

    /// Issue #1233 item 4 — `prepare-deadline` is advertised exactly where the
    /// prepare verb it qualifies is (Unix), and nowhere else.
    #[test]
    fn prepare_deadline_is_advertised_exactly_where_the_prepare_verb_is() {
        assert_eq!(CAP_PREPARE_DEADLINE, "prepare-deadline");
        assert_eq!(
            DAEMON_CAPABILITIES.contains(&CAP_PREPARE_DEADLINE),
            DAEMON_CAPABILITIES.contains(&CAP_PREPARE_ORCHESTRATION),
            "the behaviour is advertised exactly where its verb is"
        );
        assert_eq!(
            DAEMON_CAPABILITIES.contains(&CAP_PREPARE_DEADLINE),
            cfg!(unix)
        );
    }

    /// PRD #1223 M6 — `prepared-role-command` is advertised exactly where the
    /// verb it modifies is (Unix), and `use_configured_command` is OMITTED when
    /// false, so every prepared start that does not opt in keeps the exact wire
    /// shape an older daemon already parses; set, it round-trips. A payload
    /// without the key — every sender before M6 — decodes as `false`.
    #[test]
    fn prepared_role_command_is_advertised_with_its_verb_omitted_when_false_and_round_trips() {
        assert_eq!(CAP_PREPARED_ROLE_COMMAND, "prepared-role-command");
        assert_eq!(
            DAEMON_CAPABILITIES.contains(&CAP_PREPARED_ROLE_COMMAND),
            DAEMON_CAPABILITIES.contains(&CAP_START_PREPARED_AGENT),
            "the field is advertised exactly where its verb is"
        );
        assert_eq!(
            DAEMON_CAPABILITIES.contains(&CAP_PREPARED_ROLE_COMMAND),
            cfg!(unix)
        );

        let start = |use_configured_command| AttachRequest::StartPreparedAgent {
            prep_token: "prep-0123".into(),
            command: None,
            cwd: Some("/srv/repo".into()),
            rows: 24,
            cols: 80,
            env: vec![],
            display_name: None,
            tab_membership: None,
            agent_type: None,
            seed: None,
            use_configured_command,
        };
        let plain = serde_json::to_value(start(false)).unwrap();
        assert!(
            !plain
                .as_object()
                .unwrap()
                .contains_key("use_configured_command"),
            "use_configured_command=false must be omitted from the wire payload: {plain}"
        );
        let opted_in = serde_json::to_value(start(true)).unwrap();
        assert_eq!(opted_in["op"], "start-prepared-agent");
        assert_eq!(opted_in["use_configured_command"], true);
        assert!(
            opted_in["command"].is_null(),
            "an opted-in start built without a command sends none (`command` has always \
             serialized an absent value as null, which decodes as `None`): {opted_in}"
        );
        match serde_json::from_value::<AttachRequest>(opted_in).unwrap() {
            AttachRequest::StartPreparedAgent {
                use_configured_command,
                command,
                ..
            } => {
                assert!(use_configured_command);
                assert!(command.is_none());
            }
            other => panic!("expected StartPreparedAgent, got {other:?}"),
        }
        match serde_json::from_str::<AttachRequest>(
            r#"{"op":"start-prepared-agent","prep_token":"prep-0123","command":"/bin/sh"}"#,
        )
        .unwrap()
        {
            AttachRequest::StartPreparedAgent {
                use_configured_command,
                ..
            } => assert!(
                !use_configured_command,
                "a sender that predates the field must keep today's meaning"
            ),
            other => panic!("expected StartPreparedAgent, got {other:?}"),
        }
    }

    /// A `list-directories` request with none of issue #1240's options set.
    fn plain_listing_request(path: Option<&str>) -> AttachRequest {
        AttachRequest::ListDirectories {
            path: path.map(str::to_string),
            include_hidden: false,
            include_symlinks: false,
            filter: None,
        }
    }

    /// Issue #1240 — the listing options: each is omitted when unset, so a
    /// request setting none of them is the PRD #1223 frame byte for byte (the
    /// test above pins that frame), each round-trips when set, and the
    /// capability that gates them is advertised on every platform beside the
    /// verb they ride on.
    #[test]
    fn listing_options_travel_only_when_set_and_are_advertised() {
        let set = AttachRequest::ListDirectories {
            path: Some("/srv".into()),
            include_hidden: true,
            include_symlinks: true,
            filter: Some("work".into()),
        };
        let json = serde_json::to_value(&set).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "op": "list-directories",
                "path": "/srv",
                "include_hidden": true,
                "include_symlinks": true,
                "filter": "work",
            })
        );
        let decoded: AttachRequest = serde_json::from_value(json).unwrap();
        assert!(matches!(
            decoded,
            AttachRequest::ListDirectories {
                include_hidden: true,
                include_symlinks: true,
                filter: Some(f),
                ..
            } if f == "work"
        ));
        assert_eq!(CAP_LIST_DIRECTORIES_OPTIONS, "list-directories-options");
        assert!(DAEMON_CAPABILITIES.contains(&CAP_LIST_DIRECTORIES_OPTIONS));
    }

    /// PRD #1223 — the request shapes: an absent `path` is omitted rather than
    /// sent as `null`, a present one round-trips, and both verbs decode from the
    /// bare `{"op": …}` a client with nothing to add sends.
    #[test]
    fn new_agent_query_requests_round_trip() {
        assert_eq!(
            serde_json::to_value(plain_listing_request(None)).unwrap(),
            serde_json::json!({"op": "list-directories"})
        );
        assert_eq!(
            serde_json::to_value(plain_listing_request(Some("/srv/work"))).unwrap(),
            serde_json::json!({"op": "list-directories", "path": "/srv/work"})
        );
        assert_eq!(
            serde_json::to_value(AttachRequest::NewAgentOptions {}).unwrap(),
            serde_json::json!({"op": "new-agent-options"})
        );

        let decoded: AttachRequest =
            serde_json::from_str(r#"{"op":"list-directories"}"#).expect("absent path decodes");
        assert!(matches!(
            decoded,
            AttachRequest::ListDirectories {
                path: None,
                include_hidden: false,
                include_symlinks: false,
                filter: None,
            }
        ));
        let decoded: AttachRequest =
            serde_json::from_str(r#"{"op":"list-directories","path":"/srv/work"}"#)
                .expect("a path decodes");
        assert!(
            matches!(decoded, AttachRequest::ListDirectories { path: Some(p), .. } if p == "/srv/work")
        );
        let decoded: AttachRequest =
            serde_json::from_str(r#"{"op":"new-agent-options"}"#).expect("the query decodes");
        assert!(matches!(decoded, AttachRequest::NewAgentOptions {}));
    }

    /// PRD #1223 — the two reply fields are additive: omitted from every other
    /// response, so an older client reading this build's replies sees exactly
    /// the keys it saw before, and absent-tolerant on decode.
    #[test]
    fn new_agent_query_reply_fields_are_omitted_when_unset() {
        let plain = serde_json::to_value(AttachResponse::ok()).unwrap();
        assert!(plain.get("directories").is_none());
        assert!(plain.get("new_agent_options").is_none());

        let decoded: AttachResponse = serde_json::from_str(r#"{"ok":true}"#).unwrap();
        assert!(decoded.directories.is_none());
        assert!(decoded.new_agent_options.is_none());
    }

    /// Issue #1045: a preparation to put on the wire in the tests below.
    fn sample_prepared() -> crate::event::PreparedOrchestration {
        crate::event::PreparedOrchestration {
            context_path:
                "/p/.dot-agent-deck/orchestrator-context-0123456789abcdef0123456789abcdef.md".into(),
            path: "/p".into(),
            token: "prep-1".into(),
            roles: vec![crate::event::ProjectRole {
                name: "orchestrator".into(),
                start: true,
            }],
            prompt:
                "Read .dot-agent-deck/orchestrator-context-0123456789abcdef0123456789abcdef.md \
                     for your role."
                    .into(),
        }
    }

    /// Issue #1045: the renamed op serializes as `prepare-orchestration` and
    /// decodes back into the same variant, fields intact.
    #[test]
    fn prepare_orchestration_op_round_trips() {
        let request = PrepareSpelling::Orchestration.request(
            "/p".into(),
            "loop".into(),
            "a task".into(),
            Some("rev-1".into()),
        );
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["op"], "prepare-orchestration");
        let decoded: AttachRequest = serde_json::from_value(json).unwrap();
        assert_eq!(
            decoded.prepare_spelling(),
            Some(PrepareSpelling::Orchestration)
        );
        match decoded {
            AttachRequest::PrepareOrchestration {
                path,
                orchestration,
                task,
                config_revision,
            } => {
                assert_eq!(
                    (path.as_str(), orchestration.as_str(), task.as_str()),
                    ("/p", "loop", "a task")
                );
                assert_eq!(config_revision.as_deref(), Some("rev-1"));
            }
            other => panic!("expected PrepareOrchestration, got {other:?}"),
        }
    }

    /// Issue #1045: the op a desktop built before the rename sends still
    /// decodes — into the legacy variant, so the daemon knows to answer it on
    /// the legacy field — and this build still serializes it the old way.
    #[test]
    fn legacy_prepare_workflow_op_still_deserializes() {
        let decoded: AttachRequest = serde_json::from_value(serde_json::json!({
            "op": "prepare-workflow",
            "path": "/p",
            "orchestration": "loop",
            "task": "a task",
        }))
        .expect("the pre-#1045 op must still parse");
        assert_eq!(
            decoded.prepare_spelling(),
            Some(PrepareSpelling::LegacyWorkflow)
        );
        assert!(matches!(
            decoded,
            AttachRequest::PrepareWorkflow {
                config_revision: None,
                ..
            }
        ));
        let legacy = PrepareSpelling::LegacyWorkflow.request(
            "/p".into(),
            "loop".into(),
            String::new(),
            None,
        );
        assert_eq!(
            serde_json::to_value(&legacy).unwrap()["op"],
            "prepare-workflow"
        );
        // Every other verb is no prepare spelling at all.
        assert_eq!(AttachRequest::ListAgents.prepare_spelling(), None);
    }

    /// Issue #1045: both capability strings are advertised together — the new
    /// one for this build's clients, the legacy one for older desktops — and
    /// each spelling names its own.
    #[test]
    fn daemon_capabilities_advertise_both_prepare_spellings() {
        assert_eq!(
            DAEMON_CAPABILITIES.contains(&CAP_PREPARE_ORCHESTRATION),
            cfg!(unix)
        );
        assert_eq!(
            DAEMON_CAPABILITIES.contains(&CAP_PREPARE_WORKFLOW),
            cfg!(unix)
        );
        assert_eq!(CAP_PREPARE_ORCHESTRATION, "prepare-orchestration");
        assert_eq!(CAP_PREPARE_WORKFLOW, "prepare-workflow");
        assert_eq!(
            PrepareSpelling::Orchestration.capability(),
            CAP_PREPARE_ORCHESTRATION
        );
        assert_eq!(
            PrepareSpelling::LegacyWorkflow.capability(),
            CAP_PREPARE_WORKFLOW
        );
    }

    /// Issue #1045, old client ↔ new daemon: a reply to each spelling carries
    /// the preparation under that spelling's field and ONLY that field. The
    /// legacy half is the one an older desktop depends on — it reads
    /// `workflow_prepared` and nothing else, so a reply that moved the value
    /// would read as "ok but no preparation".
    #[test]
    fn a_prepared_reply_rides_on_the_field_matching_the_spelling_it_was_asked_in() {
        let legacy = serde_json::to_value(AttachResponse::prepared(
            sample_prepared(),
            PrepareSpelling::LegacyWorkflow,
        ))
        .unwrap();
        assert_eq!(legacy["workflow_prepared"]["token"], "prep-1");
        assert!(legacy.get("orchestration_prepared").is_none(), "{legacy}");

        let current = serde_json::to_value(AttachResponse::prepared(
            sample_prepared(),
            PrepareSpelling::Orchestration,
        ))
        .unwrap();
        assert_eq!(current["orchestration_prepared"]["token"], "prep-1");
        assert!(current.get("workflow_prepared").is_none(), "{current}");

        // And an older client's reading of the legacy reply, done the way it
        // does it: decode, then take `workflow_prepared` directly.
        let older_reading: AttachResponse = serde_json::from_value(legacy).unwrap();
        assert_eq!(older_reading.workflow_prepared, Some(sample_prepared()));
    }

    /// Issue #1045, new client ↔ old daemon (and new ↔ new): the reader takes
    /// the preparation from whichever field carried it.
    #[test]
    fn a_reader_accepts_the_preparation_under_either_field() {
        let prepared = serde_json::to_value(sample_prepared()).unwrap();
        let from_older_daemon: AttachResponse = serde_json::from_value(
            serde_json::json!({ "ok": true, "workflow_prepared": prepared }),
        )
        .unwrap();
        assert_eq!(
            from_older_daemon.into_prepared_orchestration(),
            Some(sample_prepared())
        );
        let from_this_build: AttachResponse = serde_json::from_value(
            serde_json::json!({ "ok": true, "orchestration_prepared": prepared }),
        )
        .unwrap();
        assert_eq!(
            from_this_build.into_prepared_orchestration(),
            Some(sample_prepared())
        );
        let neither: AttachResponse = serde_json::from_str(r#"{"ok":true}"#).unwrap();
        assert_eq!(neither.into_prepared_orchestration(), None);
    }

    /// Issue #1540: the daemon records the deck's last command from a New
    /// agent form start once it has accepted it, answers it on the options
    /// query, and records nothing for any other start — a plain (non-form)
    /// start, a form-marked orchestration role start, or a refused form start.
    /// A seed only fills an empty store.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_an_accepted_form_start_records_the_last_command() {
        use crate::daemon_client::{
            DaemonClient, GatedQuery, LastCommandKeeper, StartAgentOptions,
        };
        use crate::last_command::{LAST_COMMAND_FILE, LastCommandStore};

        // The options query reads through the shared new-agent pool; see the
        // guard's doc for why tests that use it serialise.
        let _serial = crate::new_agent_options::POOL_TEST_GUARD.lock().await;
        let dir = tempfile::tempdir().expect("tempdir for the attach socket");
        let sock = dir.path().join("attach.sock");
        let store_path = dir.path().join("state").join(LAST_COMMAND_FILE);
        let registry = Arc::new(AgentPtyRegistry::new());
        let (event_tx, _rx) = broadcast::channel(16);
        let state: SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        state
            .write()
            .await
            .set_last_command_store(Arc::new(LastCommandStore::load(store_path.clone())));

        let server = {
            let sock = sock.clone();
            let registry = registry.clone();
            let state = state.clone();
            tokio::spawn(async move {
                let _ = run_attach_server_with_counter(
                    &sock,
                    registry,
                    event_tx,
                    Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    state,
                )
                .await;
            })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::net::UnixStream::connect(&sock).await.is_err() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "attach socket never came up at {}",
                sock.display()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let client = DaemonClient::new(sock.clone());
        let cwd = dir.path().to_string_lossy().into_owned();
        let last_command = || async {
            match client.new_agent_options().await.expect("options query") {
                GatedQuery::Answered(options) => options.last_command,
                GatedQuery::Unsupported => panic!("this build advertises the options query"),
            }
        };
        let start = |command: &str, pane: &str| StartAgentOptions {
            command: Some(command.to_string()),
            cwd: Some(cwd.clone()),
            env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane.to_string())],
            ..StartAgentOptions::default()
        };

        assert_eq!(last_command().await, None, "a fresh deck has none");
        assert_eq!(
            client.last_command_keeper().await.unwrap(),
            LastCommandKeeper::Daemon
        );

        // A non-form start — what `dispatch` and the CLI send — records nothing.
        client
            .start_agent(start("cat", "plain-1540"))
            .await
            .expect("plain start");
        assert_eq!(last_command().await, None, "a non-form start never records");

        // A form start records once accepted, and the next options query has it.
        let form = client
            .start_form_agent(start("cat -u", "form-1540"))
            .await
            .expect("form start");
        assert_eq!(form.last_command, LastCommandKeeper::Daemon);
        assert_eq!(last_command().await.as_deref(), Some("cat -u"));
        // The disk write runs after the reply, on a detached task, so wait for
        // it — bounded, since it is a small local file.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while LastCommandStore::load(store_path.clone()).get().as_deref() != Some("cat -u") {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the recorded command never reached disk, so it would not survive a \
                 daemon restart"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // A form-marked ORCHESTRATION role start is ignored, whatever the marker.
        let role = StartAgentOptions {
            tab_membership: Some(TabMembership::Orchestration {
                name: "tdd-1540".into(),
                role_index: 0,
                role_name: "coder".into(),
                is_start_role: false,
                orchestration_cwd: Some(cwd.clone()),
                display_title: None,
                orchestration_id: Some("orch-test-0".to_string()),
            }),
            ..start("cat -v", "role-1540")
        };
        client
            .start_form_agent(role)
            .await
            .expect("role start is accepted");
        assert_eq!(
            last_command().await.as_deref(),
            Some("cat -u"),
            "an orchestration role start never overwrites the last command"
        );

        // A REFUSED form start (an authoring start naming no directory) records
        // nothing.
        let refused = client
            .start_form_authoring_agent(
                StartAgentOptions {
                    cwd: None,
                    ..start("cat -e", "refused-1540")
                },
                crate::authoring_seeds::AuthoringKind::Schedule,
            )
            .await;
        assert!(refused.is_err(), "precondition: the start is refused");
        assert_eq!(last_command().await.as_deref(), Some("cat -u"));

        // A seed does not overwrite a recorded value.
        assert_eq!(
            client.seed_last_command("from-session-toml").await.unwrap(),
            GatedQuery::Answered(())
        );
        assert_eq!(last_command().await.as_deref(), Some("cat -u"));

        server.abort();
        for record in registry.agent_records() {
            let _ = registry.close_agent(&record.id);
        }
    }

    /// Issue #1540: a seed fills an empty store, through the real dispatch.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_seed_fills_an_empty_deck_through_the_dispatch() {
        use crate::daemon_client::{DaemonClient, GatedQuery};
        use crate::last_command::{LAST_COMMAND_FILE, LastCommandStore};

        let _serial = crate::new_agent_options::POOL_TEST_GUARD.lock().await;
        let dir = tempfile::tempdir().expect("tempdir for the attach socket");
        let sock = dir.path().join("attach.sock");
        let store_path = dir.path().join(LAST_COMMAND_FILE);
        let registry = Arc::new(AgentPtyRegistry::new());
        let (event_tx, _rx) = broadcast::channel(16);
        let state: SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        state
            .write()
            .await
            .set_last_command_store(Arc::new(LastCommandStore::load(store_path.clone())));
        let server = {
            let sock = sock.clone();
            let state = state.clone();
            tokio::spawn(async move {
                let _ = run_attach_server_with_counter(
                    &sock,
                    registry,
                    event_tx,
                    Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    state,
                )
                .await;
            })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::net::UnixStream::connect(&sock).await.is_err() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "attach socket never came up"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let client = DaemonClient::new(sock);
        assert_eq!(
            client.seed_last_command("   ").await.unwrap(),
            GatedQuery::Answered(())
        );
        assert_eq!(
            LastCommandStore::load(store_path.clone()).get(),
            None,
            "blank is not taken"
        );
        client.seed_last_command("claude").await.unwrap();
        let GatedQuery::Answered(options) = client.new_agent_options().await.unwrap() else {
            panic!("this build advertises the options query");
        };
        assert_eq!(options.last_command.as_deref(), Some("claude"));
        // Persisted after the answer, on a detached task: wait for it, bounded.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while LastCommandStore::load(store_path.clone()).get().as_deref() != Some("claude") {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the seeded command never reached disk"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        server.abort();
    }

    /// PRD #1487 audit A2: a daemon serving the attach socket with a
    /// `RestartControl` the test holds, so it can arm the handler's pause.
    #[cfg(unix)]
    struct RestartFixture {
        _dir: tempfile::TempDir,
        cwd: String,
        sock: std::path::PathBuf,
        registry: Arc<AgentPtyRegistry>,
        restart: Arc<crate::daemon_restart::RestartControl>,
        server: tokio::task::JoinHandle<()>,
    }

    #[cfg(unix)]
    impl RestartFixture {
        async fn start() -> Self {
            Self::start_with(crate::daemon_restart::InstallRecord::unresolved()).await
        }

        async fn start_with(install: crate::daemon_restart::InstallRecord) -> Self {
            let dir = tempfile::tempdir().expect("tempdir for the attach socket");
            let sock = dir.path().join("attach.sock");
            let registry = Arc::new(AgentPtyRegistry::new());
            let (event_tx, _rx) = broadcast::channel(16);
            let state: SharedState =
                Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
            let restart = Arc::new(crate::daemon_restart::RestartControl::new(install));
            let listener = bind_attach_listener(&sock).expect("bind the attach socket");
            let server = {
                let registry = registry.clone();
                let restart = restart.clone();
                tokio::spawn(async move {
                    let _ = serve_attach_with_restart(
                        listener,
                        registry,
                        event_tx,
                        Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                        state,
                        None,
                        Arc::new(crate::scheduler::Scheduler::with_stderr_notifier()),
                        crate::spawn::new_reuse_registry(),
                        crate::worktree::new_worktree_registry(),
                        restart,
                    )
                    .await;
                })
            };
            Self {
                cwd: dir.path().to_string_lossy().into_owned(),
                _dir: dir,
                sock,
                registry,
                restart,
                server,
            }
        }

        fn client(&self) -> crate::daemon_client::DaemonClient {
            crate::daemon_client::DaemonClient::new(self.sock.clone())
        }

        /// Start a long-lived agent over the wire, as a client would.
        async fn start_agent(&self) -> Result<String, crate::daemon_client::ClientError> {
            self.client()
                .start_agent(crate::daemon_client::StartAgentOptions {
                    command: Some("cat".to_string()),
                    cwd: Some(self.cwd.clone()),
                    ..crate::daemon_client::StartAgentOptions::default()
                })
                .await
        }

        fn request(confirm: Option<RestartStopSet>) -> crate::daemon_client::RestartDaemonRequest {
            crate::daemon_client::RestartDaemonRequest {
                confirm,
                expected_version: None,
                successor: RestartSuccessor::ClientSpawns,
            }
        }

        async fn restart(&self, confirm: Option<RestartStopSet>) -> RestartDaemonReply {
            self.ask(Self::request(confirm)).await
        }

        async fn ask(
            &self,
            request: crate::daemon_client::RestartDaemonRequest,
        ) -> RestartDaemonReply {
            match self.client().restart_daemon(request).await {
                Ok(crate::daemon_client::GatedQuery::Answered(reply)) => reply,
                other => panic!("no restart answer: {other:?}"),
            }
        }

        fn agent_ids(&self) -> std::collections::BTreeSet<String> {
            self.registry
                .agent_records()
                .into_iter()
                .map(|r| r.id)
                .collect()
        }
    }

    #[cfg(unix)]
    impl Drop for RestartFixture {
        fn drop(&mut self) {
            self.registry.shutdown_all();
            self.server.abort();
        }
    }

    #[cfg(unix)]
    fn stop_set_ids(set: &RestartStopSet) -> std::collections::BTreeSet<String> {
        set.agents.iter().map(|a| a.id.clone()).collect()
    }

    /// Scenario: an unforced stop reaches a daemon running nothing. While it
    /// holds its admission freeze, another client's start is refused; the stop
    /// is then accepted, and starts stay refused through the drain (PRD #1790
    /// review N6).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_start_racing_a_guarded_stop_is_refused_not_stopped_unasked() {
        let fx = RestartFixture::start().await;
        let checkpoint = fx
            .restart
            .pause_at(crate::daemon_restart::RestartPause::StopFrozen);
        let stopping = {
            let sock = fx.sock.clone();
            tokio::spawn(async move {
                crate::daemon_client::DaemonClient::new(sock)
                    .stop_daemon(false)
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(30), checkpoint.reached.notified())
            .await
            .expect("the stop took its freeze");
        fx.start_agent()
            .await
            .expect_err("a start while the stop is decided must be refused");
        checkpoint.resume.notify_one();
        // The fixture's server outlives the drain, so only the decision is
        // asserted: the freeze is kept and the registry drains.
        tokio::time::timeout(Duration::from_secs(30), async {
            while !fx.registry.is_shutting_down() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the stop was accepted");
        assert!(fx.registry.is_admission_frozen(), "the freeze is kept");
        assert!(fx.agent_ids().is_empty());
        stopping.abort();
    }

    /// Scenario: an unforced stop of a daemon running an agent that would not
    /// come back is refused; the agent keeps running and agents may start
    /// again (PRD #1790 review N6).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_refused_guarded_stop_releases_its_freeze() {
        let fx = RestartFixture::start().await;
        let agent = fx.start_agent().await.expect("the agent starts");
        let refused = fx.client().stop_daemon(false).await;
        assert!(
            matches!(refused, Err(crate::daemon_stop::StopError::Refused(_))),
            "{refused:?}"
        );
        assert!(!fx.registry.is_admission_frozen());
        let another = fx.start_agent().await.expect("agents may start again");
        assert_eq!(
            fx.agent_ids(),
            std::collections::BTreeSet::from([agent, another])
        );
    }

    /// Scenario: a client confirms restarting a daemon running one agent.
    /// Held at a barrier between the handler's check and its acceptance, a
    /// second client tries to start an agent: it is refused with "the daemon
    /// is restarting", so the drain stops exactly the confirmed agent and
    /// nothing unnamed (PRD #1487 audit A2, D6).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_start_racing_an_accepted_restart_is_refused_not_stopped_unnamed() {
        let fx = RestartFixture::start().await;
        let confirmed_agent = fx.start_agent().await.expect("the confirmed agent starts");
        let confirm = crate::daemon_restart::stop_set(&[], &fx.registry.agent_records());

        let checkpoint = fx.restart.pause_before_accepting();
        let restarting = {
            let client = fx.client();
            let request = RestartFixture::request(Some(confirm.clone()));
            tokio::spawn(async move { client.restart_daemon(request).await })
        };
        tokio::time::timeout(Duration::from_secs(30), checkpoint.reached.notified())
            .await
            .expect("the handler reached its acceptance barrier");

        // Between validation and acceptance: the reservation refuses the start.
        let raced = tokio::time::timeout(Duration::from_secs(30), fx.start_agent())
            .await
            .expect("a refused start answers promptly");
        let err = raced.expect_err("a start during the reservation must be refused");
        assert!(
            err.to_string().contains("the daemon is restarting"),
            "the refusal says why: {err}"
        );
        assert_eq!(
            fx.agent_ids(),
            std::collections::BTreeSet::from([confirmed_agent.clone()]),
            "nothing joined the registry behind the confirmed snapshot"
        );

        checkpoint.resume.notify_one();
        let reply = tokio::time::timeout(Duration::from_secs(30), restarting)
            .await
            .expect("the restart answered")
            .unwrap();
        match reply {
            Ok(crate::daemon_client::GatedQuery::Answered(RestartDaemonReply::Accepted {
                stopping,
                ..
            })) => assert_eq!(
                stop_set_ids(&stopping),
                std::collections::BTreeSet::from([confirmed_agent])
            ),
            other => panic!("expected Accepted, got {other:?}"),
        }
        // The handler records the acceptance just after writing it, so the
        // reply can arrive first; wait for the record rather than race it.
        wait_until("the handler records the acceptance", || {
            fx.restart.is_accepted()
        })
        .await;
        assert!(
            fx.registry.is_admission_frozen(),
            "an accepted restart keeps refusing starts until the daemon exits"
        );
    }

    /// Scenario: a `clear = true` delegate is respawning a worker — its old
    /// record already lifted out, the replacement not yet published — when a
    /// client confirms a restart naming the old worker. The restart waits for
    /// the respawn instead of snapshotting an empty pane, sees the replacement,
    /// and asks again naming it; confirming that set at once — while the
    /// handler that asked has not yet returned — is accepted with the pane's
    /// new worker in the named set, so nothing it stops is unnamed and no
    /// replacement is stranded (PRD #1487 re-check R2, #1950).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_respawn_mid_window_is_named_by_the_restart_or_it_asks_again() {
        let fx = RestartFixture::start().await;
        let old = fx
            .registry
            .spawn_agent(crate::agent_pty::SpawnOptions {
                command: Some("cat"),
                env: vec![(
                    crate::agent_pty::DOT_AGENT_DECK_PANE_ID.to_string(),
                    "respawning-pane".to_string(),
                )],
                ..crate::agent_pty::SpawnOptions::default()
            })
            .expect("the worker starts");
        let confirm = crate::daemon_restart::stop_set(&[], &fx.registry.agent_records());

        let (reached, release) = fx.registry.pause_next_respawn_for_test();
        let respawn = {
            let registry = fx.registry.clone();
            tokio::spawn(async move {
                registry
                    .respawn_agent_for_pane("respawning-pane", "cat")
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(30), reached)
            .await
            .expect("the respawn reached its window")
            .unwrap();

        // #1950: hold the handler that asks just after its question is written,
        // where a client confirming at once can overtake its return.
        let asked = fx
            .restart
            .pause_at(crate::daemon_restart::RestartPause::AfterAnswering);
        let restarting = {
            let client = fx.client();
            let request = RestartFixture::request(Some(confirm));
            tokio::spawn(async move { client.restart_daemon(request).await })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            !restarting.is_finished(),
            "the restart must not answer while a pane is between workers"
        );
        release.send(()).unwrap();
        let new = tokio::time::timeout(Duration::from_secs(30), respawn)
            .await
            .expect("the respawn finishes")
            .unwrap()
            .expect("the admitted respawn publishes its replacement");
        assert_ne!(new, old);

        let reply = tokio::time::timeout(Duration::from_secs(30), restarting)
            .await
            .expect("the restart answered")
            .unwrap();
        let at_stake = match reply {
            Ok(crate::daemon_client::GatedQuery::Answered(
                RestartDaemonReply::NeedsConfirmation {
                    at_stake,
                    stale: true,
                },
            )) => at_stake,
            other => panic!("expected a fresh confirmation naming the replacement, got {other:?}"),
        };
        assert_eq!(
            stop_set_ids(&at_stake),
            std::collections::BTreeSet::from([new.clone()]),
            "the question names the pane's replacement"
        );
        assert!(
            !fx.registry.is_admission_frozen(),
            "asking released the reservation"
        );
        tokio::time::timeout(Duration::from_secs(30), asked.reached.notified())
            .await
            .expect("the handler that asked paused after its answer");

        let confirmed = tokio::time::timeout(Duration::from_secs(30), fx.restart(Some(at_stake)))
            .await
            .expect("the confirmation is answered");
        asked.resume.notify_one();
        match confirmed {
            RestartDaemonReply::Accepted { stopping, .. } => {
                assert_eq!(
                    stop_set_ids(&stopping),
                    std::collections::BTreeSet::from([new])
                );
                assert!(
                    stopping
                        .agents
                        .iter()
                        .any(|a| a.pane_id.as_deref() == Some("respawning-pane")),
                    "the respawned pane is in the named set"
                );
            }
            other => panic!("expected Accepted, got {other:?}"),
        }
    }

    /// Scenario: a client asks a daemon it started from a path it cannot use
    /// to restart onto its installed build — first a path the daemon cannot
    /// work out, then a build that is not there — and is refused. Held just
    /// after writing each refusal, the daemon is asked again at once: the
    /// retry gets the same reason, not "another restart is already under way"
    /// (#1950).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_refused_restart_answers_a_retry_with_its_own_reason() {
        let bin = tempfile::tempdir().unwrap();
        let cases = [
            (
                crate::daemon_restart::InstallRecord::unresolved(),
                RestartRefusalReason::TargetUnresolvable,
            ),
            (
                crate::daemon_restart::InstallRecord {
                    startup_exe: bin.path().join("dot-agent-deck"),
                    supervisor: crate::daemon_restart::Supervisor::None,
                },
                RestartRefusalReason::TargetMissing,
            ),
        ];
        for (install, expected) in cases {
            let fx = RestartFixture::start_with(install).await;
            let answered = fx
                .restart
                .pause_at(crate::daemon_restart::RestartPause::AfterAnswering);
            match fx.ask(installed_request()).await {
                RestartDaemonReply::Refused { reason, .. } => assert_eq!(reason, expected),
                other => panic!("expected Refused({expected:?}), got {other:?}"),
            }
            tokio::time::timeout(Duration::from_secs(30), answered.reached.notified())
                .await
                .expect("the refusing handler paused after its answer");

            let retry = tokio::time::timeout(Duration::from_secs(30), fx.ask(installed_request()))
                .await
                .expect("the retry is answered");
            answered.resume.notify_one();
            match retry {
                RestartDaemonReply::Refused { reason, .. } => assert_eq!(
                    reason, expected,
                    "the retry is refused for its own reason, not the finished request"
                ),
                other => panic!("expected Refused({expected:?}), got {other:?}"),
            }
        }
    }

    /// Scenario: a worker is stuck mid-respawn, so a client's restart is
    /// refused because an agent is being restarted. Held just after writing
    /// that refusal, the daemon lets the respawn finish and is asked again at
    /// once: the retry is answered with a question naming the worker, not
    /// "another restart is already under way" (#1950).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_restart_refused_for_a_stuck_respawn_answers_the_retry() {
        let fx = RestartFixture::start().await;
        fx.registry
            .spawn_agent(crate::agent_pty::SpawnOptions {
                command: Some("cat"),
                env: vec![(
                    crate::agent_pty::DOT_AGENT_DECK_PANE_ID.to_string(),
                    "respawning-pane".to_string(),
                )],
                ..crate::agent_pty::SpawnOptions::default()
            })
            .expect("the worker starts");
        fx.registry
            .shorten_respawn_settle_for_test(Duration::from_millis(300));
        let (reached, release) = fx.registry.pause_next_respawn_for_test();
        let respawn = {
            let registry = fx.registry.clone();
            tokio::spawn(async move {
                registry
                    .respawn_agent_for_pane("respawning-pane", "cat")
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(30), reached)
            .await
            .expect("the respawn reached its window")
            .unwrap();

        let answered = fx
            .restart
            .pause_at(crate::daemon_restart::RestartPause::AfterAnswering);
        match fx.restart(None).await {
            RestartDaemonReply::Refused { reason, message } => {
                assert_eq!(reason, RestartRefusalReason::InProgress);
                assert!(message.contains("being restarted"), "{message}");
            }
            other => panic!("expected Refused(InProgress) for the respawn, got {other:?}"),
        }
        tokio::time::timeout(Duration::from_secs(30), answered.reached.notified())
            .await
            .expect("the refusing handler paused after its answer");
        release.send(()).unwrap();
        let new = tokio::time::timeout(Duration::from_secs(30), respawn)
            .await
            .expect("the respawn finishes")
            .unwrap()
            .expect("the respawn publishes its replacement");

        let retry = tokio::time::timeout(Duration::from_secs(30), fx.restart(None))
            .await
            .expect("the retry is answered");
        answered.resume.notify_one();
        match retry {
            RestartDaemonReply::NeedsConfirmation { at_stake, .. } => assert_eq!(
                stop_set_ids(&at_stake),
                std::collections::BTreeSet::from([new])
            ),
            other => panic!("expected a question naming the replacement, got {other:?}"),
        }
    }

    /// Scenario: a client asks an idle daemon to restart onto its installed
    /// build, and a stop is claimed while the build is being checked, so the
    /// restart is refused as "the daemon is stopping". Held just after
    /// writing that refusal, the stop is withdrawn and the daemon is asked
    /// again at once: the retry is accepted, not refused as "another restart
    /// is already under way" (#1950).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_restart_refused_for_a_withdrawn_stop_accepts_the_retry() {
        let bin = tempfile::tempdir().unwrap();
        let started = bin.path().join("started");
        let go = bin.path().join("go");
        // Only the first check waits; the retry's answers at once.
        let prelude = format!(
            "if [ ! -e '{go}' ]; then touch '{started}'; while [ ! -e '{go}' ]; do sleep 0.02; done; fi",
            started = started.display(),
            go = go.display()
        );
        let target = installed_build(bin.path(), &prelude);
        let fx = RestartFixture::start_with(crate::daemon_restart::InstallRecord {
            startup_exe: target,
            supervisor: crate::daemon_restart::Supervisor::None,
        })
        .await;

        let answered = fx
            .restart
            .pause_at(crate::daemon_restart::RestartPause::AfterAnswering);
        let restarting = {
            let client = fx.client();
            tokio::spawn(async move { client.restart_daemon(installed_request()).await })
        };
        wait_until("the installed build is being checked", || started.exists()).await;
        let stop = fx.restart.claim_stop().expect("a stop can be claimed");
        std::fs::write(&go, b"").unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(30), restarting)
            .await
            .expect("the restart answered")
            .unwrap();
        match reply {
            Ok(crate::daemon_client::GatedQuery::Answered(RestartDaemonReply::Refused {
                reason,
                message,
            })) => {
                assert_eq!(reason, RestartRefusalReason::InProgress);
                assert!(message.contains("stopping"), "{message}");
            }
            other => panic!("expected Refused(InProgress) for the stop, got {other:?}"),
        }
        tokio::time::timeout(Duration::from_secs(30), answered.reached.notified())
            .await
            .expect("the refusing handler paused after its answer");
        drop(stop);

        let retry = tokio::time::timeout(Duration::from_secs(30), fx.ask(installed_request()))
            .await
            .expect("the retry is answered");
        answered.resume.notify_one();
        match retry {
            RestartDaemonReply::Accepted { successor, .. } => {
                assert_eq!(successor, RestartSuccessor::Installed)
            }
            other => panic!("expected Accepted once the stop was withdrawn, got {other:?}"),
        }
    }

    /// Scenario: a client asks an idle daemon to restart, and a stop is
    /// claimed just after the handler took its lock but before it checked for
    /// a stop, so the restart is refused as "already under way". Held just
    /// after writing that refusal, the stop is withdrawn and the daemon is
    /// asked again at once: the retry is accepted, not refused by the finished
    /// request's lock (#1950).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_restart_refused_for_a_stop_claimed_after_its_lock_accepts_the_retry() {
        let fx = RestartFixture::start().await;
        let begun = fx
            .restart
            .pause_at(crate::daemon_restart::RestartPause::AfterBeginning);
        let restarting = {
            let client = fx.client();
            tokio::spawn(async move { client.restart_daemon(RestartFixture::request(None)).await })
        };
        tokio::time::timeout(Duration::from_secs(30), begun.reached.notified())
            .await
            .expect("the handler took its lock");
        let stop = fx.restart.claim_stop().expect("a stop can be claimed");
        let answered = fx
            .restart
            .pause_at(crate::daemon_restart::RestartPause::AfterAnswering);
        begun.resume.notify_one();
        let reply = tokio::time::timeout(Duration::from_secs(30), restarting)
            .await
            .expect("the restart answered")
            .unwrap();
        match reply {
            Ok(crate::daemon_client::GatedQuery::Answered(RestartDaemonReply::Refused {
                reason,
                ..
            })) => assert_eq!(reason, RestartRefusalReason::InProgress),
            other => panic!("expected Refused(InProgress) for the stop, got {other:?}"),
        }
        tokio::time::timeout(Duration::from_secs(30), answered.reached.notified())
            .await
            .expect("the refusing handler paused after its answer");
        drop(stop);

        let retry = tokio::time::timeout(Duration::from_secs(30), fx.restart(None))
            .await
            .expect("the retry is answered");
        answered.resume.notify_one();
        match retry {
            RestartDaemonReply::Accepted { successor, .. } => {
                assert_eq!(successor, RestartSuccessor::ClientSpawns)
            }
            other => panic!("expected Accepted once the stop was withdrawn, got {other:?}"),
        }
    }

    /// Scenario: one restart is held at its acceptance barrier — the handler
    /// lock taken, the `Accepted` write not yet done — and a second client asks
    /// for a restart. It is refused `InProgress` at once, without waiting for
    /// the first request's write: the lock is only ever tried, never awaited
    /// (PRD #1487, Qodo 4200693855).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_second_restart_is_refused_at_once_while_the_first_holds_the_lock() {
        let fx = RestartFixture::start().await;
        let checkpoint = fx.restart.pause_before_accepting();
        let first = {
            let client = fx.client();
            let request = RestartFixture::request(None);
            tokio::spawn(async move { client.restart_daemon(request).await })
        };
        tokio::time::timeout(Duration::from_secs(30), checkpoint.reached.notified())
            .await
            .expect("the first handler reached its acceptance barrier");

        // The first handler holds the lock and has not written its answer.
        let second = tokio::time::timeout(Duration::from_secs(5), fx.restart(None))
            .await
            .expect("the second request is answered while the first still holds the lock");
        match second {
            RestartDaemonReply::Refused { reason, .. } => {
                assert_eq!(reason, RestartRefusalReason::InProgress)
            }
            other => panic!("expected Refused(InProgress), got {other:?}"),
        }
        assert!(!fx.restart.is_accepted(), "the first is still unanswered");

        checkpoint.resume.notify_one();
        let reply = tokio::time::timeout(Duration::from_secs(30), first)
            .await
            .expect("the first restart answered")
            .unwrap();
        assert!(
            matches!(
                reply,
                Ok(crate::daemon_client::GatedQuery::Answered(
                    RestartDaemonReply::Accepted { .. }
                ))
            ),
            "the first request is accepted: {reply:?}"
        );
    }

    /// Scenario: the client that asked for the restart goes away while the
    /// handler is at its acceptance barrier, so the acceptance cannot be
    /// delivered. Nothing is stopped, no restart is latched, and agents can
    /// start again — the reservation is released (PRD #1487 audit A2).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_undeliverable_acceptance_releases_the_reservation_and_stops_nothing() {
        let fx = RestartFixture::start().await;
        let survivor = fx.start_agent().await.expect("an agent starts");
        let confirm = crate::daemon_restart::stop_set(&[], &fx.registry.agent_records());

        let checkpoint = fx.restart.pause_before_accepting();
        let restarting = {
            let client = fx.client();
            let request = RestartFixture::request(Some(confirm));
            tokio::spawn(async move { client.restart_daemon(request).await })
        };
        tokio::time::timeout(Duration::from_secs(30), checkpoint.reached.notified())
            .await
            .expect("the handler reached its acceptance barrier");
        assert!(fx.registry.is_admission_frozen());
        // The client hangs up: its end of the connection closes.
        restarting.abort();
        let _ = restarting.await;
        checkpoint.resume.notify_one();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while fx.registry.is_admission_frozen() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the reservation was never released after a failed acceptance"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!fx.restart.is_accepted(), "no restart was latched");
        assert!(!fx.registry.is_shutting_down(), "nothing was drained");
        assert!(fx.agent_ids().contains(&survivor), "the agent survived");
        let later = fx.start_agent().await.expect("agents start again");
        assert_eq!(fx.agent_ids().len(), 2, "{later}");
    }

    /// An "installed build" for an `Installed` restart: a script answering
    /// `--version` as a release would, after `prelude` runs.
    #[cfg(unix)]
    fn installed_build(dir: &std::path::Path, prelude: &str) -> std::path::PathBuf {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("dot-agent-deck");
        {
            let mut f = std::fs::File::create(&path).unwrap();
            writeln!(f, "#!/bin/sh\n{prelude}\necho 'dot-agent-deck 9.9.9'").unwrap();
            f.sync_all().unwrap();
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    fn installed_request() -> crate::daemon_client::RestartDaemonRequest {
        crate::daemon_client::RestartDaemonRequest {
            confirm: None,
            expected_version: None,
            successor: RestartSuccessor::Installed,
        }
    }

    #[cfg(unix)]
    async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Scenario: a client asks an idle daemon to restart onto its installed
    /// build, and while the daemon is still checking that build a stop
    /// arrives over the wire. The stop goes ahead, the restart is refused as
    /// "the daemon is stopping", and no successor is left to start after the
    /// daemon exits (PRD #1487, Qodo 4201244680).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_stop_during_verification_wins_over_the_restart() {
        let bin = tempfile::tempdir().unwrap();
        let started = bin.path().join("started");
        let go = bin.path().join("go");
        let prelude = format!(
            "touch '{}'\nwhile [ ! -e '{}' ]; do sleep 0.02; done",
            started.display(),
            go.display()
        );
        let target = installed_build(bin.path(), &prelude);
        let fx = RestartFixture::start_with(crate::daemon_restart::InstallRecord {
            startup_exe: target,
            supervisor: crate::daemon_restart::Supervisor::None,
        })
        .await;

        let restarting = {
            let client = fx.client();
            tokio::spawn(async move { client.restart_daemon(installed_request()).await })
        };
        wait_until("the installed build is being checked", || started.exists()).await;

        // A short confirmation budget: this fixture's server outlives the stop.
        let stop = crate::daemon_stop::run_daemon_stop_over_wire_with(
            &fx.sock,
            false,
            Duration::from_secs(10),
            Duration::from_millis(100),
        );
        tokio::time::timeout(Duration::from_secs(30), stop)
            .await
            .expect("the stop answers")
            .expect("an idle daemon accepts the stop");
        wait_until("the stop drains the daemon", || {
            fx.registry.is_shutting_down()
        })
        .await;
        std::fs::write(&go, b"").unwrap();

        let reply = tokio::time::timeout(Duration::from_secs(30), restarting)
            .await
            .expect("the restart answered")
            .unwrap();
        match reply {
            Ok(crate::daemon_client::GatedQuery::Answered(RestartDaemonReply::Refused {
                reason,
                message,
            })) => {
                assert_eq!(reason, RestartRefusalReason::InProgress);
                assert!(message.contains("stopping"), "{message}");
            }
            other => panic!("expected Refused(InProgress), got {other:?}"),
        }
        assert!(!fx.restart.is_accepted());
        assert_eq!(
            fx.restart.take_successor_plan(),
            crate::daemon_restart::SuccessorPlan::Nothing,
            "no successor starts after a stop"
        );
    }

    /// Scenario: a client's restart onto the installed build is accepted —
    /// the reply is already on its way — and a `Stop` from the TUI arrives
    /// before the daemon records the build to start next. The daemon just
    /// stops: nothing is recorded, so no successor starts after it exits
    /// (PRD #1487, Qodo 4201244680).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_stop_after_acceptance_starts_no_successor() {
        let bin = tempfile::tempdir().unwrap();
        let target = installed_build(bin.path(), "");
        let fx = RestartFixture::start_with(crate::daemon_restart::InstallRecord {
            startup_exe: target,
            supervisor: crate::daemon_restart::Supervisor::None,
        })
        .await;

        let checkpoint = fx
            .restart
            .pause_at(crate::daemon_restart::RestartPause::AfterAccepting);
        let reply = tokio::time::timeout(
            Duration::from_secs(30),
            fx.client().restart_daemon(installed_request()),
        )
        .await
        .expect("the acceptance is written before the pause");
        match reply {
            Ok(crate::daemon_client::GatedQuery::Answered(RestartDaemonReply::Accepted {
                successor,
                ..
            })) => assert_eq!(successor, RestartSuccessor::Installed),
            other => panic!("expected Accepted, got {other:?}"),
        }
        tokio::time::timeout(Duration::from_secs(30), checkpoint.reached.notified())
            .await
            .expect("the handler paused after accepting");

        tokio::time::timeout(Duration::from_secs(30), fx.client().send_shutdown())
            .await
            .expect("the shutdown frame is acknowledged")
            .expect("the shutdown frame is acknowledged");
        wait_until("the stop drains the daemon", || {
            fx.registry.is_shutting_down()
        })
        .await;
        checkpoint.resume.notify_one();
        wait_until("the restart handler finishes", || {
            !fx.restart.handler_busy()
        })
        .await;

        assert!(fx.restart.is_stop_requested());
        assert!(!fx.restart.is_accepted(), "nothing was latched");
        assert_eq!(
            fx.restart.take_successor_plan(),
            crate::daemon_restart::SuccessorPlan::Nothing,
            "no successor starts after a stop"
        );
    }

    /// Scenario: the daemon has committed to a restart onto its installed
    /// build — its successor plan is taken — when a stop arrives over the
    /// wire. The stop is refused, saying the daemon is already restarting,
    /// rather than acknowledged as a stop that cannot happen; nothing is
    /// drained by it (PRD #1487, Qodo 4201540983).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_stop_after_the_restart_is_committed_is_refused_not_acknowledged() {
        let fx = RestartFixture::start().await;
        assert!(
            fx.restart
                .mark_accepted(Some(std::path::PathBuf::from("/x/dot-agent-deck")))
        );
        assert_ne!(
            fx.restart.take_successor_plan(),
            crate::daemon_restart::SuccessorPlan::Nothing
        );

        let stop = crate::daemon_stop::run_daemon_stop_over_wire_with(
            &fx.sock,
            false,
            Duration::from_secs(10),
            Duration::from_millis(100),
        );
        let err = tokio::time::timeout(Duration::from_secs(30), stop)
            .await
            .expect("the stop answers")
            .expect_err("a stop after the commit is refused");
        assert!(
            err.to_string().contains("already restarting"),
            "the refusal says why: {err}"
        );
        assert!(
            !fx.registry.is_shutting_down(),
            "the refused stop drained nothing"
        );
        assert!(!fx.restart.is_stop_requested());
    }

    /// Scenario: the daemon has committed to a restart onto its installed
    /// build — its successor plan is taken — when the TUI's `Stop` frame
    /// arrives on a connection still being served. The frame is refused with
    /// an error saying the daemon is already restarting, which the client
    /// reports as a failed Stop, rather than acknowledged as a stop that
    /// cannot happen; nothing is drained by it (PRD #1487 audit A1).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_shutdown_frame_after_the_restart_is_committed_is_refused_not_acknowledged() {
        let fx = RestartFixture::start().await;
        assert!(
            fx.restart
                .mark_accepted(Some(std::path::PathBuf::from("/x/dot-agent-deck")))
        );
        assert_ne!(
            fx.restart.take_successor_plan(),
            crate::daemon_restart::SuccessorPlan::Nothing
        );

        let err = tokio::time::timeout(Duration::from_secs(30), fx.client().send_shutdown())
            .await
            .expect("the frame is answered")
            .expect_err("a stop after the commit is refused");
        assert!(
            err.to_string().contains("already restarting"),
            "the refusal says why: {err}"
        );
        assert!(
            !fx.registry.is_shutting_down(),
            "the refused stop drained nothing"
        );
        assert!(!fx.restart.is_stop_requested());
    }

    /// Scenario: the daemon asks for confirmation; while the user decides, a
    /// new agent starts — the question released the reservation, so the start
    /// succeeds. The confirmation that arrives names only the old agent, so the
    /// daemon asks again, naming both, and stops nothing (PRD #1487 audit A2).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn work_started_while_the_user_decides_forces_a_fresh_confirmation() {
        let fx = RestartFixture::start().await;
        let first = fx.start_agent().await.expect("an agent starts");
        let asked = match fx.restart(None).await {
            RestartDaemonReply::NeedsConfirmation { at_stake, stale } => {
                assert!(!stale);
                at_stake
            }
            other => panic!("expected NeedsConfirmation, got {other:?}"),
        };
        assert!(
            !fx.registry.is_admission_frozen(),
            "asking releases the reservation"
        );
        let second = fx
            .start_agent()
            .await
            .expect("a start while the user decides");

        match fx.restart(Some(asked)).await {
            RestartDaemonReply::NeedsConfirmation { at_stake, stale } => {
                assert!(stale, "the confirmed set is stale");
                assert_eq!(
                    stop_set_ids(&at_stake),
                    std::collections::BTreeSet::from([first.clone(), second.clone()])
                );
            }
            other => panic!("expected a fresh confirmation, got {other:?}"),
        }
        assert!(!fx.restart.is_accepted());
        assert_eq!(
            fx.agent_ids(),
            std::collections::BTreeSet::from([first, second]),
            "both agents survived"
        );
    }

    /// An in-process attach server and the client count it keeps, for the
    /// follow-on stall tests below.
    #[cfg(unix)]
    async fn follow_on_stall_server() -> (
        tempfile::TempDir,
        std::path::PathBuf,
        Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        let dir = tempfile::tempdir().expect("tempdir for the attach socket");
        let sock = dir.path().join("attach.sock");
        let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (event_tx, _rx) = broadcast::channel(16);
        let state: SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let server = {
            let sock = sock.clone();
            let counter = counter.clone();
            tokio::spawn(async move {
                let _ = run_attach_server_with_counter(
                    &sock,
                    Arc::new(AgentPtyRegistry::new()),
                    event_tx,
                    counter,
                    state,
                )
                .await;
            })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            // The probe connection is itself counted; wait for it to drain.
            if tokio::net::UnixStream::connect(&sock).await.is_ok() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "attach socket never came up at {}",
                sock.display()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        wait_for_client_count(&counter, 0, Duration::from_secs(5)).await;
        (dir, sock, counter, server)
    }

    #[cfg(unix)]
    async fn wait_for_client_count(
        counter: &std::sync::atomic::AtomicUsize,
        want: usize,
        within: Duration,
    ) {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            let now = counter.load(std::sync::atomic::Ordering::SeqCst);
            if now == want {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "client count stayed at {now}, expected {want} within {within:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Opens a connection, sends `Hello { follow_on: true }` and reads its
    /// reply, leaving the daemon waiting for the follow-on.
    #[cfg(unix)]
    async fn hello_awaiting_follow_on(sock: &std::path::Path) -> tokio::net::UnixStream {
        let mut s = tokio::net::UnixStream::connect(sock)
            .await
            .expect("connect");
        let hello = serde_json::to_vec(&AttachRequest::Hello {
            client_version: PROTOCOL_VERSION,
            client_build_version: None,
            follow_on: true,
        })
        .unwrap();
        write_frame(&mut s, KIND_REQ, &hello).await.expect("hello");
        let (kind, payload) = read_frame(&mut s).await.unwrap().expect("a reply");
        assert_eq!(kind, KIND_RESP);
        let resp: AttachResponse = serde_json::from_slice(&payload).unwrap();
        assert!(resp.ok, "{:?}", resp.error);
        s
    }

    /// While a stalled follow-on holds its slot, and after, a fresh client is
    /// still answered.
    #[cfg(unix)]
    async fn assert_serviceable(sock: &std::path::Path) {
        let resp = tokio::time::timeout(
            Duration::from_secs(5),
            crate::daemon_client::DaemonClient::new(sock.to_path_buf()).list_agents(),
        )
        .await
        .expect("another client is answered within 5 s")
        .expect("ListAgents succeeds");
        assert!(resp.is_empty());
    }

    /// Runs one stall: `stall` leaves the connection open after the Hello
    /// reply without completing a follow-on frame. The daemon must drop the
    /// connection — releasing its client-count slot — within the follow-on
    /// deadline, and serve another client throughout.
    #[cfg(unix)]
    async fn a_stalled_follow_on_releases_its_slot(stall: &[u8]) {
        let (_dir, sock, counter, server) = follow_on_stall_server().await;
        let started = tokio::time::Instant::now();
        let mut s = hello_awaiting_follow_on(&sock).await;
        s.write_all(stall).await.expect("write the stall");
        assert_eq!(
            counter.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the stalled peer holds a slot"
        );
        assert_serviceable(&sock).await;

        // The slack covers scheduling on a loaded box, not the deadline.
        wait_for_client_count(&counter, 0, FOLLOW_ON_READ_TIMEOUT + Duration::from_secs(4)).await;
        assert!(
            started.elapsed() >= FOLLOW_ON_READ_TIMEOUT,
            "the slot is held until the deadline, not dropped early"
        );
        let mut buf = [0u8; 1];
        let n = tokio::time::timeout(Duration::from_secs(5), s.read(&mut buf))
            .await
            .expect("the daemon closed the stalled connection")
            .unwrap_or(0);
        assert_eq!(n, 0, "the daemon closed the stalled connection");
        assert_serviceable(&sock).await;
        wait_for_client_count(&counter, 0, Duration::from_secs(5)).await;
        server.abort();
    }

    /// Scenario: a client sends `Hello { follow_on: true }`, reads the reply
    /// and then sends nothing. The daemon drops that connection once the
    /// follow-on deadline passes, so its client count returns to zero, and
    /// answers another client meanwhile (review on PR #1681, AU-M1).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_silent_peer_after_a_follow_on_hello_is_dropped_at_the_deadline() {
        a_stalled_follow_on_releases_its_slot(&[]).await;
    }

    /// Scenario: after a `Hello { follow_on: true }` reply, a client sends a
    /// frame header declaring a 1 KiB payload, a few bytes of it, and then
    /// nothing. The daemon drops the connection at the follow-on deadline
    /// rather than waiting for the rest (review on PR #1681, AU-M1).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_truncated_follow_on_payload_is_dropped_at_the_deadline() {
        let mut stall = vec![KIND_REQ];
        stall.extend_from_slice(&1024u32.to_be_bytes());
        stall.extend_from_slice(b"{\"op\":");
        a_stalled_follow_on_releases_its_slot(&stall).await;
    }
}

/// PRD #1631: [`answer_question`] against a real registry and state — every
/// refusal, the held channel and the keys channel.
#[cfg(all(test, unix))]
mod question_answer_tests {
    use super::*;
    use crate::agent_pty::{DOT_AGENT_DECK_PANE_ID, SpawnOptions};
    use crate::event::{AgentEvent, AgentType, EventType};
    use crate::question::{
        AnswerChannel, AnswerRefusal, OptionRole, PendingQuestion, QuestionAnswer, ReplyOutcome,
    };
    use crate::state::SessionStatus;
    use spec::spec;

    const PANE: &str = "pane-question-answer";
    const SESSION: &str = "question-answer-session";

    struct Fixture {
        registry: Arc<AgentPtyRegistry>,
        state: SharedState,
        event_tx: broadcast::Sender<BroadcastMsg>,
        agent_id: String,
    }

    impl Fixture {
        /// A `cat` in a PTY standing in for `agent_type`, with a session the
        /// state attributes to it.
        async fn start(agent_type: AgentType) -> Self {
            Self::start_with(agent_type, true).await
        }

        /// [`Self::start`] as a daemon runs an ordinary dashboard pane: the
        /// registry's ownership oracle installed, as `run_daemon_with` does,
        /// and the pane NOT in the state's managed set — so an event naming no
        /// pane is admitted (audit T2).
        async fn start_unmanaged(agent_type: AgentType) -> Self {
            Self::start_with(agent_type, false).await
        }

        async fn start_with(agent_type: AgentType, managed: bool) -> Self {
            let registry = Arc::new(AgentPtyRegistry::new());
            let agent_id = registry
                .spawn_agent(SpawnOptions {
                    command: Some("/bin/cat"),
                    env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), PANE.to_string())],
                    ..SpawnOptions::default()
                })
                .expect("spawn the stand-in agent");
            let state: SharedState =
                Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
            if managed {
                state.write().await.register_pane(PANE.to_string());
            } else {
                let ownership: Arc<dyn crate::state::AgentOwnership> = registry.clone();
                state
                    .write()
                    .await
                    .set_agent_ownership(Arc::downgrade(&ownership));
            }
            let (event_tx, _rx) = broadcast::channel(64);
            let fx = Self {
                registry,
                state,
                event_tx,
                agent_id,
            };
            let mut start = fx.event(EventType::SessionStart);
            start.agent_type = agent_type;
            fx.state.write().await.apply_event(start);
            fx
        }

        fn event(&self, event_type: EventType) -> AgentEvent {
            AgentEvent {
                session_id: SESSION.to_string(),
                agent_type: AgentType::None,
                event_type,
                tool_name: None,
                tool_detail: None,
                cwd: None,
                timestamp: chrono::Utc::now(),
                user_prompt: None,
                metadata: std::collections::HashMap::new(),
                pane_id: Some(PANE.to_string()),
                agent_id: Some(self.agent_id.clone()),
                agent_version: None,
                schema_version: None,
                live_target: None,
                background: None,
                background_revision: None,
            }
        }

        async fn ask(&self, question: &PendingQuestion) {
            let mut event = self.event(EventType::PermissionRequest);
            event.set_question(question);
            self.state.write().await.apply_event(event);
        }

        /// A producer holding `question` on [`PANE`] for this agent: its hold
        /// registered and its event published through the daemon's own path
        /// ([`crate::daemon::register_and_publish_held`]). The receiver its
        /// reply arrives on.
        async fn hold_ingested(
            &self,
            question: &PendingQuestion,
        ) -> tokio::sync::oneshot::Receiver<crate::question::QuestionReply> {
            let mut event = self.event(EventType::PermissionRequest);
            event.set_question(question);
            let held = crate::daemon::register_and_publish_held(
                &self.state,
                &self.event_tx,
                &self.registry,
                PANE,
                &self.agent_id,
                event,
            )
            .await
            .expect("the held question is pending")
            .rx;
            // Stands in for the hook loop's handler: a producer that does not
            // acknowledge, so an answer handed to it is delivered.
            let (tx, rx) = tokio::sync::oneshot::channel();
            tokio::spawn(async move {
                if let Ok(held) = held.await {
                    if let Some(delivery) = held.delivery {
                        let _ = delivery.send(crate::agent_pty::ReplyDelivery::Delivered);
                    }
                    let _ = tx.send(held.reply);
                }
            });
            rx
        }

        /// [`Self::ask`] through the daemon's own ingest, which is what
        /// records when the question arrived (audit A4).
        async fn ask_ingested(&self, question: &PendingQuestion) {
            let mut event = self.event(EventType::PermissionRequest);
            event.set_question(question);
            crate::daemon::ingest_event(&self.state, &self.event_tx, &self.registry, event).await;
        }

        /// Ingest `event` through the daemon's own path on a task of its own,
        /// as a second hook connection would.
        fn ingest_task(&self, event: AgentEvent) -> tokio::task::JoinHandle<()> {
            let registry = self.registry.clone();
            let state = self.state.clone();
            let event_tx = self.event_tx.clone();
            tokio::spawn(async move {
                crate::daemon::ingest_event(&state, &event_tx, &registry, event).await
            })
        }

        /// An event that names neither a pane nor an agent — only the session.
        fn paneless(&self, event_type: EventType) -> AgentEvent {
            let mut event = self.event(event_type);
            event.pane_id = None;
            event.agent_id = None;
            event
        }

        async fn pending_question(&self) -> Option<PendingQuestion> {
            self.state
                .read()
                .await
                .pending_question_for(&self.agent_id, Some(PANE))
                .map(|(_, q)| q)
        }

        fn answer_task(
            &self,
            question_id: &'static str,
            answers: Vec<QuestionAnswer>,
            confirmed_always: bool,
        ) -> tokio::task::JoinHandle<Result<(), AnswerRefusal>> {
            let registry = self.registry.clone();
            let state = self.state.clone();
            let event_tx = self.event_tx.clone();
            let agent_id = self.agent_id.clone();
            tokio::spawn(async move {
                answer_question(
                    &registry,
                    &state,
                    &event_tx,
                    &agent_id,
                    question_id,
                    &answers,
                    confirmed_always,
                )
                .await
            })
        }

        async fn answer(
            &self,
            question_id: &str,
            answers: &[(u32, &[u32], Option<&str>)],
            confirmed_always: bool,
        ) -> Result<(), AnswerRefusal> {
            self.answer_as(
                &self.agent_id.clone(),
                question_id,
                answers,
                confirmed_always,
            )
            .await
        }

        async fn answer_as(
            &self,
            agent_id: &str,
            question_id: &str,
            answers: &[(u32, &[u32], Option<&str>)],
            confirmed_always: bool,
        ) -> Result<(), AnswerRefusal> {
            let answers: Vec<QuestionAnswer> = answers
                .iter()
                .map(|(qi, oi, text)| QuestionAnswer {
                    question_index: *qi,
                    option_indices: oi.to_vec(),
                    text: text.map(str::to_string),
                })
                .collect();
            answer_question(
                &self.registry,
                &self.state,
                &self.event_tx,
                agent_id,
                question_id,
                &answers,
                confirmed_always,
            )
            .await
        }

        async fn pending(&self) -> Option<String> {
            self.state
                .read()
                .await
                .pending_question_for(&self.agent_id, Some(PANE))
                .map(|(_, q)| q.id)
        }

        async fn status(&self) -> SessionStatus {
            self.state.read().await.sessions[SESSION].status.clone()
        }

        /// What the stand-in agent's terminal shows: `cat` in a PTY echoes
        /// every key typed into it.
        async fn screen_shows(&self, needle: &str) -> bool {
            self.screen_shows_within(needle, Duration::from_secs(5))
                .await
        }

        async fn screen_shows_within(&self, needle: &str, budget: Duration) -> bool {
            let deadline = tokio::time::Instant::now() + budget;
            loop {
                if let Ok(bytes) = self.registry.snapshot(&self.agent_id)
                    && String::from_utf8_lossy(&bytes).contains(needle)
                {
                    return true;
                }
                if tokio::time::Instant::now() >= deadline {
                    return false;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.registry.shutdown_all();
        }
    }

    fn claude_bash() -> PendingQuestion {
        crate::question::claude_permission_request(
            "q-bash".into(),
            "Bash",
            None,
            Some("touch x".into()),
            Some(&serde_json::json!([{"type": "setMode", "mode": "acceptEdits", "destination": "session"}])),
            None,
            1,
            None,
        )
        .question
    }

    /// Scenario: Each way an answer can be refused is refused with its own
    /// reason and changes nothing it should not: an agent the daemon does not
    /// run, an agent with no question, a stale question id, an answer that does
    /// not fit the question, a keyboard-only option, an unconfirmed
    /// always-allow, a question the deck cannot answer, and a held question
    /// whose producer is no longer holding — which also drops the question.
    #[spec("question/answer/001")]
    #[tokio::test]
    async fn question_answer_001_every_refusal() {
        let fx = Fixture::start(AgentType::ClaudeCode).await;
        assert_eq!(
            fx.answer_as("no-such-agent", "q-bash", &[(0, &[1], None)], false)
                .await,
            Err(AnswerRefusal::AgentNotFound)
        );
        assert_eq!(
            fx.answer("q-bash", &[(0, &[1], None)], false).await,
            Err(AnswerRefusal::NoPendingQuestion)
        );
        fx.ask(&claude_bash()).await;
        assert_eq!(
            fx.answer("q-older", &[(0, &[1], None)], false).await,
            Err(AnswerRefusal::Stale {
                current_id: Some("q-bash".into())
            })
        );
        for wrong in [
            &[(0, &[9][..], None)][..],
            &[(1, &[1][..], None)][..],
            &[][..],
            &[(0, &[1, 3][..], None)][..],
            &[(0, &[1][..], Some("text"))][..],
        ] {
            assert!(
                matches!(
                    fx.answer("q-bash", wrong, false).await,
                    Err(AnswerRefusal::InvalidAnswer { .. })
                ),
                "{wrong:?}"
            );
        }
        assert_eq!(
            fx.answer("q-bash", &[(0, &[2], None)], false).await,
            Err(AnswerRefusal::AlwaysNotConfirmed)
        );
        assert_eq!(
            fx.pending().await.as_deref(),
            Some("q-bash"),
            "refusals change nothing"
        );
        assert_eq!(
            fx.answer("q-bash", &[(0, &[1], None)], false).await,
            Err(AnswerRefusal::ChannelGone),
            "nothing holds the question"
        );
        assert_eq!(
            fx.pending().await,
            None,
            "a question nobody holds is dropped"
        );

        let mut keyboard_only = claude_bash();
        keyboard_only.id = "q-ko".into();
        keyboard_only.questions[0].options[0].keyboard_only = true;
        fx.ask(&keyboard_only).await;
        assert_eq!(
            fx.answer("q-ko", &[(0, &[1], None)], false).await,
            Err(AnswerRefusal::KeyboardOnly)
        );

        let mut unsupported = claude_bash();
        unsupported.id = "q-un".into();
        unsupported.channel = AnswerChannel::Unsupported;
        fx.ask(&unsupported).await;
        assert_eq!(
            fx.answer("q-un", &[(0, &[1], None)], false).await,
            Err(AnswerRefusal::Unsupported)
        );
    }

    /// Scenario: A held question answered with valid indices reaches the
    /// producer holding it as an `answered` reply naming the deck's labels and
    /// roles; the question clears and the card moves on to Thinking, in the
    /// daemon and in what it broadcasts.
    #[spec("question/answer/002")]
    #[tokio::test]
    async fn question_answer_002_a_held_answer_reaches_its_holder() {
        let fx = Fixture::start(AgentType::ClaudeCode).await;
        let mut events = fx.event_tx.subscribe();
        let held = fx.hold_ingested(&claude_bash()).await;
        assert_eq!(fx.status().await, SessionStatus::WaitingForInput);
        fx.answer("q-bash", &[(0, &[2], None)], true)
            .await
            .expect("answered");
        let reply = held.await.expect("the holder hears the answer");
        assert_eq!(reply.outcome, ReplyOutcome::Answered);
        assert_eq!(reply.question_id, "q-bash");
        assert_eq!(reply.answers[0].option_indices, vec![2]);
        assert_eq!(reply.answers[0].roles, vec![OptionRole::AllowAlways]);
        assert_eq!(
            reply.answers[0].labels,
            vec!["Yes, and switch to accept edits for this session"]
        );
        assert_eq!(fx.pending().await, None);
        assert_eq!(fx.status().await, SessionStatus::Thinking);
        let broadcast = loop {
            match events.recv().await {
                Ok(BroadcastMsg::Event(event)) if event.resolved_question_id().is_some() => {
                    break event;
                }
                Ok(_) => {}
                Err(_) => panic!("the deck's answered event is broadcast"),
            }
        };
        assert_eq!(broadcast.resolved_question_id(), Some("q-bash"));
        assert!(broadcast.is_daemon_synthetic());
    }

    /// Scenario: A Codex command approval answered by voice types the table's
    /// key — `p` for "don't ask again" — into the agent's terminal with no
    /// Enter. A two-question Codex form types one digit per question in
    /// question order. When the question changes between two keys, the second
    /// is never typed and the answer fails.
    #[spec("question/answer/003")]
    #[tokio::test]
    async fn question_answer_003_keys_are_typed_in_order_and_revalidated() {
        let fx = Fixture::start(AgentType::Codex).await;
        let approval = crate::question::codex_permission_request(
            "q-approve".into(),
            "Bash",
            Some("touch x".into()),
            Some("touch x"),
            1,
            None,
        );
        fx.ask_ingested(&approval).await;
        fx.answer("q-approve", &[(0, &[2], None)], true)
            .await
            .expect("answered by keys");
        assert!(fx.screen_shows("p").await, "the key reached the agent");
        assert_eq!(fx.pending().await, None);

        let form_input = serde_json::json!({"questions": [
            {"id": "colour", "question": "Which colour?", "options": [{"label": "Red"}, {"label": "Green"}]},
            {"id": "size", "question": "Which size?", "options": [{"label": "Small"}, {"label": "Large"}, {"label": "Huge"}]}
        ]});
        let form = crate::question::codex_request_user_input(
            Some("call_form1"),
            Some(&form_input),
            1,
            None,
        )
        .unwrap();
        fx.ask_ingested(&form).await;
        fx.answer("call_form1", &[(1, &[3], None), (0, &[2], None)], false)
            .await
            .expect("answered by keys");
        assert!(
            fx.screen_shows("p23").await,
            "one digit per question, in order"
        );

        let mut second = form.clone();
        second.id = "call_form2".into();
        fx.ask_ingested(&second).await;
        let answering = {
            let registry = fx.registry.clone();
            let state = fx.state.clone();
            let event_tx = fx.event_tx.clone();
            let agent_id = fx.agent_id.clone();
            tokio::spawn(async move {
                answer_question(
                    &registry,
                    &state,
                    &event_tx,
                    &agent_id,
                    "call_form2",
                    &[
                        QuestionAnswer {
                            question_index: 0,
                            option_indices: vec![1],
                            text: None,
                        },
                        QuestionAnswer {
                            question_index: 1,
                            option_indices: vec![1],
                            text: None,
                        },
                    ],
                    false,
                )
                .await
            })
        };
        assert!(fx.screen_shows("p231").await, "the first key went in");
        fx.state
            .write()
            .await
            .clear_pending_question(PANE, "call_form2");
        assert!(matches!(
            answering.await.unwrap(),
            Err(AnswerRefusal::WriteFailed { .. })
        ));
        assert!(
            !fx.screen_shows_within("p2311", ANSWER_KEY_GAP * 2).await,
            "the second key must not reach a question that changed"
        );
    }

    /// PRD #211 (audit B3): an Antigravity stand-in that draws `question`'s
    /// menu as a Clean frame, then, once `go` exists, replaces its screen
    /// with no hook and echoes what it is sent.
    async fn antigravity_menu_fixture(
        question: &PendingQuestion,
        dir: &std::path::Path,
    ) -> (Fixture, std::path::PathBuf) {
        antigravity_menu_fixture_replaced_by(question, dir, "").await
    }

    /// [`antigravity_menu_fixture`], whose replacement screen is `rows`, one
    /// per line, then `changed`.
    async fn antigravity_menu_fixture_replaced_by(
        question: &PendingQuestion,
        dir: &std::path::Path,
        rows: &str,
    ) -> (Fixture, std::path::PathBuf) {
        let go = dir.join("go");
        let mut frame = String::from("\x1b[2J\x1b[H");
        if let Some(detail) = question.tool.as_ref().and_then(|t| t.detail.as_deref()) {
            frame.push_str(&format!("{detail}\r\n"));
        }
        for option in &question.questions[0].options {
            frame.push_str(&format!("{}. {}\r\n", option.index, option.label));
        }
        frame.push_str(&format!("{}\r\n", "\u{2500}".repeat(80)));
        let script = dir.join("agy-menu.sh");
        std::fs::write(
            &script,
            "printf '%s' \"$AGY_FRAME\"\nwhile [ ! -e \"$AGY_GO\" ]; do sleep 0.02; done\nprintf '\\033[2J\\033[H%schanged\\r\\n' \"$AGY_AFTER\"\nexec cat\n",
        )
        .unwrap();
        let registry = Arc::new(AgentPtyRegistry::new());
        let command = format!("/bin/sh {}", script.display());
        let agent_id = registry
            .spawn_agent(SpawnOptions {
                command: Some(&command),
                env: vec![
                    (DOT_AGENT_DECK_PANE_ID.to_string(), PANE.to_string()),
                    ("AGY_FRAME".to_string(), frame),
                    ("AGY_GO".to_string(), go.display().to_string()),
                    ("AGY_AFTER".to_string(), rows.to_string()),
                ],
                agent_type: Some(AgentType::Antigravity),
                ..SpawnOptions::default()
            })
            .expect("spawn the stand-in agent");
        let state: SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        state.write().await.register_pane(PANE.to_string());
        let (event_tx, _rx) = broadcast::channel(64);
        let fx = Fixture {
            registry,
            state,
            event_tx,
            agent_id,
        };
        let mut start = fx.event(EventType::SessionStart);
        start.agent_type = AgentType::Antigravity;
        fx.state.write().await.apply_event(start);
        let label = question.questions[0].options[0].label.clone();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !fx
            .registry
            .screen_rows(&fx.agent_id)
            .is_some_and(|rows| rows.iter().any(|row| row.contains(&label)))
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the stand-in's menu never read as a Clean screen"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let mut ask = fx.event(EventType::PermissionRequest);
        ask.agent_type = AgentType::Antigravity;
        ask.set_question(question);
        crate::daemon::ingest_event(&fx.state, &fx.event_tx, &fx.registry, ask).await;
        (fx, go)
    }

    fn antigravity_command_question() -> PendingQuestion {
        crate::question::antigravity_permission(
            "q-agy-screen".into(),
            "Approve Bash: rm -f probe.txt",
            Some(&crate::question::AntigravityCall {
                tool: "run_command",
                use_id: Some("call-1"),
                subject: "rm -f probe.txt",
            }),
            1,
            Some((1, 5, 9)),
        )
        .expect("a bound question")
    }

    /// Scenario: an Antigravity permission menu is on the pane's screen and
    /// the deck has checked it, under the writer and the question lifecycle,
    /// before typing a grant. Before the key reaches the terminal the screen
    /// changes with no hook; the grant is then refused and no answer byte
    /// reaches the pane. With no change, the same grant is typed.
    #[tokio::test]
    async fn an_antigravity_grant_is_not_typed_into_a_screen_that_changed_after_its_check() {
        for change in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let question = antigravity_command_question();
            let grant = question.questions[0].options[0].index;
            let (fx, go) = antigravity_menu_fixture(&question, dir.path()).await;
            let (reached, resume) = fx
                .registry
                .question_answers()
                .arm_barrier("answer_keys:revalidated");
            let answering = fx.answer_task("q-agy-screen", vec![one(0, grant)], false);
            reached.await.expect("the grant's screen was checked");
            if change {
                std::fs::write(&go, b"").unwrap();
                assert!(
                    fx.screen_shows_within("changed", Duration::from_secs(5))
                        .await,
                    "the stand-in replaced its screen"
                );
                // Let the reader take the redraw into the evidence state.
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            resume.send(()).unwrap();
            let outcome = answering.await.unwrap();
            let typed = fx
                .screen_shows_within(&format!("changed\r\n{grant}"), Duration::from_millis(500))
                .await;
            if change {
                assert!(
                    matches!(outcome, Err(AnswerRefusal::WriteFailed { .. })),
                    "a grant into a changed screen: {outcome:?}"
                );
                assert!(!typed, "an answer byte reached the changed screen");
                let bytes = fx.registry.snapshot(&fx.agent_id).unwrap();
                assert!(
                    !String::from_utf8_lossy(&bytes)
                        .rsplit("changed")
                        .next()
                        .unwrap_or_default()
                        .contains(&grant.to_string()),
                    "no answer byte followed the change"
                );
            } else {
                assert_eq!(
                    outcome,
                    Ok(()),
                    "the grant into the screen it was checked against"
                );
            }
        }
    }

    fn antigravity_creation_question() -> PendingQuestion {
        crate::question::antigravity_permission(
            "q-agy-screen".into(),
            "Approve Edit: Write: /work/probe.txt",
            Some(&crate::question::AntigravityCall {
                tool: "write_file",
                use_id: Some("call-2"),
                subject: "/work/probe.txt",
            }),
            1,
            Some((1, 5, 9)),
        )
        .expect("a bound question")
    }

    /// The command menu `agy` 1.5.9 draws over `rm -f probe.txt`, one row
    /// per line: there `2` always allows the command in this conversation.
    const AGY_COMMAND_MENU: &str = "Requesting permission for:\r\n   rm -f probe.txt\r\nRun this command?\r\n> 1. Yes, run command\r\n  2. Yes, and always allow in this conversation for commands that start with 'rm -f probe.txt'\r\n  3. Yes, and always allow for commands that start with 'rm -f probe.txt' (Persist to settings.json)\r\n  4. No, cancel\r\n";

    /// The digit `question`'s deny (`true`) or first grant types.
    fn antigravity_digit(question: &PendingQuestion, deny: bool) -> u32 {
        question.questions[0]
            .options
            .iter()
            .find(|o| (o.role == crate::question::OptionRole::Deny) == deny)
            .expect("the option")
            .index
    }

    /// What the pane showed after the stand-in's first menu (its rule row)
    /// and before its replacement screen, and what it showed after the
    /// replacement's `changed` marker: the terminal echoes a key where it is
    /// typed. Call once `changed` is on screen.
    fn echoed_around_change(fx: &Fixture) -> (String, String) {
        let bytes = fx.registry.snapshot(&fx.agent_id).unwrap();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let rule = text.rfind('\u{2500}').expect("the stand-in drew its menu");
        let menu_end = rule + text[rule..].find('\n').expect("the rule row ends") + 1;
        let tail = &text[menu_end..];
        let redraw = tail.find("\x1b[2J").unwrap_or(tail.len());
        let after = tail.rsplit("changed").next().unwrap_or_default();
        (tail[..redraw].to_string(), after.to_string())
    }

    /// Scenario: an Antigravity permission menu is on the pane's screen, the
    /// deck has checked it and queued one digit, and the PTY writer thread
    /// has passed its own check of the question and the frame and stopped
    /// just before writing. While it is stopped the agent replaces its screen
    /// with no hook: a grant's command menu with plain text, or a file
    /// creation's menu, whose deny digit `2`, with the command menu that reads
    /// `2` as "always allow". Neither digit is written, and the answer is
    /// refused. With the output lock taken by something else at that moment,
    /// the grant is refused at once rather than waited for. With no change,
    /// each digit is typed.
    #[tokio::test]
    async fn an_antigravity_digit_is_not_typed_when_the_screen_moves_after_the_pty_thread_s_check()
    {
        use crate::agent_pty::PtyWritePause;
        // (case, the question, deny, the replacement, hold the output lock)
        type Case = (
            &'static str,
            fn() -> PendingQuestion,
            bool,
            Option<&'static str>,
            bool,
        );
        let cases: [Case; 5] = [
            (
                "grant, screen moved",
                antigravity_command_question,
                false,
                Some(""),
                false,
            ),
            (
                "creation deny, command menu drawn",
                antigravity_creation_question,
                true,
                Some(AGY_COMMAND_MENU),
                false,
            ),
            (
                "grant, output lock held",
                antigravity_command_question,
                false,
                None,
                true,
            ),
            (
                "grant, unchanged",
                antigravity_command_question,
                false,
                None,
                false,
            ),
            (
                "creation deny, unchanged",
                antigravity_creation_question,
                true,
                None,
                false,
            ),
        ];
        for (case, question, deny, replacement, hold_lock) in cases {
            let dir = tempfile::tempdir().unwrap();
            let question = question();
            let digit = antigravity_digit(&question, deny);
            let (fx, go) = antigravity_menu_fixture_replaced_by(
                &question,
                dir.path(),
                replacement.unwrap_or(""),
            )
            .await;
            let (reached, resume) = fx
                .registry
                .pause_next_pty_write_for_test(PANE, PtyWritePause::BeforeWrite);
            let answering = fx.answer_task("q-agy-screen", vec![one(0, digit)], false);
            tokio::task::spawn_blocking(move || reached.recv_timeout(Duration::from_secs(10)))
                .await
                .unwrap()
                .unwrap_or_else(|_| panic!("{case}: the PTY thread reached its write"));
            if replacement.is_some() {
                std::fs::write(&go, b"").unwrap();
                assert!(
                    fx.screen_shows_within("changed", Duration::from_secs(5))
                        .await,
                    "{case}: the stand-in replaced its screen"
                );
                // Let the reader take the redraw into the evidence state.
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let held = hold_lock.then(|| fx.registry.hold_output_lock_for_test(&fx.agent_id));
            resume.send(()).unwrap();
            let outcome = tokio::time::timeout(Duration::from_secs(5), answering)
                .await
                .unwrap_or_else(|_| panic!("{case}: the answer waited at the commit"))
                .unwrap();
            drop(held);
            let refused = replacement.is_some() || hold_lock;
            if refused {
                assert!(
                    matches!(outcome, Err(AnswerRefusal::WriteFailed { .. })),
                    "{case}: {outcome:?}"
                );
            } else {
                assert_eq!(outcome, Ok(()), "{case}");
            }
            // Mark the end of what the pane echoed for the key.
            std::fs::write(&go, b"").unwrap();
            assert!(fx.screen_shows("changed").await, "{case}");
            tokio::time::sleep(Duration::from_millis(300)).await;
            let (before, after) = echoed_around_change(&fx);
            let digit = digit.to_string();
            if refused {
                assert!(
                    !before.contains(&digit) && !after.contains(&digit),
                    "{case}: no answer byte reached the pane: {before:?} / {after:?}"
                );
            } else {
                // The terminal echoes the key where it was typed.
                assert!(
                    before.contains(&digit),
                    "{case}: the digit was typed into the menu: {before:?} / {after:?}"
                );
            }
        }
    }

    /// Scenario: an Antigravity menu is on the pane's screen and its input is
    /// held behind a closed fence, as while a probe runs. A grant and a file
    /// creation's deny are each refused at once rather than held for later,
    /// when the menu they were checked against may be gone; the fence holds
    /// nothing, and after it is released no digit reaches the pane.
    #[tokio::test]
    async fn an_antigravity_grant_or_deny_is_not_held_behind_a_fence() {
        for (case, question, deny) in [
            (
                "grant",
                antigravity_command_question as fn() -> PendingQuestion,
                false,
            ),
            ("creation deny", antigravity_creation_question, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let question = question();
            let digit = antigravity_digit(&question, deny);
            let (fx, go) = antigravity_menu_fixture(&question, dir.path()).await;
            fx.fence();
            let outcome = tokio::time::timeout(
                Duration::from_secs(5),
                fx.answer_task("q-agy-screen", vec![one(0, digit)], false),
            )
            .await
            .unwrap_or_else(|_| panic!("{case}: the answer waited behind the fence"))
            .unwrap();
            assert!(
                matches!(&outcome, Err(AnswerRefusal::WriteFailed { detail }) if detail == crate::agent_pty::ANSWER_SCREEN_NOT_HELD),
                "{case}: {outcome:?}"
            );
            let (gate, _) = fx.registry.composer_fence(&fx.agent_id).unwrap();
            assert_eq!(gate.status().held_ops, 0, "{case}: nothing is held");
            fx.release().await;
            std::fs::write(&go, b"").unwrap();
            assert!(fx.screen_shows("changed").await, "{case}");
            tokio::time::sleep(Duration::from_millis(300)).await;
            let (before, after) = echoed_around_change(&fx);
            let digit = digit.to_string();
            assert!(
                !before.contains(&digit) && !after.contains(&digit),
                "{case}: a digit reached the pane after the release: {before:?} / {after:?}"
            );
            assert_eq!(
                fx.pending().await.as_deref(),
                Some("q-agy-screen"),
                "{case}: the question is still the keyboard's"
            );
        }
    }

    fn one(question_index: u32, option: u32) -> QuestionAnswer {
        QuestionAnswer {
            question_index,
            option_indices: vec![option],
            text: None,
        }
    }

    fn codex_form(id: &str) -> PendingQuestion {
        let input = serde_json::json!({"questions": [
            {"id": "colour", "question": "Which colour?", "options": [{"label": "Red"}, {"label": "Green"}]},
            {"id": "size", "question": "Which size?", "options": [{"label": "Small"}, {"label": "Large"}]}
        ]});
        crate::question::codex_request_user_input(Some(id), Some(&input), 1, None).unwrap()
    }

    /// Scenario: A Codex prompt is waiting and the user starts answering it at
    /// the keyboard. A voice answer that would type keys into that pane is then
    /// refused with "finish it by keyboard" and types nothing — for a form
    /// (whose on-screen position the deck cannot see) and for a permission
    /// prompt alike. Keys the user typed BEFORE the question arrived do not
    /// count.
    #[spec("question/answer/006")]
    #[tokio::test]
    async fn question_answer_006_keys_refused_once_the_keyboard_has_started() {
        let fx = Fixture::start(AgentType::Codex).await;
        // Typed before the question: not a reason to refuse.
        fx.registry.note_user_input(PANE);
        tokio::time::sleep(Duration::from_millis(5)).await;
        fx.ask_ingested(&codex_form("call_kb1")).await;
        fx.registry.note_user_input(PANE);
        assert_eq!(
            fx.answer("call_kb1", &[(0, &[1], None), (1, &[2], None)], false)
                .await,
            Err(AnswerRefusal::KeyboardStarted)
        );
        assert!(
            !fx.screen_shows_within("1", Duration::from_millis(300))
                .await,
            "no key was typed"
        );
        assert_eq!(
            fx.pending().await.as_deref(),
            Some("call_kb1"),
            "the question is still the keyboard's to finish"
        );

        let approval = crate::question::codex_permission_request(
            "q-kb-approve".into(),
            "Bash",
            Some("touch x".into()),
            Some("touch x"),
            1,
            None,
        );
        fx.ask_ingested(&approval).await;
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert!(
            fx.answer("q-kb-approve", &[(0, &[1], None)], false)
                .await
                .is_ok(),
            "keys typed before this question do not refuse it"
        );
        assert!(fx.screen_shows("1").await);

        let mut again = approval.clone();
        again.id = "q-kb-approve-2".into();
        fx.ask_ingested(&again).await;
        fx.registry.note_user_input(PANE);
        assert_eq!(
            fx.answer("q-kb-approve-2", &[(0, &[2], None)], true).await,
            Err(AnswerRefusal::KeyboardStarted)
        );
        assert!(
            !fx.screen_shows_within("p", Duration::from_millis(300))
                .await
        );
    }

    /// Scenario: Two clients answer the same pending question at the same
    /// moment. Exactly one answer reaches the agent — one key typed for a keys
    /// question, one reply for a held one — and the other is refused. A question
    /// the deck already answered is refused if it shows up again under the same
    /// id.
    #[spec("question/answer/007")]
    #[tokio::test]
    async fn question_answer_007_simultaneous_answers_emit_once() {
        let fx = Fixture::start(AgentType::Codex).await;
        let approval = crate::question::codex_permission_request(
            "q-race".into(),
            "Bash",
            Some("touch x".into()),
            Some("touch x"),
            1,
            None,
        );
        fx.ask_ingested(&approval).await;
        let a = fx.answer_task("q-race", vec![one(0, 2)], true);
        let b = fx.answer_task("q-race", vec![one(0, 2)], true);
        let (a, b) = (a.await.unwrap(), b.await.unwrap());
        assert_eq!(
            [a.is_ok(), b.is_ok()].iter().filter(|ok| **ok).count(),
            1,
            "{a:?} {b:?}"
        );
        assert!(fx.screen_shows("p").await);
        assert!(
            !fx.screen_shows_within("pp", Duration::from_millis(600))
                .await,
            "the key was typed once"
        );
        // The same id again: the deck answered it already.
        fx.ask(&approval).await;
        assert_eq!(
            fx.answer("q-race", &[(0, &[1], None)], false).await,
            Err(AnswerRefusal::Stale { current_id: None })
        );

        let fx = Fixture::start(AgentType::ClaudeCode).await;
        let mut held = fx.hold_ingested(&claude_bash()).await;
        let a = fx.answer_task("q-bash", vec![one(0, 1)], false);
        let b = fx.answer_task("q-bash", vec![one(0, 1)], false);
        let (a, b) = (a.await.unwrap(), b.await.unwrap());
        assert_eq!(
            [a.is_ok(), b.is_ok()].iter().filter(|ok| **ok).count(),
            1,
            "{a:?} {b:?}"
        );
        let reply = (&mut held).await.expect("one answer");
        assert_eq!(reply.outcome, ReplyOutcome::Answered);
    }

    /// Scenario: The deck is typing a Codex form's answer one digit per
    /// question when the user types into the pane between two digits. The deck
    /// stops, the refusal says to finish by keyboard, and the question stays
    /// pending but is marked keyboard-only, so no client offers to answer the
    /// half-answered form again: the change is broadcast at a new revision, so
    /// a client folding the daemon's events sees it at once, and a voice answer
    /// another client was counting down for the old revision is called off.
    #[spec("question/answer/008")]
    #[tokio::test]
    async fn question_answer_008_a_partly_typed_answer_leaves_the_question_keyboard_only() {
        let fx = Fixture::start(AgentType::Codex).await;
        // A client attached to the daemon: it folds every broadcast event into
        // its own state, as the TUI and the desktop's agent view do.
        let mut events = fx.event_tx.subscribe();
        let mut client = crate::state::AppState::default();
        client.register_pane(PANE.to_string());
        let mut start = fx.event(EventType::SessionStart);
        start.agent_type = AgentType::Codex;
        client.apply_event(start);
        fx.ask_ingested(&codex_form("call_half")).await;
        let asked = fx.pending_question().await.expect("pending").revision;
        let answering = fx.answer_task("call_half", vec![one(0, 2), one(1, 1)], false);
        assert!(fx.screen_shows("2").await, "the first key went in");
        // Inside the gap before the second key, and after the deck's own key.
        tokio::time::sleep(ANSWER_KEY_GAP / 4).await;
        fx.registry.note_user_input(PANE);
        assert_eq!(
            answering.await.unwrap(),
            Err(AnswerRefusal::KeyboardStarted)
        );
        assert!(
            !fx.screen_shows_within("21", ANSWER_KEY_GAP * 2).await,
            "the second key was not typed"
        );
        let question = fx.pending_question().await.expect("still pending");
        assert_eq!(question.id, "call_half");
        assert_eq!(question.channel, AnswerChannel::Unsupported);
        assert_ne!(
            question.revision, asked,
            "keyboard-only is another question for a client's staleness check"
        );
        while let Ok(msg) = events.try_recv() {
            if let BroadcastMsg::Event(event) = msg {
                client.apply_event(event);
            }
        }
        let seen = client
            .pending_question_on_pane(PANE)
            .expect("the client still shows the question");
        assert_eq!(seen.id, "call_half");
        assert_eq!(
            seen.channel,
            AnswerChannel::Unsupported,
            "the client is told the question is keyboard-only"
        );
        assert!(!seen.has_answerable_option());
        assert_eq!(seen.revision, question.revision);
        assert_eq!(
            client.sessions[SESSION].status,
            SessionStatus::WaitingForInput,
            "the card still waits on the question"
        );
        assert_eq!(
            fx.answer("call_half", &[(0, &[2], None), (1, &[1], None)], false)
                .await,
            Err(AnswerRefusal::Stale { current_id: None }),
            "the deck does not answer a form it half-typed"
        );
    }

    /// Scenario: An agent's question is answered and, after the daemon has
    /// checked the answer but before it is delivered, the same question id is
    /// registered again — a new hold for a held question, new content for one
    /// answered by keys. The answer is refused as stale and reaches nothing: the
    /// replacement stays pending and held, and its own answer later reaches it.
    /// An answer naming a revision that is no longer pending, or naming none,
    /// is refused before anything is checked, and a repeat of the pending
    /// question keeps its revision.
    #[spec("question/answer/010")]
    #[tokio::test]
    async fn question_answer_010_an_answer_is_bound_to_the_revision_it_was_checked_against() {
        // Held: a same-id hold replaces the first between validation and
        // delivery.
        let fx = Fixture::start(AgentType::ClaudeCode).await;
        let mut first = fx.hold_ingested(&claude_bash()).await;
        let first_revision = fx.pending_question().await.unwrap().revision;
        assert!(first_revision.is_some(), "the daemon stamps a revision");
        fx.ask_ingested(&claude_bash()).await;
        assert_eq!(
            fx.pending_question().await.unwrap().revision,
            first_revision,
            "a repeat of the pending question keeps its revision"
        );
        let (reached, resume) = fx
            .registry
            .question_answers()
            .arm_barrier("answer_question:validated");
        let answering = fx.answer_task("q-bash", vec![one(0, 1)], false);
        reached.await.unwrap();
        let mut second = fx.hold_ingested(&claude_bash()).await;
        let second_revision = fx.pending_question().await.unwrap().revision;
        assert_ne!(second_revision, first_revision);
        resume.send(()).unwrap();
        assert!(
            matches!(answering.await.unwrap(), Err(AnswerRefusal::Stale { .. })),
            "the answer was checked against the replaced registration"
        );
        let superseded = (&mut first).await.expect("the first holder is let go");
        assert_eq!(superseded.outcome, ReplyOutcome::Released);
        assert!(fx.registry.question_holds().is_held(PANE, "q-bash"));
        assert_eq!(
            fx.pending_question().await.unwrap().revision,
            second_revision,
            "the replacement is still pending"
        );
        // A request naming no revision cannot say which registration it was
        // worked out against, so it is refused too (PR #1698 review).
        assert_eq!(
            answer_question_at(
                &fx.registry,
                &fx.state,
                &fx.event_tx,
                &fx.agent_id,
                "q-bash",
                None,
                &[one(0, 1)],
                false,
            )
            .await,
            Err(AnswerRefusal::Stale {
                current_id: Some("q-bash".into())
            })
        );
        // A client that read the old revision is refused at the request.
        assert_eq!(
            answer_question_at(
                &fx.registry,
                &fx.state,
                &fx.event_tx,
                &fx.agent_id,
                "q-bash",
                first_revision,
                &[one(0, 1)],
                false,
            )
            .await,
            Err(AnswerRefusal::Stale {
                current_id: Some("q-bash".into())
            })
        );
        answer_question_at(
            &fx.registry,
            &fx.state,
            &fx.event_tx,
            &fx.agent_id,
            "q-bash",
            second_revision,
            &[one(0, 1)],
            false,
        )
        .await
        .expect("the replacement's own answer");
        let reply = (&mut second).await.expect("the replacement hears it");
        assert_eq!(reply.outcome, ReplyOutcome::Answered);

        // Keys: the same id raised again with other content.
        let fx = Fixture::start(AgentType::Codex).await;
        let approval = crate::question::codex_permission_request(
            "q-swap".into(),
            "Bash",
            Some("touch x".into()),
            Some("touch x"),
            1,
            None,
        );
        fx.ask_ingested(&approval).await;
        let (reached, resume) = fx
            .registry
            .question_answers()
            .arm_barrier("answer_question:validated");
        let answering = fx.answer_task("q-swap", vec![one(0, 1)], false);
        reached.await.unwrap();
        let mut swapped = approval.clone();
        swapped.tool.as_mut().unwrap().detail = Some("rm -rf build".into());
        fx.ask_ingested(&swapped).await;
        resume.send(()).unwrap();
        assert_eq!(
            answering.await.unwrap(),
            Err(AnswerRefusal::Stale {
                current_id: Some("q-swap".into())
            })
        );
        assert!(
            !fx.screen_shows_within("1", Duration::from_millis(300))
                .await,
            "no key reached the replaced prompt"
        );
        assert_eq!(fx.pending().await.as_deref(), Some("q-swap"));
    }

    /// Scenario: The deck is typing a Codex form's answer when, the instant the
    /// first digit is written and before the deck goes on, the user presses a
    /// key in the pane. The next digit is refused with "finish it by keyboard"
    /// and never typed: the deck's own digit is told apart from the user's key
    /// by an input sequence number recorded with the write, not by a clock read
    /// afterwards.
    #[spec("question/answer/011")]
    #[tokio::test]
    async fn question_answer_011_a_keystroke_right_after_the_deck_s_key_is_not_mistaken_for_it() {
        let fx = Fixture::start(AgentType::Codex).await;
        fx.ask_ingested(&codex_form("call_seq")).await;
        let (reached, resume) = fx
            .registry
            .question_answers()
            .arm_barrier("answer_question:key_written");
        let answering = fx.answer_task("call_seq", vec![one(0, 2), one(1, 1)], false);
        reached.await.unwrap();
        assert!(fx.screen_shows("2").await, "the first key went in");
        fx.registry.note_user_input(PANE);
        resume.send(()).unwrap();
        assert_eq!(
            answering.await.unwrap(),
            Err(AnswerRefusal::KeyboardStarted)
        );
        assert!(
            !fx.screen_shows_within("21", ANSWER_KEY_GAP * 2).await,
            "the second key was not typed"
        );
        assert_eq!(
            fx.pending_question().await.unwrap().channel,
            AnswerChannel::Unsupported
        );
    }

    /// Scenario: The deck is typing a Codex form's answer and has just checked
    /// that the form is still the pending question when an event replacing the
    /// form arrives — the same id with other questions — or one that clears it.
    /// That event waits until the deck's digit is queued for the terminal. The
    /// digit is then either written after passing the terminal's check, or —
    /// when the change reaches that check first — not typed at all and the
    /// answer refused as stale; either way the deck's next digit is never
    /// typed into the changed prompt.
    #[spec("question/answer/012")]
    #[tokio::test]
    async fn question_answer_012_no_question_change_lands_between_a_key_s_check_and_its_queueing() {
        for clear in [false, true] {
            let fx = Fixture::start(AgentType::Codex).await;
            let form = codex_form("call_r2");
            fx.ask_ingested(&form).await;
            let checked = fx.pending_question().await.unwrap().revision;
            let (reached, resume) = fx
                .registry
                .question_answers()
                .arm_barrier("answer_keys:revalidated");
            let answering = fx.answer_task("call_r2", vec![one(0, 2), one(1, 1)], false);
            reached.await.expect("the first key was revalidated");
            let change = if clear {
                fx.event(EventType::Idle)
            } else {
                let mut replaced = form.clone();
                replaced.questions[0].prompt = "Which shade?".into();
                let mut event = fx.event(EventType::PermissionRequest);
                event.set_question(&replaced);
                event
            };
            let changing = fx.ingest_task(change);
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(
                !changing.is_finished(),
                "the change was applied between the key's check and its queueing"
            );
            assert_eq!(
                fx.pending_question().await.unwrap().revision,
                checked,
                "nothing changed the question while the key was being committed"
            );
            resume.send(()).unwrap();
            changing.await.unwrap();
            let refused = answering.await.unwrap();
            if fx
                .screen_shows_within("2", Duration::from_millis(500))
                .await
            {
                assert!(
                    matches!(refused, Err(AnswerRefusal::WriteFailed { .. })),
                    "the checked key was typed, the next refused: {refused:?}"
                );
            } else {
                assert!(
                    matches!(refused, Err(AnswerRefusal::Stale { .. })),
                    "the checked key was dropped unwritten: {refused:?}"
                );
            }
            assert!(
                !fx.screen_shows_within("21", ANSWER_KEY_GAP * 2).await,
                "no key reached the changed prompt"
            );
            let now = fx.pending_question().await;
            if clear {
                assert_eq!(now, None);
            } else {
                let now = now.expect("the replacement is pending");
                assert_ne!(now.revision, checked);
                assert_eq!(now.questions[0].prompt, "Which shade?");
                assert_ne!(
                    now.channel,
                    AnswerChannel::Unsupported,
                    "the replacement is not the half-typed form"
                );
            }
        }
    }

    /// Scenario: The deck has checked a Codex form and queued its first digit
    /// for the terminal, but the terminal has not taken it yet. An event
    /// replacing the form — the same id with other questions — or one clearing
    /// it is applied in that gap. The digit is then dropped instead of typed,
    /// the answer is refused as stale, and nothing reaches the pane; with no
    /// change in the gap the same queued digit is typed as usual.
    #[spec("question/answer/013")]
    #[tokio::test]
    async fn question_answer_013_a_queued_key_is_dropped_when_its_question_changes_first() {
        for change in ["none", "replace", "clear"] {
            let fx = Fixture::start(AgentType::Codex).await;
            let form = codex_form("call_t1");
            fx.ask_ingested(&form).await;
            let checked = fx.pending_question().await.unwrap().revision;
            let (reached, resume) = fx
                .registry
                .question_answers()
                .arm_barrier(crate::agent_pty::ANSWER_KEY_ON_PTY_THREAD);
            let answering = fx.answer_task("call_t1", vec![one(0, 2), one(1, 1)], false);
            reached
                .await
                .expect("the PTY thread reached the queued key");
            let event = match change {
                "none" => None,
                "clear" => Some(fx.event(EventType::Idle)),
                _ => {
                    let mut replaced = form.clone();
                    replaced.questions[0].prompt = "Which shade?".into();
                    let mut event = fx.event(EventType::PermissionRequest);
                    event.set_question(&replaced);
                    Some(event)
                }
            };
            if let Some(event) = event {
                // Not held behind the queued key: the lifecycle was released
                // when it was queued.
                tokio::time::timeout(Duration::from_secs(5), fx.ingest_task(event))
                    .await
                    .expect("the change is ingested while the key waits on the PTY thread")
                    .unwrap();
            }
            resume.send(()).unwrap();
            let outcome = answering.await.unwrap();
            match change {
                "none" => {
                    assert_eq!(outcome, Ok(()), "{change}");
                    assert!(fx.screen_shows("21").await, "both keys were typed");
                }
                "clear" => {
                    assert_eq!(outcome, Err(AnswerRefusal::Stale { current_id: None }));
                    assert_eq!(fx.pending_question().await, None);
                }
                _ => {
                    assert_eq!(
                        outcome,
                        Err(AnswerRefusal::Stale {
                            current_id: Some("call_t1".into())
                        })
                    );
                    let now = fx.pending_question().await.expect("the replacement");
                    assert_ne!(now.revision, checked);
                    assert_ne!(now.channel, AnswerChannel::Unsupported);
                }
            }
            if change != "none" {
                assert!(
                    !fx.screen_shows_within("2", Duration::from_millis(500))
                        .await,
                    "{change}: the queued key was not typed into the changed prompt"
                );
            }
        }
    }

    /// Scenario: On an ordinary daemon pane, the deck has checked a Codex form
    /// and is about to queue its first digit when an Idle event arrives that
    /// names the agent's session but no pane. It resolves to the session's pane,
    /// so it waits for the deck's digit to be queued exactly as an event naming
    /// the pane would. Once applied it changes nothing: a pane-less report is
    /// admitted only as an outside agent's, which reaches no card of a deck
    /// agent spawned on a pane, so the question stays pending, both digits are
    /// typed and the answer is sent. The same event leaves a held question's
    /// producer holding.
    #[spec("question/answer/014")]
    #[tokio::test]
    async fn question_answer_014_an_event_naming_no_pane_waits_for_its_session_s_pane() {
        let fx = Fixture::start_unmanaged(AgentType::Codex).await;
        fx.ask_ingested(&codex_form("call_t2")).await;
        let checked = fx.pending_question().await.unwrap().revision;
        let (reached, resume) = fx
            .registry
            .question_answers()
            .arm_barrier("answer_keys:revalidated");
        let answering = fx.answer_task("call_t2", vec![one(0, 2), one(1, 1)], false);
        reached.await.expect("the first key was revalidated");
        let clearing = fx.ingest_task(fx.paneless(EventType::Idle));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            !clearing.is_finished(),
            "the pane-less event was applied between the key's check and its queueing"
        );
        assert_eq!(
            fx.pending_question().await.unwrap().revision,
            checked,
            "nothing changed the question while the key was being committed"
        );
        resume.send(()).unwrap();
        clearing.await.unwrap();
        // PRD #1631 port: issue #601 (on `main` since #1559, after PRD #1631's
        // branch point) admits a pane-less report from an agent spawned on a
        // pane only as an outside agent's, and an outside report reaches no
        // proven card — so it cannot clear the pane's question, which is what
        // this test asserted on PRD #1631's base.
        assert_eq!(
            fx.pending_question().await.map(|q| q.revision),
            Some(checked),
            "a pane-less report reaches no question of a deck agent on a pane"
        );
        assert_eq!(answering.await.unwrap(), Ok(()));
        assert!(
            fx.screen_shows_within("21", ANSWER_KEY_GAP * 4).await,
            "both digits were typed"
        );

        // A held question's producer is not let go by a pane-less report.
        let fx = Fixture::start_unmanaged(AgentType::ClaudeCode).await;
        let mut held = fx.hold_ingested(&claude_bash()).await;
        fx.ingest_task(fx.paneless(EventType::Idle)).await.unwrap();
        assert_eq!(fx.pending().await.as_deref(), Some("q-bash"));
        assert!(fx.registry.question_holds().is_held(PANE, "q-bash"));
        assert!(held.try_recv().is_err(), "the holder has heard nothing");
    }

    /// Scenario: An Idle event names a session but no pane, and when it arrives
    /// that session has no pane yet. Before it is applied, the session's agent
    /// starts the session on a pane while that pane's question transition is
    /// in progress. The Idle is then applied only after that
    /// transition ends, as an event naming the pane would be.
    #[spec("question/answer/015")]
    #[tokio::test]
    async fn question_answer_015_an_event_naming_no_pane_follows_its_session_onto_a_pane() {
        const LATE: &str = "question-answer-late-session";
        let fx = Fixture::start_unmanaged(AgentType::Codex).await;
        // Setup: the pane's own session would adopt the late one's frame.
        fx.state.write().await.sessions.remove(SESSION);
        let mut start = fx.paneless(EventType::SessionStart);
        start.session_id = LATE.into();
        fx.ingest_task(start).await.unwrap();
        assert_eq!(fx.state.read().await.session_pane(LATE), None);
        let (reached, resume) = fx
            .registry
            .question_answers()
            .arm_barrier("ingest:paneless_resolved");
        let mut idle = fx.paneless(EventType::Idle);
        idle.session_id = LATE.into();
        let idling = fx.ingest_task(idle);
        reached
            .await
            .expect("the Idle resolved its session to no pane");
        // A question transition on the pane, during which the session moves
        // onto it.
        let lifecycle = fx.registry.question_answers().lock_lifecycle(PANE).await;
        let mut moving = fx.event(EventType::SessionStart);
        moving.session_id = LATE.into();
        assert!(
            crate::daemon::ingest_event_in_lifecycle(
                &fx.state,
                &fx.event_tx,
                &fx.registry,
                &lifecycle,
                moving,
                None,
                |_| false,
            )
            .await
        );
        assert_eq!(
            fx.state.read().await.session_pane(LATE).as_deref(),
            Some(PANE),
            "the session moved onto the pane"
        );
        resume.send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            !idling.is_finished(),
            "the Idle was applied to the pane's session during its question transition"
        );
        drop(lifecycle);
        tokio::time::timeout(Duration::from_secs(5), idling)
            .await
            .expect("the Idle is applied once the transition ends")
            .unwrap();
        assert_eq!(
            fx.state.read().await.sessions[LATE].status,
            SessionStatus::Idle
        );
    }

    /// A Codex question with one multiple-choice question, answered by a
    /// single key.
    fn codex_single(id: &str, prompt: &str) -> PendingQuestion {
        let input = serde_json::json!({"questions": [
            {"id": "colour", "question": prompt, "options": [{"label": "Red"}, {"label": "Green"}]}
        ]});
        crate::question::codex_request_user_input(Some(id), Some(&input), 1, None).unwrap()
    }

    /// Scenario: A voice answer to a Codex prompt is held up part way through
    /// being sent when a second answer to the same agent arrives. The second
    /// is refused at once with "an answer is already being sent" instead of
    /// waiting behind the first, and the first then completes, typing its key
    /// once.
    #[spec("question/answer/016")]
    #[tokio::test]
    async fn question_answer_016_a_second_answer_is_refused_while_one_is_being_sent() {
        let fx = Fixture::start(AgentType::Codex).await;
        fx.ask_ingested(&codex_single("call_busy", "Which colour?"))
            .await;
        let (reached, resume) = fx
            .registry
            .question_answers()
            .arm_barrier("answer_question:validated");
        let first = fx.answer_task("call_busy", vec![one(0, 2)], false);
        reached.await.expect("the first answer is being sent");
        let second = tokio::time::timeout(
            Duration::from_secs(2),
            fx.answer("call_busy", &[(0, &[1], None)], false),
        )
        .await
        .expect("the second answer is refused at once, not queued behind the first");
        assert_eq!(second, Err(AnswerRefusal::AnswerInProgress));
        resume.send(()).unwrap();
        assert_eq!(first.await.unwrap(), Ok(()), "the first answer completes");
        assert!(
            fx.screen_shows("2").await,
            "the first answer's key was typed"
        );
        assert!(
            !fx.screen_shows_within("1", Duration::from_millis(300))
                .await,
            "the refused answer typed nothing"
        );
        assert_eq!(fx.pending().await, None);
    }

    /// Scenario: The deck has just typed the key answering a Codex prompt when,
    /// before it records that it answered, the agent raises a new prompt under
    /// the same id. The new prompt stays pending and is answered by voice as
    /// usual — it is not refused as already answered — while the same prompt
    /// raised again once that answer is over is still refused.
    #[spec("question/answer/017")]
    #[tokio::test]
    async fn question_answer_017_a_replacement_during_a_key_answer_stays_answerable() {
        let fx = Fixture::start(AgentType::Codex).await;
        fx.ask_ingested(&codex_single("call_mark", "Which colour?"))
            .await;
        let first_revision = fx.pending_question().await.unwrap().revision;
        let (reached, resume) = fx
            .registry
            .question_answers()
            .arm_barrier("answer_question:key_written");
        let answering = fx.answer_task("call_mark", vec![one(0, 2)], false);
        reached.await.expect("the key was written");
        let replacement = codex_single("call_mark", "Which shade?");
        fx.ask_ingested(&replacement).await;
        let replaced_revision = fx.pending_question().await.unwrap().revision;
        assert_ne!(replaced_revision, first_revision);
        resume.send(()).unwrap();
        assert_eq!(answering.await.unwrap(), Ok(()));
        assert!(fx.screen_shows("2").await);
        let pending = fx.pending_question().await.expect("the replacement");
        assert_eq!(pending.revision, replaced_revision);
        assert_eq!(pending.questions[0].prompt, "Which shade?");
        assert_eq!(
            answer_question_at(
                &fx.registry,
                &fx.state,
                &fx.event_tx,
                &fx.agent_id,
                "call_mark",
                replaced_revision,
                &[one(0, 1)],
                false,
            )
            .await,
            Ok(()),
            "the replacement is answerable"
        );
        assert!(
            fx.screen_shows("21").await,
            "the replacement's key was typed"
        );
        // That answer is over: the same id raised again is refused.
        fx.ask(&replacement).await;
        assert_eq!(
            fx.answer("call_mark", &[(0, &[1], None)], false).await,
            Err(AnswerRefusal::Stale { current_id: None })
        );
    }

    /// Scenario: The deck answers a held permission prompt and waits for the
    /// agent to say it took the answer. Meanwhile the pane's agent is replaced,
    /// and the new agent asks another question and then the same prompt id
    /// again, both answered by voice. When the first agent's late "not taken"
    /// arrives, the new agent's answered prompt stays answered, so the same
    /// prompt raised again is refused rather than answered a second time.
    #[spec("question/answer/018")]
    #[tokio::test]
    async fn question_answer_018_a_late_refusal_leaves_a_later_answer_settled() {
        const RESPAWNED: &str = "question-answer-respawned";
        let fx = Fixture::start(AgentType::ClaudeCode).await;
        let hold = |agent_id: &str, session_id: &str, question: &PendingQuestion| {
            let mut event = fx.event(EventType::PermissionRequest);
            event.session_id = session_id.into();
            event.agent_id = Some(agent_id.into());
            event.set_question(question);
            let (state, event_tx, registry, agent_id) = (
                fx.state.clone(),
                fx.event_tx.clone(),
                fx.registry.clone(),
                agent_id.to_string(),
            );
            async move {
                crate::daemon::register_and_publish_held(
                    &state, &event_tx, &registry, PANE, &agent_id, event,
                )
                .await
                .expect("the question is held")
            }
        };
        // A producer that acknowledges, and says it took the answer.
        let delivered = |rx: tokio::sync::oneshot::Receiver<crate::agent_pty::HeldReply>| {
            tokio::spawn(async move {
                if let Ok(held) = rx.await
                    && let Some(delivery) = held.delivery
                {
                    let _ = delivery.send(crate::agent_pty::ReplyDelivery::Delivered);
                }
            })
        };

        // The first agent's answer is handed over and waits for its
        // acknowledgement, with its mark settled.
        let first_hold = hold(&fx.agent_id, SESSION, &claude_bash()).await.rx;
        let first = fx.answer_task("q-bash", vec![one(0, 1)], false);
        let late = first_hold
            .await
            .expect("the first answer reaches its producer")
            .delivery
            .expect("the answer waits for the agent to take it");

        // The pane's agent is replaced, and the new one asks another
        // question, then the same id again; both are answered.
        let respawned = fx
            .registry
            .respawn_agent_for_pane(PANE, "/bin/cat")
            .await
            .expect("respawn the pane's agent");
        let mut start = fx.event(EventType::SessionStart);
        start.session_id = RESPAWNED.into();
        start.agent_id = Some(respawned.clone());
        start.agent_type = AgentType::ClaudeCode;
        fx.state.write().await.apply_event(start);
        let mut other = claude_bash();
        other.id = "q-other".into();
        delivered(hold(&respawned, RESPAWNED, &other).await.rx);
        assert_eq!(
            fx.answer_as(&respawned, "q-other", &[(0, &[1], None)], false)
                .await,
            Ok(())
        );
        delivered(hold(&respawned, RESPAWNED, &claude_bash()).await.rx);
        assert_eq!(
            fx.answer_as(&respawned, "q-bash", &[(0, &[1], None)], false)
                .await,
            Ok(()),
            "the new agent's question under the reused id is answerable"
        );

        // The first agent's late refusal arrives.
        late.send(crate::agent_pty::ReplyDelivery::NotAccepted(
            "the agent exited".into(),
        ))
        .unwrap();
        assert!(matches!(
            first.await.unwrap(),
            Err(AnswerRefusal::WriteFailed { .. })
        ));

        // The new agent's producer raises its answered question again: it is
        // refused, not answered twice.
        let _again = hold(&respawned, RESPAWNED, &claude_bash()).await;
        assert_eq!(
            fx.answer_as(&respawned, "q-bash", &[(0, &[1], None)], false)
                .await,
            Err(AnswerRefusal::Stale { current_id: None }),
            "the answered question is not answered a second time"
        );
    }

    /// Scenario: An agent's pane has moved on to a new conversation, which is
    /// holding a permission prompt for an answer. A question event from the
    /// conversation the pane left then arrives late, stamped with the current
    /// time. The live prompt stays the pane's question at its revision and
    /// stays held — the late question neither replaces it nor lets its holder
    /// go — and the live prompt is still answered by voice.
    #[spec("question/hold/017")]
    #[tokio::test]
    async fn question_hold_017_a_late_question_from_a_superseded_session_leaves_the_live_one() {
        const NEW: &str = "question-answer-new-session";
        let fx = Fixture::start(AgentType::ClaudeCode).await;
        let mut moved = fx.event(EventType::SessionStart);
        moved.session_id = NEW.into();
        moved.agent_type = AgentType::ClaudeCode;
        crate::daemon::ingest_event(&fx.state, &fx.event_tx, &fx.registry, moved).await;
        let mut asked = fx.event(EventType::PermissionRequest);
        asked.session_id = NEW.into();
        asked.set_question(&claude_bash());
        let mut held = crate::daemon::register_and_publish_held(
            &fx.state,
            &fx.event_tx,
            &fx.registry,
            PANE,
            &fx.agent_id,
            asked,
        )
        .await
        .expect("the live question is held")
        .rx;
        let live = fx
            .state
            .read()
            .await
            .pending_question_on_pane(PANE)
            .unwrap();
        assert_eq!(live.id, "q-bash");

        let mut late = fx.event(EventType::PermissionRequest);
        late.set_question(
            &crate::question::claude_permission_request(
                "q-late".into(),
                "Bash",
                None,
                Some("rm -rf build".into()),
                None,
                None,
                1,
                None,
            )
            .question,
        );
        assert_eq!(late.session_id, SESSION, "from the session the pane left");
        let mut clients = fx.event_tx.subscribe();
        crate::daemon::ingest_event(&fx.state, &fx.event_tx, &fx.registry, late).await;
        while let Ok(msg) = clients.try_recv() {
            if let BroadcastMsg::Event(event) = msg {
                assert_eq!(
                    event.question(),
                    None,
                    "no client is shown the late question"
                );
            }
        }

        let now = fx.state.read().await.pending_question_on_pane(PANE);
        assert_eq!(
            now.as_ref().map(|q| (q.id.as_str(), q.revision)),
            Some(("q-bash", live.revision)),
            "the live question is still the pane's"
        );
        assert!(fx.registry.question_holds().is_held(PANE, "q-bash"));
        assert!(
            matches!(
                held.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ),
            "the live question's holder was not let go"
        );
        // Stands in for the hook loop's handler, as `hold_ingested` does.
        let producer = tokio::spawn(async move {
            let held = held.await.expect("the live holder hears the answer");
            if let Some(delivery) = held.delivery {
                let _ = delivery.send(crate::agent_pty::ReplyDelivery::Delivered);
            }
            held.reply
        });
        answer_question_at(
            &fx.registry,
            &fx.state,
            &fx.event_tx,
            &fx.agent_id,
            "q-bash",
            live.revision,
            &[one(0, 1)],
            false,
        )
        .await
        .expect("the live question is answered");
        assert_eq!(producer.await.unwrap().outcome, ReplyOutcome::Answered);
    }

    /// Scenario: The user answers a permission prompt with "no" by voice. The
    /// question clears, but the card does not flash Thinking: the deck's own
    /// event about the answer asserts no status, and the agent's next event
    /// says where it went. An allow still moves the card to Thinking.
    #[spec("question/answer/009")]
    #[tokio::test]
    async fn question_answer_009_a_deny_does_not_show_thinking() {
        let fx = Fixture::start(AgentType::ClaudeCode).await;
        let mut events = fx.event_tx.subscribe();
        let held = fx.hold_ingested(&claude_bash()).await;
        fx.answer("q-bash", &[(0, &[3], None)], false)
            .await
            .expect("denied");
        assert_eq!(held.await.unwrap().answers[0].roles, vec![OptionRole::Deny]);
        assert_eq!(fx.pending().await, None);
        assert_eq!(fx.status().await, SessionStatus::WaitingForInput);
        let broadcast = loop {
            match events.recv().await {
                Ok(BroadcastMsg::Event(event)) if event.resolved_question_id().is_some() => {
                    break event;
                }
                Ok(_) => {}
                Err(_) => panic!("the deck's answered event is broadcast"),
            }
        };
        assert_eq!(broadcast.event_type, EventType::Unknown);
        assert_eq!(broadcast.resolved_question_id(), Some("q-bash"));
        assert!(broadcast.is_daemon_synthetic());
    }

    // ------------------------------------------------------------------
    // PRD #1666 part 3 (Q35-17, core §8.4, OQ6): voice answers through a
    // fence.

    impl Fixture {
        /// Close the agent's fence, as a probe will (Q35-20).
        fn fence(&self) {
            let (gate, _) = self.registry.composer_fence(&self.agent_id).unwrap();
            assert!(gate.fence(), "the generation is live");
        }

        /// Open the fence and submit what it held.
        async fn release(&self) {
            let (_, writer) = self.registry.composer_fence(&self.agent_id).unwrap();
            writer.lock().await.release_fence(Ok(()));
        }

        /// Wait until the fence holds `n` ops.
        async fn until_held(&self, n: usize) {
            let (gate, _) = self.registry.composer_fence(&self.agent_id).unwrap();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while gate.status().held_ops != n {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the fence holds {} ops, not {n}",
                    gate.status().held_ops
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }

        /// Answer `question_id` at its pending revision, naming
        /// `client_token`, on a task of its own.
        fn tokened_task(
            &self,
            question_id: &'static str,
            answers: Vec<QuestionAnswer>,
            client_token: Option<u64>,
        ) -> tokio::task::JoinHandle<Result<(), AnswerRefusal>> {
            let registry = self.registry.clone();
            let state = self.state.clone();
            let event_tx = self.event_tx.clone();
            let agent_id = self.agent_id.clone();
            tokio::spawn(async move {
                let revision = state
                    .read()
                    .await
                    .pending_question_for(&agent_id, Some(PANE))
                    .and_then(|(_, q)| q.revision);
                answer_question_tokened_at(
                    &registry,
                    &state,
                    &event_tx,
                    &agent_id,
                    question_id,
                    revision,
                    &answers,
                    false,
                    client_token,
                )
                .await
            })
        }

        /// The agent's settlements as its snapshot reports them.
        async fn settlements(&self) -> Vec<crate::question::AnswerSettlement> {
            self.state
                .read()
                .await
                .live_session_for(&self.agent_id, Some(PANE))
                .map(|live| live.answer_settlements)
                .unwrap_or_default()
        }

        fn reserved(&self) -> bool {
            self.registry
                .question_answers()
                .answer_reserved(PANE, &self.agent_id)
        }

        /// A tool starting: a status hook that leaves the question pending.
        fn tool_start(&self) -> AgentEvent {
            let mut event = self.event(EventType::ToolStart);
            event.tool_name = Some("Bash".into());
            event
        }
    }

    fn settled(
        question_id: &str,
        revision: Option<u64>,
        client_token: u64,
        outcome: crate::question::SettlementOutcome,
    ) -> crate::question::AnswerSettlement {
        crate::question::AnswerSettlement {
            question_id: question_id.into(),
            revision: revision.expect("a stamped question"),
            client_token,
            outcome,
        }
    }

    /// Scenario: The deck is checking a Codex agent's input box, so it holds
    /// what is typed there, when a voice answer arrives: the answer is
    /// queued, and the question shows it, also after the agent repeats the
    /// question. The agent then moves on, clearing the question, which the
    /// deck takes in at once rather than after the answer. When the deck stops
    /// holding, the answer's digit is not typed; the answer is refused as
    /// stale and its settlement says superseded.
    #[spec("question/answer/019")]
    #[tokio::test]
    async fn question_answer_019_a_question_cleared_while_its_answer_is_held_ends_superseded() {
        use crate::question::SettlementOutcome;
        let fx = Fixture::start(AgentType::Codex).await;
        fx.ask_ingested(&codex_single("call_fenced", "Which colour?"))
            .await;
        let revision = fx.pending_question().await.unwrap().revision;
        fx.fence();
        let answering = fx.tokened_task("call_fenced", vec![one(0, 2)], Some(19));
        fx.until_held(1).await;
        assert!(
            fx.pending_question().await.unwrap().answer_queued,
            "the held answer shows as queued"
        );
        // The agent repeating its question keeps it, and its queued mark.
        fx.ask_ingested(&codex_single("call_fenced", "Which colour?"))
            .await;
        let repeated = fx.pending_question().await.unwrap();
        assert_eq!(repeated.revision, revision, "a repeat isn't a new question");
        assert!(repeated.answer_queued, "a repeat keeps the queued mark");
        tokio::time::timeout(
            Duration::from_secs(2),
            fx.ingest_task(fx.event(EventType::Idle)),
        )
        .await
        .expect("the clearing event isn't held behind the answer")
        .unwrap();
        assert_eq!(fx.pending_question().await, None);
        fx.release().await;
        assert_eq!(
            answering.await.unwrap(),
            Err(AnswerRefusal::Stale { current_id: None })
        );
        assert!(
            !fx.screen_shows_within("2", Duration::from_millis(500))
                .await,
            "nothing was typed into the moved-on agent"
        );
        assert_eq!(
            fx.settlements().await,
            [settled(
                "call_fenced",
                revision,
                19,
                SettlementOutcome::Superseded
            )]
        );
        assert!(!fx.reserved());
    }

    /// Scenario: While the deck holds a Codex agent's input and a voice
    /// answer is queued behind it, the agent reports a tool starting, which
    /// the card takes in at once; a second answer to the same agent is
    /// refused at once as already being sent. The first answer's sender then
    /// stops waiting, and a third answer is still refused, because the queued
    /// answer still holds its place; once the deck stops holding, its digit
    /// is typed once and the agent can be answered again.
    #[spec("question/answer/020")]
    #[tokio::test]
    async fn question_answer_020_hooks_flow_and_a_repeat_is_refused_while_an_answer_is_held() {
        let fx = Fixture::start(AgentType::Codex).await;
        fx.ask_ingested(&codex_single("call_held", "Which colour?"))
            .await;
        fx.fence();
        let answering = fx.tokened_task("call_held", vec![one(0, 2)], None);
        fx.until_held(1).await;
        tokio::time::timeout(Duration::from_secs(2), fx.ingest_task(fx.tool_start()))
            .await
            .expect("a status hook isn't held behind the answer")
            .unwrap();
        let live = fx
            .state
            .read()
            .await
            .live_session_for(&fx.agent_id, Some(PANE))
            .unwrap();
        assert_eq!(
            live.active_tool.map(|tool| tool.name).as_deref(),
            Some("Bash"),
            "the hook reached the card"
        );
        assert_eq!(fx.pending().await.as_deref(), Some("call_held"));
        let repeat = tokio::time::timeout(
            Duration::from_secs(2),
            fx.answer("call_held", &[(0, &[1], None)], false),
        )
        .await
        .expect("the repeat is refused at once, not queued behind the held answer");
        assert_eq!(repeat, Err(AnswerRefusal::AnswerInProgress));
        // The handler stops waiting: its slot goes, the key's reservation
        // stays until the key's job ends.
        answering.abort();
        let _ = answering.await;
        assert!(fx.reserved(), "the held key keeps the agent reserved");
        assert_eq!(
            fx.answer("call_held", &[(0, &[1], None)], false).await,
            Err(AnswerRefusal::AnswerInProgress)
        );
        fx.release().await;
        assert!(fx.screen_shows("2").await, "the held key was typed");
        assert!(
            !fx.screen_shows_within("1", Duration::from_millis(300))
                .await,
            "the refused answers typed nothing"
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while fx.reserved() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the reservation outlived the key's job"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        fx.ask_ingested(&codex_single("call_next", "Which shade?"))
            .await;
        assert_eq!(
            fx.answer("call_next", &[(0, &[1], None)], false).await,
            Ok(())
        );
        assert!(fx.screen_shows("21").await);
    }

    /// Scenario: Three voice answers wait behind the deck's check of a Codex
    /// agent's input. The first is written when the check ends, and its
    /// settlement says written, under its own token; while it waited, every
    /// look at the agent showed it queued or showed its settlement, never
    /// neither. The second answers a two-question form in a pane the person
    /// typed in earlier, and both its keys are typed. The third's agent is
    /// closed while it waits: nothing is
    /// typed, the reservation clears, and its settlement says retired. A
    /// late end of an earlier answer's place never frees a newer one's, and
    /// the agent's list keeps its 8 newest settlements for 120 seconds.
    #[spec("question/answer/021")]
    #[tokio::test]
    async fn question_answer_021_settlements_name_their_token_and_retirement_clears() {
        use crate::question::{AnswerSettlement, SettlementOutcome};
        // Written, watched throughout.
        let fx = Fixture::start(AgentType::Codex).await;
        fx.ask_ingested(&codex_single("call_one", "Which colour?"))
            .await;
        let revision = fx.pending_question().await.unwrap().revision;
        fx.fence();
        let answering = fx.tokened_task("call_one", vec![one(0, 2)], Some(5));
        let watcher = {
            let (state, agent_id) = (fx.state.clone(), fx.agent_id.clone());
            tokio::spawn(async move {
                let mut seen_queued = false;
                loop {
                    let live = state
                        .read()
                        .await
                        .live_session_for(&agent_id, Some(PANE))
                        .unwrap();
                    let queued = live
                        .pending_question
                        .as_ref()
                        .is_some_and(|q| q.answer_queued);
                    let settled = live.answer_settlements.iter().any(|s| s.client_token == 5);
                    seen_queued |= queued;
                    assert!(
                        !seen_queued || queued || settled,
                        "a snapshot showed the queued flag gone without the outcome"
                    );
                    if settled {
                        return seen_queued;
                    }
                    tokio::task::yield_now().await;
                }
            })
        };
        fx.until_held(1).await;
        fx.release().await;
        assert_eq!(answering.await.unwrap(), Ok(()));
        assert!(watcher.await.unwrap(), "the watcher saw the answer queued");
        assert!(fx.screen_shows("2").await);
        assert_eq!(
            fx.settlements().await,
            [settled("call_one", revision, 5, SettlementOutcome::Written)]
        );

        // A two-key answer held after the person typed in the pane: its next
        // key is checked against the first key's acceptance, so both are
        // typed.
        let fx = Fixture::start(AgentType::Codex).await;
        fx.registry.note_user_input(PANE);
        fx.ask_ingested(&codex_form("call_form")).await;
        let revision = fx.pending_question().await.unwrap().revision;
        fx.fence();
        let answering = fx.tokened_task("call_form", vec![one(0, 2), one(1, 1)], Some(7));
        fx.until_held(1).await;
        fx.release().await;
        assert_eq!(answering.await.unwrap(), Ok(()));
        assert!(fx.screen_shows("21").await, "both keys were typed");
        assert_eq!(
            fx.settlements().await,
            [settled(
                "call_form",
                revision,
                7,
                SettlementOutcome::Written
            )]
        );

        // Retired: the agent closes while its answer is held.
        let fx = Fixture::start(AgentType::Codex).await;
        fx.ask_ingested(&codex_single("call_two", "Which colour?"))
            .await;
        let revision = fx.pending_question().await.unwrap().revision;
        fx.fence();
        let answering = fx.tokened_task("call_two", vec![one(0, 2)], Some(6));
        fx.until_held(1).await;
        assert!(fx.reserved());
        fx.registry.close_agent(&fx.agent_id).unwrap();
        assert!(
            answering.await.unwrap().is_err(),
            "a retired answer isn't reported written"
        );
        assert!(!fx.reserved(), "retirement cleared the reservation");
        assert_eq!(
            fx.settlements().await,
            [settled("call_two", revision, 6, SettlementOutcome::Retired)]
        );
        assert!(!fx.pending_question().await.unwrap().answer_queued);

        // A late end clears only its own reservation.
        let answers = fx.registry.question_answers();
        let older = answers.reserve(PANE, "g", "q", Some(1));
        let newer = answers.reserve(PANE, "g", "q", Some(1));
        drop(older);
        assert!(answers.answer_reserved(PANE, "g"), "the newer one stays");
        assert!(!answers.answer_reserved(PANE, "other-generation"));
        drop(newer);
        assert!(!answers.answer_reserved(PANE, "g"));

        // Bounds: 8 per generation, newest first, for 120 seconds.
        let mut state = crate::state::AppState::default();
        let now = std::time::Instant::now();
        let entry = |token| AnswerSettlement {
            question_id: "q".into(),
            revision: 1,
            client_token: token,
            outcome: SettlementOutcome::Written,
        };
        for token in 0..10 {
            state.push_answer_settlement("g", entry(token), now);
        }
        let tokens = |kept: Vec<AnswerSettlement>| {
            kept.into_iter().map(|s| s.client_token).collect::<Vec<_>>()
        };
        let newest: Vec<u64> = (2..10).rev().collect();
        assert_eq!(tokens(state.answer_settlements_at("g", now)), newest);
        assert!(state.answer_settlements_at("other", now).is_empty());
        let retention = crate::question::ANSWER_SETTLEMENT_RETENTION;
        assert_eq!(
            tokens(state.answer_settlements_at("g", now + retention - Duration::from_secs(1))),
            newest
        );
        assert!(state.answer_settlements_at("g", now + retention).is_empty());
        state.push_answer_settlement("h", entry(42), now + retention);
        assert_eq!(
            tokens(state.answer_settlements_at("h", now + retention)),
            [42]
        );
    }

    /// Scenario: With no check holding a Codex agent's input, a voice answer
    /// that names a client token is typed and reported as before; the
    /// question never shows as queued, no settlement is recorded and nothing
    /// stays reserved. An answer whose question changes while its key waits
    /// for the terminal is refused as stale, as before, also with no
    /// settlement.
    #[spec("question/answer/022")]
    #[tokio::test]
    async fn question_answer_022_with_no_fence_an_answer_settles_as_before() {
        let fx = Fixture::start(AgentType::Codex).await;
        fx.ask_ingested(&codex_single("call_open", "Which colour?"))
            .await;
        let answering = fx.tokened_task("call_open", vec![one(0, 2)], Some(22));
        assert_eq!(answering.await.unwrap(), Ok(()));
        assert!(fx.screen_shows("2").await);
        assert_eq!(fx.pending().await, None);
        assert!(fx.settlements().await.is_empty());
        assert!(!fx.reserved());

        fx.ask_ingested(&codex_single("call_moved", "Which shade?"))
            .await;
        let (reached, resume) = fx
            .registry
            .question_answers()
            .arm_barrier(crate::agent_pty::ANSWER_KEY_ON_PTY_THREAD);
        let answering = fx.tokened_task("call_moved", vec![one(0, 1)], Some(23));
        reached.await.expect("the key reached the PTY thread");
        assert!(
            !fx.pending_question().await.unwrap().answer_queued,
            "an unheld answer never shows as queued"
        );
        fx.ingest_task(fx.event(EventType::Idle)).await.unwrap();
        resume.send(()).unwrap();
        assert_eq!(
            answering.await.unwrap(),
            Err(AnswerRefusal::Stale { current_id: None })
        );
        assert!(
            !fx.screen_shows_within("21", Duration::from_millis(300))
                .await
        );
        assert!(fx.settlements().await.is_empty());
        assert!(!fx.reserved());
    }
}

/// PRD #1666 §6.4: a Retry or Cancel names a message by its exact id.
fn is_valid_message_id_text(text: &str) -> bool {
    crate::inbox::is_valid_message_id(text)
}

#[cfg(test)]
mod send_saved_task_tests {
    use super::*;

    /// PRD #1790 review R6 / audit A3: Send saved task is carried out only
    /// for the daemon process that listed the agent. Agent ids are per
    /// process, so a request naming no process, or one from before a
    /// restart, is refused rather than sent to whichever agent now holds
    /// the id; an agent's request is refused as before.
    #[test]
    fn an_unpinned_or_stale_send_saved_task_is_refused() {
        let ours = "process-b";
        let other = crate::interrupted_work::SAVED_TASK_OTHER_PROCESS;
        assert_eq!(
            send_saved_task_refusal(false, None, Some(ours)),
            Some(other)
        );
        assert_eq!(
            send_saved_task_refusal(false, Some("process-a"), Some(ours)),
            Some(other)
        );
        assert_eq!(
            send_saved_task_refusal(false, Some(ours), None),
            Some(other)
        );
        assert_eq!(send_saved_task_refusal(false, Some(ours), Some(ours)), None);
        assert_eq!(
            send_saved_task_refusal(true, Some(ours), Some(ours)),
            Some(crate::interrupted_work::restore_refusal_sentence(
                crate::interrupted_work::RestoreRefusal::AgentCaller
            ))
        );
    }

    /// The pin is an additive optional field: absent from the wire when
    /// unset, and an older request without it still decodes (and is then
    /// refused by the daemon).
    #[test]
    fn the_send_saved_task_pin_is_additive_on_the_wire() {
        let pinned = AttachRequest::SendSavedTask {
            agent: "1".into(),
            caller: None,
            instance: Some("process-b".into()),
        };
        let json = serde_json::to_value(&pinned).unwrap();
        assert_eq!(json["instance"], "process-b", "{json}");
        let mut older = json.clone();
        older.as_object_mut().unwrap().remove("instance");
        match serde_json::from_value::<AttachRequest>(older).unwrap() {
            AttachRequest::SendSavedTask { instance, .. } => assert_eq!(instance, None),
            other => panic!("{other:?}"),
        }
    }
}
