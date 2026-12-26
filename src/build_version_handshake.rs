//! PRD #103 Phase 2 / PRD #161 Part A — local TUI build-version handshake
//! against the external daemon.
//!
//! After [`crate::daemon_attach::ensure_external_daemon_or_die`] returns
//! Ok, the TUI opens one short-lived attach connection and sends a
//! [`crate::daemon_protocol::AttachRequest::Hello`] carrying its own
//! `client_build_version`. The daemon replies with its compiled-in
//! `build_version` plus a `running_agents` summary (count + display
//! names; PRD #161 M1.1). If the two build-ids differ — or the daemon
//! omits the field entirely (a pre-PRD-103 binary) — PRD #161 D2's
//! consent-based always-restart (option A) takes over. The decision is
//! driven by whether agents are running and whether stdout is a TTY:
//!
//! - **No agents running** (regardless of TTY): nothing to lose, so the
//!   old daemon is restarted SILENTLY — no prompt, no consent. The caller
//!   re-runs `ensure_external_daemon_or_die`, which lazy-spawns a fresh
//!   daemon at the current build ([`HandshakeOutcome::Recovered`]).
//! - **Agents running + TTY**: render an interactive prompt that NAMES the
//!   live agents (their display names, from the hello reply's
//!   `running_agents`) and states that restarting stops them. A single
//!   `s`/`S` consents to the restart ([`HandshakeOutcome::Recovered`]);
//!   any dismiss key (`Esc`/`q`/`n`/`Enter`/`Ctrl+C`/`Ctrl+D`) DECLINES,
//!   keeping the existing daemon and attaching to it unchanged
//!   ([`HandshakeOutcome::ProceedOnExisting`]) so the user never loses
//!   their running agents (D4 never-strand).
//! - **Agents running + Non-TTY** (CI, piped stdout): the restart is
//!   mandatory but can't get consent on a pipe, so print a daemon-recovery
//!   hint to stderr and exit non-zero. No prompt is rendered; the
//!   documented recovery is `dot-agent-deck daemon stop`.
//!
//! **Protocol skew (issue #405).** Before any of that, the reply's
//! `server_version` is compared with this binary's
//! [`PROTOCOL_VERSION`](crate::daemon_protocol::PROTOCOL_VERSION) — exact
//! equality, as the desktop's `classify_handshake` requires. A daemon on another
//! protocol can be restarted by the arms above, because a fresh daemon speaks
//! ours, but it is never attached to: across a skew the dashboard renders
//! normally while every event this binary cannot decode is dropped. So a skew
//! with a *matching* build id takes the mismatch path rather than returning
//! [`HandshakeOutcome::Match`]; the prompt says declining will exit; and
//! declining — or the non-TTY arm — prints a refusal naming both protocol
//! numbers and returns [`HandshakeError::ProtocolMismatch`], leaving the daemon
//! and its agents running. The never-strand rule (D4) is kept in the sense that
//! nothing is stopped; what moves is how the user reaches those agents — with
//! the daemon's own build, which the refusal names.
//!
//! The handshake runs unconditionally — even when
//! [`ensure_external_daemon_or_die`] just lazy-spawned the daemon and
//! the build-ids are necessarily equal (PRD M2.3). The cost is one
//! extra Unix-socket round-trip on cold start; the upside is a smoke
//! test of the handshake on every launch, which catches regressions
//! in `ensure_external_daemon_or_die` itself or in the wire format.
//!
//! The `SIGTERM` + poll-socket-disappearance helper
//! ([`terminate_daemon_graceful`]) is factored out so PRD #103 Phase 3
//! (`dot-agent-deck daemon stop`) can reuse it — Phase 3 adds an
//! optional `SIGKILL` escalation on top, but the graceful path is
//! identical.

use crate::interrupted_work::ComesBack;
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::build_id::local_build_id;
use crate::daemon_client::{DaemonClient, LocalEndpoint, issue_command};
use crate::daemon_protocol::{
    AttachRequest, AttachResponse, PROTOCOL_VERSION, RunningAgentsSummary,
};
use crate::platform::ipc::IpcStream;
use crate::platform::peercred::peer_pid;

/// How long to wait for the daemon's attach socket to disappear after a
/// `SIGTERM` before reporting failure. The daemon's own teardown runs a
/// 3-second SIGTERM grace on its agents, so 5 s is comfortable headroom.
pub const TERMINATE_POLL_TIMEOUT: Duration = Duration::from_secs(5);

/// PRD #1487: set to `1` by `connect` on the remote TUI's environment when the
/// user, upgrading from the laptop, chose to keep the remote's running daemon
/// (or no one could be asked). [`ensure_compatible_daemon_or_die`] then takes
/// the decline branch without asking a second time — attach unchanged, or the
/// protocol refusal across a protocol skew. Only sent after a successful
/// install, so the binary reading it always knows it.
pub const KEEP_DAEMON_ENV: &str = "DOT_AGENT_DECK_KEEP_DAEMON";

/// Whether a [`KEEP_DAEMON_ENV`] value asks to keep the daemon: exactly `1`.
fn keep_daemon_requested(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Outcome of [`ensure_compatible_daemon_or_die`] when the call resolves
/// successfully. Callers proceed to attach in either case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandshakeOutcome {
    /// Daemon's `build_version` matched the TUI's compiled-in
    /// `DAD_BUILD_ID`. No user interaction occurred.
    Match,
    /// Build-ids differed and the old daemon was terminated — either
    /// silently because no agents were running, or after the user pressed
    /// `s` on the TTY consent prompt. The socket disappeared within the
    /// timeout. The caller should re-run
    /// [`crate::daemon_attach::ensure_external_daemon_or_die`] before
    /// attaching — the next TUI startup lazy-spawns a fresh daemon at the
    /// current build.
    Recovered,
    /// Build-ids differed and agents were running, but the user DECLINED
    /// the restart on a TTY (any dismiss key). The existing (older) daemon
    /// is kept and the caller proceeds to attach to it UNCHANGED — the user
    /// keeps their running agents (PRD #161 D4 never-strand). The caller
    /// must NOT re-spawn the daemon. Only returned when the daemon speaks this
    /// binary's attach protocol; across a protocol skew the same decline is
    /// [`HandshakeError::ProtocolMismatch`] (issue #405).
    ProceedOnExisting,
}

/// Errors that abort startup. The non-TTY fallback prints to stderr
/// inside [`ensure_compatible_daemon_or_die`] before returning the
/// `MismatchAborted` variant, and the interactive `Quit` path is also
/// already user-visible — callers translate any error into
/// [`std::process::ExitCode::FAILURE`] without rendering anything else.
#[derive(Debug)]
pub enum HandshakeError {
    /// `UnixStream::connect` or the Hello round-trip failed. Indicates
    /// the daemon socket is reachable (it exists per
    /// `ensure_external_daemon_or_die`) but the daemon itself is not
    /// answering — a near-miss with a crashing daemon, or a stale
    /// socket inode that survived a kill -9 + reboot. Treated as a
    /// pre-flight failure.
    Probe(io::Error),
    /// `peer_pid()` on the connected socket failed. macOS/Linux both
    /// support the getsockopt this calls, so this is exceptional and
    /// indicates a fundamentally broken host.
    PeerPid(io::Error),
    /// The build-id mismatch was reported and the user aborted (TTY
    /// `Q`/`Ctrl+C`/`Ctrl+D`, or the non-TTY fallback).
    MismatchAborted,
    /// The user agreed to terminate the daemon but the SIGTERM didn't
    /// take effect within [`TERMINATE_POLL_TIMEOUT`] (socket still
    /// present). The user-facing remediation is
    /// `dot-agent-deck daemon stop --force`.
    TerminateTimedOut,
    /// Issue #405: the daemon speaks another attach protocol and this binary
    /// did not restart it — agents were running and the user declined the
    /// restart, or stdout is not a terminal so nobody could be asked. The
    /// daemon and its agents are left running. The actionable refusal is
    /// already on stderr (printed inside [`ensure_compatible_daemon_or_die`]),
    /// so callers translate this into a failed exit without rendering more.
    /// `daemon` is `None` when the reply carried no `server_version` at all.
    ProtocolMismatch { daemon: Option<u32>, local: u32 },
    /// The platform's termination call itself failed: `libc::kill` on Unix
    /// (EPERM if the daemon belongs to a different user — shouldn't happen
    /// because the attach socket is already trust-checked uid-equal — or ESRCH
    /// if the daemon died between probe and kill); `OpenProcess` /
    /// `TerminateProcess` on Windows (PRD #163 M3), with the same two shapes
    /// (`ERROR_ACCESS_DENIED` / `ERROR_INVALID_PARAMETER`).
    TerminateFailed(io::Error),
    /// PRD #2828: this process runs in a pane of the daemon it would replace
    /// and would end with it; nothing was stopped. Carries what to say.
    InsideTheDeck(&'static str),
}

impl std::fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Probe(e) => write!(f, "build-version handshake probe failed: {e}"),
            Self::PeerPid(e) => write!(f, "build-version handshake peer-pid lookup failed: {e}"),
            Self::MismatchAborted => write!(f, "build-version handshake aborted by user"),
            Self::ProtocolMismatch {
                daemon: Some(daemon),
                local,
            } => write!(
                f,
                "daemon speaks attach protocol v{daemon}, but this binary speaks v{local}"
            ),
            Self::ProtocolMismatch {
                daemon: None,
                local,
            } => write!(
                f,
                "daemon predates the attach-protocol version field; this binary speaks v{local}"
            ),
            Self::InsideTheDeck(why) => f.write_str(why),
            Self::TerminateTimedOut => write!(
                f,
                "daemon did not exit within {}s after SIGTERM; try `dot-agent-deck daemon stop --force`",
                TERMINATE_POLL_TIMEOUT.as_secs()
            ),
            Self::TerminateFailed(e) => write!(f, "SIGTERM to daemon failed: {e}"),
        }
    }
}

impl std::error::Error for HandshakeError {}

/// Public entry point used by `run_tui_session`. Performs the handshake
/// and runs PRD #161 Part A's consent-based recovery on a build-id
/// mismatch, returning once the laptop can safely attach — either to a
/// freshly-restarted daemon ([`HandshakeOutcome::Recovered`]) or to the
/// existing one when the user declined the restart
/// ([`HandshakeOutcome::ProceedOnExisting`]). The `Err` returns are the
/// agents-running non-TTY mandatory-restart path
/// ([`HandshakeError::MismatchAborted`], after a stderr hint), a daemon on
/// another attach protocol that was not restarted
/// ([`HandshakeError::ProtocolMismatch`], after a stderr refusal — issue #405),
/// and genuine pre-flight failures (probe / peer-pid / SIGTERM).
///
/// PRD M2.3 — runs unconditionally, even when
/// [`crate::daemon_attach::ensure_external_daemon_or_die`] just lazy-spawned
/// the daemon. The cost is one extra Unix-socket round-trip on cold start;
/// the upside is that the handshake itself gets a smoke test on every
/// launch, which catches regressions in either `ensure_external_daemon_or_die`
/// (wrong socket, wrong daemon binary) or the wire-format encoding of the
/// `build_version` field.
pub async fn ensure_compatible_daemon_or_die(
    endpoint: &LocalEndpoint,
) -> Result<HandshakeOutcome, HandshakeError> {
    // PRD #741 M2: a `&LocalEndpoint`, not a `&Path`, because the mismatch path
    // below ends in `terminate_and_recover` — a `SO_PEERCRED` lookup followed by
    // a SIGTERM. Over a forwarded socket that pid names the local `ssh` client,
    // so this function would kill the tunnel and then lazy-spawn a *local*
    // daemon in its place. `Endpoint::as_local()` is the only route to the type
    // this takes, so a remote deck cannot reach it.
    let attach_path = endpoint.path();
    // `local_build_id()` returns the compile-time `env!("DAD_BUILD_ID")`
    // in production; the `DOT_AGENT_DECK_BUILD_ID_OVERRIDE` env var
    // (test-only, honoured by both this comparison and
    // `AttachResponse::hello`) lets PRD #103 M4.2 integration tests
    // simulate skew without rebuilding the binary.
    let local_build = local_build_id();
    let probe = probe_daemon(attach_path).await?;

    // Issue #405: read the daemon's attach protocol FIRST, before any build-id
    // branching, because it decides which branches may end in an attach. A
    // daemon on another protocol can be restarted (a fresh one speaks ours) but
    // never attached to: the dashboard would render normally while every event
    // this binary cannot decode was dropped. So a skew turns `Match` into the
    // mismatch path, and turns declining the restart into a refusal rather than
    // `ProceedOnExisting`. Exact equality, as the desktop's `classify_handshake`
    // requires — see `ProtocolCheck` for why not a directional rule.
    let protocol = ProtocolCheck::of(probe.response.server_version);
    let daemon_build = probe.response.build_version.clone();
    if protocol == ProtocolCheck::Compatible
        && daemon_build.as_deref() == Some(local_build.as_str())
    {
        tracing::debug!(
            target: "build_version_handshake",
            local_build,
            daemon_build = ?daemon_build,
            "local daemon build_version handshake: match"
        );
        return Ok(HandshakeOutcome::Match);
    }

    // Mismatch path (PRD #161 D2, option A — consent-based always-restart).
    // Decide whether to restart SILENTLY or take the consent path based on
    // whether agents are running. Prefer the hello reply's `running_agents`
    // summary (PRD #161 M1.1) so the prompt can name the live agents by their
    // DISPLAY names. A pre-#161 daemon omits that field entirely (`None`) — it
    // predates M1.1, but `PROTOCOL_VERSION` is unchanged so the handshake still
    // proceeds. We must NOT treat that absence as "no agents" (FIX 1): doing so
    // would SILENTLY SIGTERM live agents the new TUI can't see, regressing vs
    // #103 (which used `list_agents`) and violating D2/D4. Instead fall back to
    // `list_agents()`, and silent-restart ONLY on a POSITIVE zero-agents
    // confirmation (`Some(0)`, or `None` + an empty list). When the field is
    // absent and `list_agents` errors (cannot determine), be conservative and
    // take the consent path — never silently kill when uncertain (never-strand).
    let action = match probe.response.running_agents.as_ref() {
        Some(summary) => decide_mismatch_action(Some(summary), FallbackAgents::Unknown),
        None => {
            let fallback = match DaemonClient::new(attach_path.to_path_buf())
                .list_agents()
                .await
            {
                Ok(records) if records.is_empty() => FallbackAgents::Empty,
                Ok(records) => FallbackAgents::Present(
                    records
                        .into_iter()
                        .map(|r| r.display_name.unwrap_or(r.id))
                        .collect(),
                ),
                Err(e) => {
                    tracing::debug!(
                        target: "build_version_handshake",
                        error = %e,
                        "running_agents omitted and list_agents failed; taking consent path conservatively"
                    );
                    FallbackAgents::Unknown
                }
            };
            decide_mismatch_action(None, fallback)
        }
    };

    let agents: Vec<String> = match action {
        // (a) Positive zero-agents confirmation: nothing to lose, so restart
        // SILENTLY — regardless of TTY. No prompt, no consent. The caller
        // re-runs `ensure_external_daemon_or_die` after `Recovered`,
        // lazy-spawning a fresh daemon at the current build.
        MismatchAction::SilentRestart => {
            tracing::debug!(
                target: "build_version_handshake",
                local_build,
                daemon_build = ?daemon_build,
                "local daemon build_version handshake: mismatch, no agents — silent restart"
            );
            return terminate_and_recover(&probe, endpoint, false).await;
        }
        MismatchAction::AgentsPresent { names } => names,
    };
    // PRD #1790 (§7.3): what the restart does to each agent — the daemon's
    // own forecast when it gave one, else this build's over the local state
    // directory, since this build is the one that starts next.
    let forecast = restart_forecast(probe.response.running_agents.as_ref(), &agents).await;
    tracing::debug!(
        target: "build_version_handshake",
        local_build,
        daemon_build = ?daemon_build,
        daemon_protocol = ?probe.response.server_version,
        live_agents = agents.len(),
        "local daemon build_version handshake: mismatch, agents present — consent path"
    );

    // Issue #405: the refusal both non-restart exits below take when the
    // protocol differs. Printed here, like the build-id hint, so callers render
    // nothing further.
    let refuse_protocol = |daemon_protocol: Option<u32>| {
        eprint!(
            "{}",
            render_protocol_refusal(
                daemon_protocol,
                daemon_build.as_deref(),
                &local_build,
                &agents
            )
        );
        HandshakeError::ProtocolMismatch {
            daemon: daemon_protocol,
            local: PROTOCOL_VERSION,
        }
    };

    // PRD #1487: the user already answered this question on the laptop —
    // "keep the current daemon" — while upgrading through `connect`. Take the
    // decline branch without asking again: attach to the daemon unchanged, or
    // refuse across a protocol skew exactly as declining would.
    if keep_daemon_requested(std::env::var(KEEP_DAEMON_ENV).ok().as_deref()) {
        tracing::debug!(
            target: "build_version_handshake",
            live_agents = agents.len(),
            "local daemon build_version handshake: mismatch, kept by the user's earlier choice"
        );
        return match protocol {
            ProtocolCheck::Compatible => Ok(HandshakeOutcome::ProceedOnExisting),
            ProtocolCheck::Skewed { daemon } => Err(refuse_protocol(daemon)),
        };
    }

    // (c) Agents present + non-TTY: the restart is mandatory but can't get
    // consent on a pipe, so print the daemon-recovery hint to stderr and
    // exit non-zero. Under a protocol skew the hint is the protocol refusal,
    // which says why this binary cannot simply attach.
    if !std::io::stdout().is_terminal() {
        if let ProtocolCheck::Skewed { daemon } = protocol {
            return Err(refuse_protocol(daemon));
        }
        let msg = render_non_tty_error(daemon_build.as_deref(), &local_build);
        eprint!("{msg}");
        return Err(HandshakeError::MismatchAborted);
    }

    // (b) Agents present + TTY: ask the user whether to restart. The prompt
    // is rendered in raw mode on a blocking thread (crossterm's
    // event::read is synchronous; doing it directly would block the
    // tokio worker).
    let agents_for_prompt = agents.clone();
    let daemon_build_for_prompt = daemon_build.clone();
    let local_build_for_prompt = local_build.clone();
    let decision = tokio::task::spawn_blocking(move || {
        interactive_prompt(
            daemon_build_for_prompt.as_deref(),
            &local_build_for_prompt,
            &agents_for_prompt,
            &forecast,
            protocol,
        )
    })
    .await
    .map_err(|e| HandshakeError::Probe(io::Error::other(format!("prompt task join: {e}"))))?;

    match (decision, protocol) {
        // Decline keeps the existing (older) daemon: proceed to attach to
        // it unchanged so the user's running agents stay reachable (PRD
        // #161 D4 never-strand). The caller must NOT re-spawn.
        (InteractiveDecision::Decline, ProtocolCheck::Compatible) => {
            Ok(HandshakeOutcome::ProceedOnExisting)
        }
        // Issue #405: declining still keeps the daemon and its agents — nothing
        // is stopped — but this binary cannot attach to it, so it exits with
        // the refusal, which names the build that CAN attach.
        (InteractiveDecision::Decline, ProtocolCheck::Skewed { daemon }) => {
            Err(refuse_protocol(daemon))
        }
        (InteractiveDecision::Restart, _) => terminate_and_recover(&probe, endpoint, true).await,
    }
}

/// Issue #405 — whether the daemon's advertised attach protocol
/// ([`AttachResponse::server_version`]) is the one this binary speaks.
///
/// **Exact equality**, the rule the desktop's `classify_handshake` applies, and
/// deliberately not a directional one. An older daemon paired with a newer TUI
/// happens to be decodable after some bumps — the older daemon cannot emit
/// variants it never had — but that is a property of which variants one bump
/// added, not something [`PROTOCOL_VERSION`]'s contract promises, and a
/// `server_version <= PROTOCOL_VERSION` rule would silently bless the next bump
/// for which it is false. A reply with no `server_version` at all predates the
/// field and is skewed too; issue #326 is where "unknown" and "ancient" may one
/// day be told apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProtocolCheck {
    /// `server_version == Some(PROTOCOL_VERSION)`.
    Compatible,
    /// Anything else. `daemon` is what the daemon advertised, if anything.
    Skewed { daemon: Option<u32> },
}

impl ProtocolCheck {
    fn of(server_version: Option<u32>) -> Self {
        if server_version == Some(PROTOCOL_VERSION) {
            Self::Compatible
        } else {
            Self::Skewed {
                daemon: server_version,
            }
        }
    }
}

/// PRD #161 FIX 1 — the outcome of consulting the fallback `list_agents` when
/// the hello reply omits `running_agents` (a pre-#161 daemon that predates the
/// M1.1 field). Three states so the decision can distinguish "positively zero
/// agents" (safe to silent-restart) from "couldn't tell" (must take the consent
/// path — never-strand, D4).
#[derive(Debug, Clone, PartialEq, Eq)]
enum FallbackAgents {
    /// `list_agents` returned a non-empty set — agents are present. Carries
    /// their labels (display name, falling back to id) for the prompt.
    Present(Vec<String>),
    /// `list_agents` positively returned zero agents — nothing to lose.
    Empty,
    /// The fallback was not consulted (the summary was present), or
    /// `list_agents` errored (indeterminate). Either way: do not silent-restart.
    Unknown,
}

/// PRD #161 FIX 1 — what the mismatch path should do. `AgentsPresent` carries
/// the names to show on the consent prompt (empty when indeterminate).
#[derive(Debug, Clone, PartialEq, Eq)]
enum MismatchAction {
    /// Positive zero-agents confirmation — restart silently (regardless of TTY).
    SilentRestart,
    /// Agents present or indeterminate — take the consent path (TTY prompt /
    /// non-TTY mandatory exit). `names` is what to show (may be empty).
    AgentsPresent { names: Vec<String> },
}

/// PRD #161 FIX 1 — pure, testable mismatch decision. Silent-restart happens
/// ONLY on a positive zero-agents confirmation: either the hello reply's
/// `running_agents` summary reports `count == 0`, or it was absent (`None`)
/// AND the fallback `list_agents` positively returned zero agents. When the
/// summary is absent and the fallback could not be determined
/// ([`FallbackAgents::Unknown`]), conservatively take the consent path so a
/// pre-#161 daemon's live agents are never silently SIGTERM'd (D2/D4).
///
/// `fallback` is consulted only when `running_agents` is `None`; callers may
/// pass [`FallbackAgents::Unknown`] when the summary is present (it is ignored).
fn decide_mismatch_action(
    running_agents: Option<&RunningAgentsSummary>,
    fallback: FallbackAgents,
) -> MismatchAction {
    match running_agents {
        // M1.1 summary present: authoritative. `count == 0` is a positive
        // zero — silent restart; otherwise name the agents on the prompt.
        Some(summary) if summary.count == 0 => MismatchAction::SilentRestart,
        Some(summary) => MismatchAction::AgentsPresent {
            names: summary.names.clone(),
        },
        // Pre-#161 daemon (field omitted): defer to the list_agents fallback.
        None => match fallback {
            FallbackAgents::Empty => MismatchAction::SilentRestart,
            FallbackAgents::Present(names) => MismatchAction::AgentsPresent { names },
            // Indeterminate: never silently kill when uncertain.
            FallbackAgents::Unknown => MismatchAction::AgentsPresent { names: Vec::new() },
        },
    }
}

/// SIGTERM the probed daemon and report [`HandshakeOutcome::Recovered`] so
/// the caller re-runs `ensure_external_daemon_or_die` to lazy-spawn a fresh
/// daemon at the current build. Shared by the silent no-agents restart (a)
/// and the consented restart (b); `consented` is (b), where the user agreed to
/// stop the daemon's agents.
///
/// Issue #1760: a daemon a service manager runs is first handed back to its
/// service ([`hand_back_to_service`]), since a SIGTERM is a clean stop and the
/// service would stay stopped while this TUI's own daemon ran unsupervised.
async fn terminate_and_recover(
    probe: &ProbeOutcome,
    endpoint: &LocalEndpoint,
    consented: bool,
) -> Result<HandshakeOutcome, HandshakeError> {
    if let Some(why) = crate::daemon_stop::would_end_with_daemon(probe.peer_pid) {
        return Err(HandshakeError::InsideTheDeck(why));
    }
    if probe.response.supervised {
        match hand_back_to_service(endpoint, &probe.response, consented).await {
            HandBack::Recovered => return Ok(HandshakeOutcome::Recovered),
            HandBack::OtherBuild => {
                // The caller attaches without checking the build again, so the
                // service's daemon of another build is stopped the way the old
                // one would have been, and this TUI starts its own as before.
                // Decided and signalled through one connection, so the process
                // stopped is the one that just reported another build.
                match probe_daemon(endpoint.path()).await {
                    Ok(fresh)
                        if fresh.response.build_version.as_deref()
                            != Some(local_build_id().as_str()) =>
                    {
                        terminate_daemon_graceful(
                            fresh.peer_pid,
                            endpoint,
                            TERMINATE_POLL_TIMEOUT,
                            None,
                        )
                        .await?;
                    }
                    // This build answers now.
                    Ok(_) => {}
                    // Nothing listens: the caller starts this build.
                    Err(HandshakeError::Probe(e))
                        if matches!(
                            e.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                        ) => {}
                    Err(e) => return Err(e),
                }
                return Ok(HandshakeOutcome::Recovered);
            }
            HandBack::Declined => {}
        }
    }
    // PRD #103 PID-reuse mitigation: re-resolve `peer_pid()` on the SAME
    // `UnixStream` we kept open across the (possible) interactive prompt.
    // Holding the stream open prevents the kernel from tearing down the
    // socket pairing in the window where the user was deciding. If
    // `peer_pid()` now fails the daemon has already exited on its own —
    // there's nothing to terminate, so short-circuit to success rather
    // than signalling an arbitrary same-UID PID.
    // Re-resolve `peer_pid()` on the held-open stream as a PID-reuse
    // mitigation. This is best-effort and MUST NOT be read as "daemon exited":
    // macOS `LOCAL_PEERPID` returns `ENOTCONN` once the daemon closes its end
    // of the one-shot Hello connection (which it always does after replying),
    // whereas Linux `SO_PEERCRED` caches the creds at connect time and keeps
    // reading after close. Treating that failure as "already gone" skipped the
    // SIGTERM entirely on macOS, leaving the stale daemon running. So on any
    // re-resolve failure, fall back to `probe.peer_pid` — the PID captured at
    // connect time, when the socket was definitely connected — and still
    // attempt the terminate. If the daemon really did exit on its own the
    // SIGTERM lands as `ESRCH`, which `terminate_daemon_graceful` maps to a
    // clean already-gone success.
    let resolved_pid = match peer_pid(&probe.stream) {
        Ok(p) => p,
        Err(e) => {
            tracing::debug!(
                target: "build_version_handshake",
                error = %e,
                original_pid = probe.peer_pid,
                "re-resolved peer_pid failed (expected on macOS after peer close); \
                 falling back to the connect-time peer_pid"
            );
            probe.peer_pid
        }
    };
    // Part A doesn't escalate to SIGKILL — the user can re-run
    // `dot-agent-deck daemon stop --force` for that. The graceful-SIGTERM
    // outcome is the only success variant we care about here; treat both
    // Stopped and Killed (the latter is unreachable with `None`) as
    // Recovered.
    terminate_daemon_graceful(resolved_pid, endpoint, TERMINATE_POLL_TIMEOUT, None).await?;
    Ok(HandshakeOutcome::Recovered)
}

/// How long [`hand_back_to_service`] waits for the service to start its daemon
/// again: the upgrade's own wait for a successor
/// ([`crate::daemon_upgrade::VERIFY_TIMEOUT`]).
const HAND_BACK_TIMEOUT: Duration = crate::daemon_upgrade::VERIFY_TIMEOUT;

/// How [`hand_back_to_service`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum HandBack {
    /// The service runs a daemon of this build, or nothing answers any more
    /// and the caller starts this build.
    Recovered,
    /// The service runs a daemon of another build.
    OtherBuild,
    /// The daemon that was probed is still the one running: it refused,
    /// predates the request, or named live work no one agreed to stop.
    Declined,
}

/// Issue #1760: ask a supervised daemon to restart onto the build installed at
/// its own path, which it does by exiting with a failure status for its service
/// manager to start that build again — the remote upgrade's restart
/// (`RestartSuccessor::Installed`). The daemon refuses unless that build reports
/// this TUI's version. It names any live work and stops it only when the same
/// set comes back confirmed, which is sent only when the user `consented`.
async fn hand_back_to_service(
    endpoint: &LocalEndpoint,
    old: &AttachResponse,
    consented: bool,
) -> HandBack {
    use crate::daemon_client::{ClientError, GatedQuery, RestartDaemonRequest};
    use crate::daemon_protocol::{RestartDaemonReply, RestartSuccessor};
    // Without the daemon's identity its successor cannot be told from it.
    if old.instance_id.is_none() {
        return HandBack::Declined;
    }
    let client = DaemonClient::new(endpoint.path().to_path_buf());
    let mut confirm = None;
    for _ in 0..2 {
        let request = RestartDaemonRequest {
            confirm: confirm.take(),
            expected_version: Some(crate::daemon_upgrade::CLIENT_VERSION.to_string()),
            successor: RestartSuccessor::Installed,
        };
        match client.restart_daemon(request).await {
            // An unread reply may still have been acted on; the wait says.
            Ok(GatedQuery::Answered(RestartDaemonReply::Accepted { .. }))
            | Err(ClientError::Unanswered(_)) => {
                let at = endpoint.path().to_path_buf();
                return wait_for_service(&client, old, HAND_BACK_TIMEOUT, move || {
                    crate::service_wait::phase_at(&at)
                })
                .await;
            }
            Ok(GatedQuery::Answered(RestartDaemonReply::NeedsConfirmation {
                at_stake, ..
            })) if consented && confirm.is_none() => confirm = Some(at_stake),
            other => {
                tracing::debug!(
                    target: "build_version_handshake",
                    answer = ?other,
                    "the supervised daemon was not handed back to its service; stopping it instead"
                );
                return HandBack::Declined;
            }
        }
    }
    HandBack::Declined
}

/// Wait for a daemon other than `old` to answer, up to `timeout`, and for as
/// long after it as nothing answers and systemd is still stopping or starting
/// the service (issue #2861), within [`crate::service_wait::BOUNDS`].
async fn wait_for_service(
    client: &DaemonClient,
    old: &AttachResponse,
    timeout: Duration,
    phase: impl Fn() -> crate::service_wait::Phase + Clone + Send + 'static,
) -> HandBack {
    use crate::service_wait::{BOUNDS, Phase, ServiceWait};
    let began = Instant::now();
    let mut deadline = began + timeout;
    let mut service = ServiceWait::new(BOUNDS);
    let mut old_answering = true;
    loop {
        match tokio::time::timeout(Duration::from_secs(1), client.probe_running()).await {
            Ok(Ok(Some(hello))) if hello.instance_id != old.instance_id => {
                return if hello.build_version.as_deref() == Some(local_build_id().as_str()) {
                    HandBack::Recovered
                } else {
                    tracing::warn!(
                        target: "build_version_handshake",
                        service_build = ?hello.build_version,
                        "the service restarted its daemon on another build; stopping it so this \
                         build runs"
                    );
                    HandBack::OtherBuild
                };
            }
            Ok(Ok(Some(_))) => old_answering = true,
            Ok(Ok(None)) => old_answering = false,
            // A probe that learned nothing is neither an answer nor a gap.
            _ => {}
        }
        if Instant::now() >= deadline {
            let phase = match old_answering {
                true => Phase::Settled,
                // It runs `systemctl`, so off the executor.
                false => tokio::task::spawn_blocking(phase.clone())
                    .await
                    .unwrap_or(Phase::Settled),
            };
            if !service.goes_on(phase) {
                break;
            }
            deadline = Instant::now() + timeout;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tracing::warn!(
        target: "build_version_handshake",
        old_answering,
        "the service did not start its daemon again within {}s",
        began.elapsed().as_secs()
    );
    if old_answering {
        HandBack::Declined
    } else {
        HandBack::Recovered
    }
}

struct ProbeOutcome {
    response: AttachResponse,
    peer_pid: u32,
    /// The original connected [`IpcStream`] is held alive across the
    /// interactive prompt so the kernel can't recycle the daemon's PID
    /// while the user is deciding S/Q (PRD #103 PID-reuse mitigation —
    /// see [`ensure_compatible_daemon_or_die`]). Used for the
    /// re-resolved `peer_pid()` call right before SIGTERM.
    stream: IpcStream,
}

async fn probe_daemon(attach_path: &Path) -> Result<ProbeOutcome, HandshakeError> {
    let mut stream = IpcStream::connect(attach_path)
        .await
        .map_err(HandshakeError::Probe)?;
    let pid = peer_pid(&stream).map_err(HandshakeError::PeerPid)?;
    // Borrow-split so the original `stream` survives the Hello exchange
    // and can be held across the interactive prompt. `into_split()`
    // (which consumes the stream) would force us to reunite the halves
    // afterwards; the borrow-split over `&mut stream` is simpler.
    let resp = {
        let (mut rd, mut wr) = tokio::io::split(&mut stream);
        let req = AttachRequest::Hello {
            client_version: PROTOCOL_VERSION,
            // Same `local_build_id()` the comparison uses — keeps the
            // wire-advertised `client_build_version` consistent with the
            // value we're matching against, even under the test-only
            // `DOT_AGENT_DECK_BUILD_ID_OVERRIDE`.
            client_build_version: Some(local_build_id()),
            follow_on: false,
        };
        issue_command(&mut rd, &mut wr, &req)
            .await
            .map_err(|e| HandshakeError::Probe(io::Error::other(e.to_string())))?
    };
    Ok(ProbeOutcome {
        response: resp,
        peer_pid: pid,
        stream,
    })
}

/// What [`terminate_daemon_graceful`] actually did when it succeeded.
/// Phase 2 ignores the variant; Phase 3 (`daemon stop`) surfaces the
/// distinction to the user (`stopped` vs `force-killed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminateOutcome {
    /// SIGTERM was sufficient — the daemon went away within
    /// `grace_timeout`.
    Stopped,
    /// SIGTERM timed out and the caller had passed
    /// `force_kill_after = Some(...)`, so SIGKILL was sent and the
    /// daemon went away within that extra window.
    Killed,
}

/// Ask the daemon to stop (it is identified by PID, obtained from `peer_pid()`
/// on the attach socket) and poll for it to actually go away. `daemon-is-gone`
/// is detected via `UnixStream::connect` failure (or the socket file
/// being unlinked), polled every 100 ms up to `grace_timeout`. We don't
/// rely on the socket *file* disappearing because the daemon doesn't
/// unlink its socket inode on exit — only `bind(2)` cleanup on the
/// next start does — so file-existence polling would unconditionally
/// time out against a real production daemon.
///
/// This is the single graceful → poll → force escalation both flows share, and
/// it is `cfg`-free: *how* each half is delivered is the platform's business
/// (PRD #163 M3, [`crate::platform::proc::GRACEFUL_STOP_DELIVERY`]). Unix sends
/// `SIGTERM` then `SIGKILL`; Windows, which has neither, sends the shared
/// `KIND_SHUTDOWN`/ACK frame then `TerminateProcess`. "SIGTERM"/"SIGKILL" below
/// name the two *stages*, not the Unix signals specifically.
///
/// Phase 2 (TUI prompt) calls this with `force_kill_after = None` and
/// surfaces a timeout as [`HandshakeError::TerminateTimedOut`]. Phase 3
/// (`daemon stop --force`) passes a non-`None` second window: on
/// SIGTERM timeout we escalate to SIGKILL and poll for an additional
/// `force_kill_after` before giving up. The graceful path is shared so
/// the two flows can't diverge.
///
/// Returns:
/// - `Ok(TerminateOutcome::Stopped)` — SIGTERM took effect within
///   `grace_timeout`.
/// - `Ok(TerminateOutcome::Killed)` — SIGTERM timed out, SIGKILL was
///   delivered, and the daemon went away within `force_kill_after`.
///   Only reachable when `force_kill_after.is_some()`.
/// - `Err(HandshakeError::TerminateTimedOut)` — daemon still alive after
///   both timeouts (or just `grace_timeout` if no escalation requested).
/// - `Err(HandshakeError::TerminateFailed(_))` — `libc::kill` itself
///   failed (typically ESRCH if the daemon already exited between
///   probe and kill, or EINVAL if the caller passed pid 0 — refused up
///   front).
pub async fn terminate_daemon_graceful(
    pid: u32,
    endpoint: &LocalEndpoint,
    grace_timeout: Duration,
    force_kill_after: Option<Duration>,
) -> Result<TerminateOutcome, HandshakeError> {
    // PRD #741 M2: `&LocalEndpoint` rather than `&Path`. `pid` reached this
    // function from `peer_pid()` on a connected attach socket, which names a
    // process on THIS machine — so both the address polled below and the pid
    // terminated have to belong to the same local daemon, and the type is what
    // keeps a remote deck's address out of the pairing.
    let attach_path = endpoint.path();
    // TOCTOU residual risk: between `peer_pid()` (on the connected
    // attach socket) reading this PID and the SIGTERM below, the
    // daemon could exit and the kernel could recycle the PID for an
    // unrelated process. We accept the window because:
    //   1. The caller (handshake / `daemon stop`) holds the attach
    //      socket connection open across this call. While the kernel
    //      considers our peer alive on that fd, it won't reuse the
    //      PID for *another* process — recycling only happens after
    //      the original process is fully reaped. So a same-UID PID
    //      collision requires the daemon to die, reap, and a new
    //      same-UID process to claim the recycled PID, all within
    //      one syscall worth of latency. Vanishingly small in
    //      practice.
    //   2. If we do hit that window, the worst case is a SIGTERM
    //      delivered to an unrelated same-UID process — uid-equality
    //      is already enforced by the daemon's attach-socket trust
    //      check upstream, so we can't cross a security boundary.
    // Documenting rather than mitigating further: the `kill(pid, 0)`
    // double-check the auditor suggested would only narrow the window,
    // not close it (the recycle could still happen between the
    // `kill(_, 0)` and the `kill(_, SIGTERM)`).
    //
    // PRD #42 M1: the pid-guard + signal delivery moved to
    // `crate::platform::proc::{terminate_pid, force_kill_pid}` (Unix `kill`;
    // Windows `TerminateProcess`, PRD #163 M3). Guard failures (pid 0 /
    // overflow) and `kill` errors both surface as `TerminateFailed`.
    //
    // PRD #163 M3 — the *graceful* half is delivered differently per platform and
    // the platform module owns the choice (`proc::GRACEFUL_STOP_DELIVERY`), so
    // this shared state machine (graceful → poll → force) stays `cfg`-free and
    // both flows through it — `daemon stop` and the build-mismatch prompt — keep
    // behaving identically. Unix keeps its out-of-band `SIGTERM` below, which is
    // what lets `daemon stop` drive a daemon predating every protocol surface
    // (zero protocol bytes). Windows has no `SIGTERM`, so the graceful request is
    // the EXISTING, cross-platform `KIND_SHUTDOWN`/ACK frame — same wire on every
    // platform, no per-platform protocol branch — and `TerminateProcess` (via
    // `force_kill_pid`) stays the escalation.
    if crate::platform::proc::GRACEFUL_STOP_DELIVERY
        == crate::platform::proc::GracefulStopDelivery::ShutdownProtocol
    {
        request_shutdown_over_protocol(attach_path).await;
    }

    // The `AlreadyGone` (Unix `ESRCH`) arm is a clean already-gone success:
    // there is no live process to wait on, so — exactly like `main` — we
    // short-circuit straight to `Stopped` without entering the poll/escalate
    // loop below. `Delivered` means the signal reached a live process that may
    // still be shutting down, so we fall through and poll for it to vanish.
    match crate::platform::proc::terminate_pid(pid).map_err(HandshakeError::TerminateFailed)? {
        crate::platform::proc::TerminateSignal::AlreadyGone => {
            return Ok(TerminateOutcome::Stopped);
        }
        crate::platform::proc::TerminateSignal::Delivered => {}
    }
    if poll_daemon_gone(attach_path, grace_timeout).await {
        return Ok(TerminateOutcome::Stopped);
    }
    let Some(kill_grace) = force_kill_after else {
        return Err(HandshakeError::TerminateTimedOut);
    };
    crate::platform::proc::force_kill_pid(pid).map_err(HandshakeError::TerminateFailed)?;
    if poll_daemon_gone(attach_path, kill_grace).await {
        Ok(TerminateOutcome::Killed)
    } else {
        Err(HandshakeError::TerminateTimedOut)
    }
}

/// PRD #163 M3 — ask the daemon to shut itself down over the existing
/// `KIND_SHUTDOWN`/ACK protocol. The graceful step on platforms whose
/// [`crate::platform::proc::GRACEFUL_STOP_DELIVERY`] is
/// [`GracefulStopDelivery::ShutdownProtocol`](crate::platform::proc::GracefulStopDelivery::ShutdownProtocol)
/// (Windows: no `SIGTERM` exists, and a `DETACHED_PROCESS` daemon shares no
/// console, so `CTRL_BREAK` cannot reach it either).
///
/// **Best-effort, infallible on purpose.** Every failure mode — no daemon
/// listening, a wedged daemon that never acks, a build too old to know the frame
/// — must fall through to the caller's poll + force escalation rather than abort
/// it, which is exactly how a Unix `SIGTERM` the daemon ignores behaves. So the
/// error is logged and swallowed; the authoritative "did it work" signal is
/// [`poll_daemon_gone`], not the ack.
///
/// The wire is the plain cross-platform frame ([`DaemonClient::send_shutdown`],
/// PRD #92 F1) — no platform branches inside the protocol, and no new protocol
/// surface for this PRD.
async fn request_shutdown_over_protocol(attach_path: &Path) {
    if let Err(e) = DaemonClient::new(attach_path.to_path_buf())
        .send_shutdown()
        .await
    {
        tracing::debug!(
            path = %attach_path.display(),
            error = %e,
            "KIND_SHUTDOWN request was not acknowledged; falling through to the poll and force \
             escalation"
        );
    }
}

/// Poll until the daemon stops answering connects on `attach_path`, or
/// `budget` elapses. Returns `true` on the former. Used by
/// [`terminate_daemon_graceful`]'s wait loops and by the local wire stop
/// ([`crate::daemon_stop::run_daemon_stop`]).
///
/// "Daemon is gone" is `UnixStream::connect` failure (typically
/// `ECONNREFUSED` against a stale inode after the listener fd was
/// closed, or `ENOENT` if something out-of-band unlinked the file).
/// File-existence alone is not a reliable signal — the daemon process
/// does not unlink its socket on exit; only the next `daemon serve`'s
/// `bind(2)` cleanup does — so a file-existence poll would unconditionally
/// time out against a real production daemon that just died.
pub(crate) async fn poll_daemon_gone(attach_path: &Path, budget: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < budget {
        // PRD #163 M3: the file-existence short-circuit is only meaningful where
        // the endpoint *is* a filesystem object. A `\\.\pipe\…` name is not — it
        // has no on-disk presence, so `exists()` is permanently false — and an
        // unconditional check would declare every live Windows daemon gone on the
        // first iteration: `daemon stop` would report `Stopped` for a daemon that
        // is still running and never reach the `TerminateProcess` escalation.
        // Where the endpoint has no filesystem presence, the connect attempt below
        // is the only liveness signal (and it is the authoritative one on both
        // platforms).
        // PRD #741 M3: three-valued now. `poll_daemon_gone` is reached only
        // from the terminate path, which is `LocalEndpoint`-only by type since
        // M2, so the presence is the local one — and for a remote deck the
        // short-circuit would be wrong a third way, reading the tunnel's socket
        // as the daemon's.
        if crate::platform::ipc::LOCAL_ENDPOINT_PRESENCE.availability(attach_path)
            == crate::platform::ipc::EndpointAvailability::Absent
        {
            return true;
        }
        // A busy pipe is a live daemon's: one that wedged with its only
        // pending instance taken answers nothing else, and reading that as
        // "gone" would report it stopped and skip the escalation.
        match IpcStream::connect(attach_path).await {
            Err(e) if !crate::platform::ipc::is_endpoint_busy(&e) => return true,
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

// ---------------------------------------------------------------------------
// Rendering / interactive prompt
// ---------------------------------------------------------------------------

/// PRD #161 FIX 4 — render-seam backstop. Strip characters from a
/// daemon-supplied string that could perturb or spoof the live terminal when
/// echoed into the mismatch prompt. On a build-mismatch the daemon's own
/// `is_valid_display_name` gate cannot be assumed to have run, and it permits
/// Unicode bidi overrides (U+202E etc.) and U+0085 anyway, so we re-validate
/// CLIENT-SIDE at the render seam — without touching the global
/// `is_valid_display_name` semantics. Strips:
///   - C0 control bytes (`< 0x20`) and `0x7F` (DEL),
///   - C1 controls (`0x80..=0x9F`, including U+0085 NEL) — covered by
///     [`char::is_control`],
///   - Unicode bidirectional format / override codepoints (U+202A..=U+202E,
///     U+2066..=U+2069, U+200E/U+200F, U+061C) that can visually reorder or
///     spoof the rendered text.
///
/// `keep_newlines` retains `\n` for the whole-prompt backstop pass (the
/// prompt's own line structure is ours and trusted); the per-name pass passes
/// `false` so an embedded newline in a name can't inject extra prompt lines.
///
/// Issue #670 moved the filter itself to
/// [`crate::untrusted_text::strip_control_and_bidi`], which is now the one
/// implementation shared with the hook-event ingest path. This wrapper stays
/// so the prompt's own call sites keep naming what they are protecting.
fn sanitize_for_prompt(s: &str, keep_newlines: bool) -> String {
    crate::untrusted_text::strip_control_and_bidi(s, keep_newlines)
}

/// Render the non-TTY (CI / piped-stdout) error message. Trailing
/// newline included so the caller can write it directly.
///
/// Both build ids go through [`sanitize_for_prompt`] — the same sanitizer the
/// interactive path applies at its render seam. The daemon's build id arrives
/// over the wire from a possibly-remote daemon, so an ESC or bidi sequence in it
/// could otherwise clear or spoof the terminal (or the redirected log) this
/// message lands in. Newlines are stripped too: this is a two-line message whose
/// line structure is ours, not the daemon's.
fn render_non_tty_error(daemon_build: Option<&str>, local_build: &str) -> String {
    let daemon_display = sanitize_for_prompt(daemon_build.unwrap_or("<unknown>"), false);
    let local_display = sanitize_for_prompt(local_build, false);
    format!(
        "error: local daemon is build {daemon_display} but this TUI is build {local_display}\n\
         recover with: dot-agent-deck daemon stop\n"
    )
}

/// Render the interactive mismatch prompt as plain newline-separated
/// text. Raw-mode display converts `\n` to `\r\n` at write time so
/// tests can assert on the canonical form. Trailing newline omitted so
/// the cursor sits one line below the prompt body.
///
/// PRD #161 Part A: this prompt is only ever shown when agents are
/// running (the no-agents path restarts silently with no prompt), so it
/// always names the live agents (their display names, from the hello
/// reply's `running_agents`) and offers a single-key consent: `s` to
/// restart (stopping the agents), any other key to keep the existing
/// daemon and continue.
///
/// Issue #405: under a protocol skew the prompt says so, and its decline key is
/// relabelled — declining still keeps the daemon and its agents, but this binary
/// exits instead of attaching, so "keep current daemon" alone would promise an
/// attach that is not coming.
#[cfg(test)]
fn render_mismatch_prompt(
    daemon_build: Option<&str>,
    local_build: &str,
    agents: &[String],
    protocol: ProtocolCheck,
) -> String {
    render_mismatch_prompt_with(daemon_build, local_build, agents, &[], protocol)
}

/// PRD #1790: the L1 seam for the mismatch prompt with a restart forecast:
/// the prompt a person sees when this binary's build differs from the running
/// daemon's and the attach protocol matches, with each agent's line saying
/// what the restart does to it (`forecast[i]` for `agents[i]`; `None`, or a
/// shorter `forecast`, keeps that line's older wording).
pub fn render_mismatch_prompt_forecast(
    daemon_build: Option<&str>,
    local_build: &str,
    agents: &[String],
    forecast: &[Option<ComesBack>],
) -> String {
    render_mismatch_prompt_with(
        daemon_build,
        local_build,
        agents,
        forecast,
        ProtocolCheck::Compatible,
    )
}

/// PRD #1790: the restart forecast for `agents`, in their order: this
/// build's over the local state directory where it names the agent (matched
/// by the agent's id the daemon's summary gives, else by a label only one
/// agent has; [`merge_restart_forecast_by_id`]), since this build is the one
/// a restart brings up and restores them (review R11); else the daemon's
/// (`summary.forecast`) when it gave one per agent. Empty when neither says
/// anything.
async fn restart_forecast(
    summary: Option<&RunningAgentsSummary>,
    agents: &[String],
) -> Vec<Option<ComesBack>> {
    let state_dir = crate::config::state_dir();
    let local =
        tokio::task::spawn_blocking(move || crate::auto_restore::local_forecast(&state_dir).ok())
            .await
            .ok()
            .flatten();
    merge_restart_forecast_by_id(
        summary.map(|summary| summary.forecast.as_slice()),
        agents,
        summary.map_or(&[], |summary| summary.ids.as_slice()),
        local.as_ref(),
    )
}

/// [`restart_forecast`]'s choice, given what each side said, from a daemon
/// that names no ids.
#[cfg(test)]
pub(crate) fn merge_restart_forecast(
    daemon: Option<&[Option<ComesBack>]>,
    agents: &[String],
    local: Option<&crate::auto_restore::LocalForecast>,
) -> Vec<Option<ComesBack>> {
    merge_restart_forecast_by_id(daemon, agents, &[], local)
}

/// [`restart_forecast`]'s choice, given what each side said. `ids` are the
/// agents' ids in the order of `agents`, when the daemon named them.
///
/// PR #2660 review (Greptile): this build's forecast of an agent is the one
/// local agent that is that agent: the one with its id, else the one with its
/// label when no other running agent and no other local agent shares that
/// label. Two agents with one label are told apart by id or not at all, so
/// one never gets the other's forecast; each then gets the daemon's own, or
/// none.
pub(crate) fn merge_restart_forecast_by_id(
    daemon: Option<&[Option<ComesBack>]>,
    agents: &[String],
    ids: &[String],
    local: Option<&crate::auto_restore::LocalForecast>,
) -> Vec<Option<ComesBack>> {
    let daemon = daemon.filter(|forecast| forecast.len() == agents.len());
    if daemon.is_none() && local.is_none() {
        return Vec::new();
    }
    let ids = (ids.len() == agents.len()).then_some(ids);
    // The one local agent `matches` picks out, if exactly one does.
    let only = |matches: &dyn Fn(&crate::auto_restore::LocalForecastAgent) -> bool| {
        let mut found = local
            .into_iter()
            .flat_map(|local| local.agents.iter())
            .filter(|agent| matches(agent));
        match (found.next(), found.next()) {
            (Some(agent), None) => Some(agent.comes_back),
            _ => None,
        }
    };
    agents
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let by_id = ids.and_then(|ids| only(&|agent| agent.id == ids[i]));
            let by_label = || {
                if agents.iter().filter(|other| *other == name).count() != 1 {
                    return None;
                }
                only(&|agent| agent.label.as_deref() == Some(name.as_str()))
                    .or_else(|| only(&|agent| agent.id == *name))
            };
            by_id
                .or_else(|| if ids.is_some() { None } else { by_label() })
                .or_else(|| daemon.and_then(|forecast| forecast[i]))
        })
        .collect()
}

fn render_mismatch_prompt_with(
    daemon_build: Option<&str>,
    local_build: &str,
    agents: &[String],
    forecast: &[Option<ComesBack>],
    protocol: ProtocolCheck,
) -> String {
    let daemon_display = daemon_build.unwrap_or("<unknown>");
    let mut out = String::new();
    out.push_str(&format!(
        "⚠  Daemon version mismatch  ({n} agent(s) running)\n",
        n = agents.len()
    ));
    out.push_str(&format!("   running daemon:  {daemon_display}\n"));
    out.push_str(&format!("   this binary:     {local_build}\n"));
    if let ProtocolCheck::Skewed { daemon } = protocol {
        out.push('\n');
        out.push_str(&format!(
            "   This binary cannot attach to it: {}.\n",
            describe_protocol_skew(daemon)
        ));
    }
    out.push('\n');
    // PRD #1790: with a forecast, the heading says the agents restart and each
    // line says what becomes of it; without one, the older wording.
    if forecast.iter().any(Option::is_some) {
        out.push_str("   Restarting to upgrade restarts these agents:\n");
    } else {
        out.push_str("   Restarting to upgrade will stop these agents:\n");
    }
    for (i, name) in agents.iter().enumerate() {
        // FIX 4: sanitize each daemon-supplied name at the render seam so a
        // control / bidi codepoint can't perturb or spoof this line.
        let name = sanitize_for_prompt(name, false);
        out.push_str(&format!(
            "   {}\n",
            crate::interrupted_work::forecast_line(
                &name,
                forecast.get(i).copied().flatten().as_ref()
            )
        ));
    }
    out.push('\n');
    match protocol {
        ProtocolCheck::Compatible => out.push_str(
            "   [S] restart daemon and continue   [any other key] keep current daemon\n",
        ),
        ProtocolCheck::Skewed { .. } => out.push_str(
            "   [S] restart daemon and continue   [any other key] exit, leaving the daemon running\n",
        ),
    }
    out
}

/// Issue #405 — the protocol half of the refusal's first line, shared with the
/// prompt so both say it the same way.
fn describe_protocol_skew(daemon: Option<u32>) -> String {
    match daemon {
        Some(daemon) => format!(
            "the daemon speaks attach protocol v{daemon}, but this binary speaks v{PROTOCOL_VERSION}"
        ),
        None => format!(
            "the daemon predates the attach-protocol version field, and this binary speaks \
             v{PROTOCOL_VERSION}"
        ),
    }
}

/// Issue #405 — the refusal printed when this binary will not attach to a
/// daemon on another attach protocol. Trailing newline included.
///
/// It has to be actionable because agents may be running under that daemon:
/// it names both protocol numbers, both builds and the agents, says the
/// daemon was left running, and gives both ways out — the daemon's own build,
/// which keeps the agents, or `daemon stop`, which is stated to stop them.
/// Everything the daemon supplied (its build id, agent names) goes through
/// [`sanitize_for_prompt`] with newlines stripped, as the build-id hint does.
fn render_protocol_refusal(
    daemon_protocol: Option<u32>,
    daemon_build: Option<&str>,
    local_build: &str,
    agents: &[String],
) -> String {
    let daemon_display = sanitize_for_prompt(daemon_build.unwrap_or("<unknown>"), false);
    let local_display = sanitize_for_prompt(local_build, false);
    let mut out = String::new();
    out.push_str(&format!(
        "error: {}\n",
        HandshakeError::ProtocolMismatch {
            daemon: daemon_protocol,
            local: PROTOCOL_VERSION,
        }
    ));
    out.push_str(&format!("   running daemon:  {daemon_display}\n"));
    out.push_str(&format!("   this binary:     {local_display}\n"));
    out.push('\n');
    out.push_str(
        "   Not attaching: across an attach-protocol change the dashboard would look normal\n\
         \x20  while every event this binary cannot decode was silently dropped.\n",
    );
    out.push('\n');
    if agents.is_empty() {
        out.push_str(
            "   The daemon is still running; this binary could not tell which agents are\n\
             \x20  running under it.\n",
        );
    } else {
        out.push_str(&format!(
            "   The daemon is still running, and so are its {n} agent(s):\n",
            n = agents.len()
        ));
        for name in agents {
            out.push_str(&format!("   {}\n", sanitize_for_prompt(name, false)));
        }
    }
    out.push('\n');
    let own_build = match daemon_build {
        Some(_) => format!("the daemon's own build ({daemon_display})"),
        None => "the build that started the daemon".to_string(),
    };
    out.push_str(&format!(
        "   To keep them: attach with {own_build} instead of this binary.\n"
    ));
    out.push_str(
        "   To use this binary: `dot-agent-deck daemon stop` (which stops those agents too),\n\
         \x20  then relaunch.\n",
    );
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InteractiveDecision {
    /// Restart the daemon (stopping its agents) and continue on a fresh one.
    Restart,
    /// Keep the existing daemon and continue attached to it (agents intact).
    Decline,
}

/// Render the prompt in raw mode and block on `crossterm::event::read`
/// until the user makes a choice. PRD #161 Part A: a single `s`/`S` (without
/// Ctrl) is the ONLY affirmative key and consents to the restart; **any other
/// key** DECLINES, which keeps the existing daemon (D4 never-strand) and
/// matches the prompt's advertised "[any other key] keep current daemon" (FIX
/// 2). The old two-`S` double-confirm is gone — there is no longer an exit path
/// on a TTY, so a second confirmation buys nothing.
///
/// Runs on a blocking thread because `crossterm::event::read` is
/// synchronous; the caller spawn_blocking()s this function.
fn interactive_prompt(
    daemon_build: Option<&str>,
    local_build: &str,
    agents: &[String],
    forecast: &[Option<ComesBack>],
    protocol: ProtocolCheck,
) -> InteractiveDecision {
    use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
    use crossterm::terminal::{disable_raw_mode, enable_raw_mode};

    struct RawModeGuard;
    impl Drop for RawModeGuard {
        fn drop(&mut self) {
            let _ = disable_raw_mode();
        }
    }
    struct MarkedPasteGuard;
    impl Drop for MarkedPasteGuard {
        fn drop(&mut self) {
            let _ = crossterm::execute!(std::io::stdout(), DisableBracketedPaste);
        }
    }

    let prompt = render_mismatch_prompt_with(daemon_build, local_build, agents, forecast, protocol);
    // Dropped in reverse, so the reading has stopped before the terminal is
    // put back.
    let _ctrl_break = crate::platform::tty_state::ignore_ctrl_break();
    let raw_ok = enable_raw_mode().is_ok();
    let _guard = raw_ok.then_some(RawModeGuard);
    // Before the question is drawn, so that no paste into it comes unmarked.
    let _marked = MarkedPasteGuard;
    let _ = crossterm::execute!(std::io::stdout(), EnableBracketedPaste);
    let _reading = crate::terminal_input::start();

    let render = |body: &str| {
        let mut out = std::io::stdout().lock();
        // FIX 4 (render-seam backstop): strip control / bidi codepoints from
        // the whole body just before it reaches the live terminal — a
        // defense-in-depth pass over and above the per-name sanitize in
        // `render_mismatch_prompt`, so nothing daemon-supplied (the agent
        // names AND the echoed daemon build string) can perturb or spoof the
        // terminal. `\n` is preserved (it is the prompt's own line structure)
        // and then expanded to `\r\n` below: raw mode disables cooked LF→CRLF
        // translation, so each `\n` must become `\r\n` for the prompt to land
        // on consecutive left-aligned lines.
        let safe = sanitize_for_prompt(body, true);
        let with_cr = safe.replace('\n', "\r\n");
        let _ = out.write_all(with_cr.as_bytes());
        let _ = out.flush();
    };
    render(&prompt);

    // A read error in raw mode (terminal yanked, TTY closed) is functionally
    // equivalent to the user dismissing. Decline safely (keeping the existing
    // daemon) rather than looping on a broken fd.
    read_answer().unwrap_or(InteractiveDecision::Decline)
}

/// How soon after a key another one shows that nobody pressed them: shorter
/// than a held key's repeat, and not felt as a delay of the answer.
const NOT_TYPED: Duration = Duration::from_millis(20);

/// Wait for the key that answers the version question.
///
/// A paste never does. Most terminals mark one, and it is then no key at all
/// ([`prompt_answer`]). Where none is marked, as on a Windows console, its keys
/// arrive together, so a key with another right behind it answers nothing. A
/// single character pasted there is the one that cannot be told from a key.
fn read_answer() -> io::Result<InteractiveDecision> {
    use crate::terminal_input::{poll, read};
    loop {
        let Some(decision) = prompt_answer(&read()?) else {
            continue;
        };
        let mut alone = true;
        while poll(NOT_TYPED)? {
            alone &= prompt_answer(&read()?).is_none();
        }
        if alone {
            return Ok(decision);
        }
    }
}

/// What `event` answers to the version question, or `None` when it answers
/// nothing.
///
/// Only a key **press** answers. Windows also reports each key's release, and
/// the first event the prompt reads there is the release of the Enter that
/// started the deck: counted as "any other key", it answered "keep" before the
/// question could be read.
fn prompt_answer(event: &crossterm::event::Event) -> Option<InteractiveDecision> {
    use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};

    let Event::Key(key) = event else {
        return None;
    };
    if key.kind != KeyEventKind::Press {
        return None;
    }
    Some(match key.code {
        // The ONLY affirmative key: a single `s`/`S` (without Ctrl) restarts.
        KeyCode::Char('s' | 'S') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            InteractiveDecision::Restart
        }
        // FIX 2: every other key declines → keep the existing daemon,
        // matching the prompt's advertised "[any other key] keep current
        // daemon" (D4 never-strand). This includes the explicit dismiss
        // keys (`Esc`/`q`/`n`/`Enter`/`Ctrl+C`/`Ctrl+D`) and any
        // unrecognized key, which previously fell through to a no-op
        // `continue` that contradicted the rendered text.
        _ => InteractiveDecision::Decline,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    /// PRD #1487: only an explicit `1` keeps the daemon; anything else (unset,
    /// empty, `0`, `true`) leaves the ordinary mismatch handling in charge.
    #[test]
    fn keep_daemon_is_requested_only_by_an_explicit_one() {
        assert!(keep_daemon_requested(Some("1")));
        for value in [None, Some(""), Some("0"), Some("true"), Some(" 1")] {
            assert!(!keep_daemon_requested(value), "{value:?}");
        }
    }

    /// PRD #2828: on Windows the release of the Enter that started the deck is
    /// the first event the version question reads, and it must not answer it.
    #[test]
    fn only_a_key_press_answers_the_version_question() {
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
        let key =
            |code, modifiers, kind| Event::Key(KeyEvent::new_with_kind(code, modifiers, kind));
        let none = KeyModifiers::NONE;
        for code in [KeyCode::Enter, KeyCode::Char('s'), KeyCode::Char('x')] {
            for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
                assert_eq!(prompt_answer(&key(code, none, kind)), None, "{code:?}");
            }
        }
        assert_eq!(prompt_answer(&Event::FocusGained), None);
        assert_eq!(prompt_answer(&Event::Paste("s".into())), None);
        assert_eq!(prompt_answer(&Event::Resize(80, 24)), None);

        let press = KeyEventKind::Press;
        for code in [KeyCode::Char('s'), KeyCode::Char('S')] {
            assert_eq!(
                prompt_answer(&key(code, none, press)),
                Some(InteractiveDecision::Restart)
            );
        }
        for (code, modifiers) in [
            (KeyCode::Enter, none),
            (KeyCode::Esc, none),
            (KeyCode::Char('x'), none),
            (KeyCode::Char('s'), KeyModifiers::CONTROL),
        ] {
            assert_eq!(
                prompt_answer(&key(code, modifiers, press)),
                Some(InteractiveDecision::Decline),
                "{code:?}"
            );
        }
    }

    /// PRD #163 M3 — the protocol-delivered graceful stop is best-effort: asked
    /// against an endpoint no daemon is listening on it must return normally
    /// (never panic, never propagate) so the caller still reaches its poll +
    /// force escalation. Host-agnostic — the connect fails as `NotFound` on Unix
    /// and as `ERROR_FILE_NOT_FOUND` on Windows, and both are swallowed.
    ///
    /// The sibling half of this contract — that Unix never takes this path at all,
    /// keeping `daemon stop`'s zero-protocol-bytes property — is pinned by
    /// `platform::proc`'s `graceful_stop_delivery_matches_the_platform_mechanism`.
    #[tokio::test]
    async fn shutdown_over_protocol_is_best_effort_when_no_daemon_answers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let endpoint = if cfg!(windows) {
            std::path::PathBuf::from(format!(
                r"\\.\pipe\dot-agent-deck-test-no-daemon-{}",
                std::process::id()
            ))
        } else {
            dir.path().join("absent.sock")
        };

        // Returns `()`; the assertion is that it resolves at all — promptly, and
        // without unwinding — rather than failing the stop flow.
        tokio::time::timeout(
            Duration::from_secs(10),
            request_shutdown_over_protocol(&endpoint),
        )
        .await
        .expect("a missing daemon must not stall the graceful-stop request");
    }

    /// PRD #163 M3 — "the daemon is gone" must not hinge on the endpoint existing
    /// as a *file*: a `\\.\pipe\…` name never does, so on Windows the answer has
    /// to come from the connect attempt. Pinning it here keeps both platforms
    /// honest: an absent endpoint resolves to `true`, and it does so well inside
    /// the budget rather than by burning it.
    #[tokio::test]
    async fn poll_daemon_gone_reports_gone_for_an_absent_endpoint() {
        let dir = tempfile::tempdir().expect("tempdir");
        let endpoint = if cfg!(windows) {
            std::path::PathBuf::from(format!(
                r"\\.\pipe\dot-agent-deck-test-absent-{}",
                std::process::id()
            ))
        } else {
            dir.path().join("absent.sock")
        };

        let budget = Duration::from_secs(5);
        let started = Instant::now();
        assert!(
            poll_daemon_gone(&endpoint, budget).await,
            "an endpoint nothing is listening on must read as 'daemon gone'"
        );
        assert!(
            started.elapsed() < budget,
            "the answer must come from the failed connect, not from exhausting the budget"
        );
    }

    /// Issue #405 — a scripted daemon on a Unix socket in a tempdir that answers
    /// every `hello` with `server_version` / `build_version` as given and ONE
    /// running agent. The agent is load-bearing for safety, not just for the
    /// scenario: `peer_pid()` on this socket is the TEST process, so a path that
    /// reached `terminate_and_recover` would SIGTERM the test itself. A non-zero
    /// `running_agents` keeps every run off the silent-restart arm, and the
    /// callers skip when stdout is a terminal, which keeps them off the prompt.
    #[cfg(unix)]
    async fn scripted_daemon(
        server_version: Option<u32>,
        build_version: String,
    ) -> (
        tempfile::TempDir,
        LocalEndpoint,
        tokio::task::JoinHandle<()>,
    ) {
        use crate::daemon_protocol::{KIND_REQ, bind_attach_listener, read_frame, write_resp};
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("skewed-daemon.sock");
        let listener = bind_attach_listener(&path).expect("bind scripted daemon");
        let server = tokio::spawn(async move {
            while let Ok(Ok(mut stream)) =
                tokio::time::timeout(Duration::from_millis(500), listener.accept()).await
            {
                let Ok(Some((KIND_REQ, _payload))) = read_frame(&mut stream).await else {
                    continue;
                };
                let resp = AttachResponse {
                    server_version,
                    build_version: Some(build_version.clone()),
                    ..AttachResponse::hello(PROTOCOL_VERSION)
                }
                .with_running_agents(RunningAgentsSummary {
                    count: 1,
                    names: vec!["alpha".into()],
                    ..RunningAgentsSummary::default()
                });
                let _ = write_resp(&mut stream, &resp).await;
            }
        });
        (dir, LocalEndpoint::at(path), server)
    }

    /// Issue #2861: the TUI's hand-back waits for a service whose stop
    /// outlasts its wait, so it attaches to the service's daemon rather than
    /// starting one beside it. Control: a service that has settled with no
    /// daemon ends the wait, and the caller starts this build.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_hand_back_waits_out_a_service_that_is_still_stopping() {
        use crate::daemon_protocol::{bind_attach_listener, read_frame, write_resp};
        use crate::service_wait::Phase;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        for (phase, came_back) in [(Phase::Stopping, true), (Phase::Settled, false)] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("attach.sock");
            let asked = Arc::new(AtomicUsize::new(0));
            let (asked_for_service, at) = (asked.clone(), path.clone());
            // The service: its daemon listens once the wait has run out twice.
            let service = tokio::spawn(async move {
                while asked_for_service.load(Ordering::SeqCst) < 2 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let listener = bind_attach_listener(&at).expect("the service's daemon binds");
                while let Ok(mut stream) = listener.accept().await {
                    let _ = read_frame(&mut stream).await;
                    let mut hello = AttachResponse::hello(PROTOCOL_VERSION);
                    hello.instance_id = Some("the-services".into());
                    hello.build_version = Some(local_build_id());
                    let _ = write_resp(&mut stream, &hello).await;
                }
            });
            let mut old = AttachResponse::hello(PROTOCOL_VERSION);
            old.instance_id = Some("old".into());
            let client = DaemonClient::new(path.clone());
            let asking = asked.clone();
            let outcome = wait_for_service(&client, &old, Duration::from_millis(50), move || {
                asking.fetch_add(1, Ordering::SeqCst);
                phase
            })
            .await;
            assert_eq!(outcome, HandBack::Recovered, "{phase:?}");
            assert_eq!(
                matches!(client.probe_running().await, Ok(Some(_))),
                came_back,
                "{phase:?}: whether the service's daemon answers when the wait ends"
            );
            service.abort();
        }
    }

    /// Issue #405 — under `--nocapture` on a terminal, the agents-present arm
    /// would render the interactive prompt and block on a keypress. These tests
    /// are about the non-TTY outcome, so they step aside rather than hang.
    #[cfg(unix)]
    fn stdout_is_a_terminal_so_skip(test: &str) -> bool {
        if std::io::stdout().is_terminal() {
            eprintln!("SKIP: {test}: stdout is a terminal, which would reach the prompt");
            return true;
        }
        false
    }

    /// Issue #405 — the defect as reported: a daemon whose build id matches but
    /// whose attach protocol does not must NOT be attached to. Build-id equality
    /// normally implies protocol equality, but two uncommitted builds of one
    /// commit share a `-dirty` id, so `Match` alone never proved it. Pre-fix
    /// this returned `Ok(Match)` — attached — without reading `server_version`.
    #[cfg(unix)]
    #[tokio::test]
    async fn protocol_skew_is_refused_even_when_build_ids_match() {
        if stdout_is_a_terminal_so_skip("protocol_skew_is_refused_even_when_build_ids_match") {
            return;
        }
        let newer = PROTOCOL_VERSION + 1;
        let (_dir, endpoint, server) = scripted_daemon(Some(newer), local_build_id()).await;
        let result = ensure_compatible_daemon_or_die(&endpoint).await;
        server.abort();
        match result {
            Ok(outcome) => panic!(
                "attached ({outcome:?}) to a daemon speaking protocol v{newer} from a binary \
                 speaking v{PROTOCOL_VERSION}"
            ),
            Err(e) => {
                let msg = e.to_string();
                assert!(
                    msg.contains(&format!("v{newer}"))
                        && msg.contains(&format!("v{PROTOCOL_VERSION}")),
                    "the refusal must name both protocol versions, got: {msg}"
                );
            }
        }
    }

    /// Issue #405 — the reproduction's own pairing: build ids differ AND the
    /// protocol differs, agents are live, stdout is a pipe. Pre-fix this exited
    /// with the build-id hint alone, which never says the two cannot talk.
    #[cfg(unix)]
    #[tokio::test]
    async fn protocol_skew_with_agents_on_a_pipe_is_refused_naming_the_protocol() {
        if stdout_is_a_terminal_so_skip(
            "protocol_skew_with_agents_on_a_pipe_is_refused_naming_the_protocol",
        ) {
            return;
        }
        let older = PROTOCOL_VERSION - 1;
        let (_dir, endpoint, server) =
            scripted_daemon(Some(older), "0.1.0-g0000old".to_string()).await;
        let result = ensure_compatible_daemon_or_die(&endpoint).await;
        server.abort();
        let err = result.expect_err("a protocol-skewed daemon with live agents must be refused");
        let msg = err.to_string();
        assert!(
            msg.contains(&format!("v{older}")) && msg.contains(&format!("v{PROTOCOL_VERSION}")),
            "the refusal must name both protocol versions, got: {msg}"
        );
    }

    /// Issue #405 — a daemon that predates the version field (no
    /// `server_version` at all) is refused too, matching the desktop's
    /// `classify_handshake`, which requires `Some(PROTOCOL_VERSION)` exactly.
    #[cfg(unix)]
    #[tokio::test]
    async fn daemon_without_a_protocol_version_is_refused() {
        if stdout_is_a_terminal_so_skip("daemon_without_a_protocol_version_is_refused") {
            return;
        }
        let (_dir, endpoint, server) = scripted_daemon(None, local_build_id()).await;
        let result = ensure_compatible_daemon_or_die(&endpoint).await;
        server.abort();
        let err = result.expect_err("a daemon with no protocol version must not be attached to");
        assert!(
            err.to_string().contains("predates"),
            "the refusal must say the daemon predates the version field, got: {err}"
        );
    }

    /// Issue #405 control — the same scripted daemon at THIS build's protocol and
    /// build id still matches, so the refusals above are attributable to the
    /// protocol number and not to the scripted daemon itself.
    #[cfg(unix)]
    #[tokio::test]
    async fn matching_protocol_and_build_still_match() {
        let (_dir, endpoint, server) =
            scripted_daemon(Some(PROTOCOL_VERSION), local_build_id()).await;
        let result = ensure_compatible_daemon_or_die(&endpoint).await;
        server.abort();
        assert_eq!(
            result.expect("an identical daemon must be attached to"),
            HandshakeOutcome::Match
        );
    }

    /// Scenario: Decode the agent card's hooks-too-old notice, as this build
    /// writes it, with the integration-notice enum as 0.47.0 shipped it
    /// (protocol 11): the older reader cannot. This build speaks a newer
    /// protocol, and its startup handshake refuses a daemon that speaks 11
    /// and accepts its own, so a 0.47.0 client and a daemon that can send the
    /// notice never attach to each other.
    #[spec("inbox/claude/032")]
    #[test]
    fn claude_032_a_0_47_reader_of_hooks_too_old_is_refused_at_the_handshake() {
        #[derive(Debug, serde::Deserialize)]
        #[serde(rename_all = "snake_case")]
        #[allow(dead_code)]
        enum Released {
            CliTooOld,
            AdapterTooOld,
            NotArmed,
            RefreshFailed,
            RefreshFailedPi,
        }
        let written =
            serde_json::to_string(&crate::inbox_display::IntegrationNotice::HooksTooOld).unwrap();
        assert_eq!(written, r#""hooks_too_old""#);
        assert!(
            serde_json::from_str::<Released>(&written).is_err(),
            "a 0.47.0 reader cannot decode it"
        );
        const RELEASED_0_47: u32 = 11;
        const { assert!(PROTOCOL_VERSION > RELEASED_0_47) };
        assert_eq!(
            ProtocolCheck::of(Some(RELEASED_0_47)),
            ProtocolCheck::Skewed {
                daemon: Some(RELEASED_0_47)
            }
        );
        assert_eq!(
            ProtocolCheck::of(Some(PROTOCOL_VERSION)),
            ProtocolCheck::Compatible
        );
    }

    #[test]
    fn protocol_check_is_exact_equality() {
        // Issue #405: the desktop's `classify_handshake` rule, both directions.
        assert_eq!(
            ProtocolCheck::of(Some(PROTOCOL_VERSION)),
            ProtocolCheck::Compatible
        );
        for other in [Some(PROTOCOL_VERSION - 1), Some(PROTOCOL_VERSION + 1), None] {
            assert_eq!(
                ProtocolCheck::of(other),
                ProtocolCheck::Skewed { daemon: other },
                "{other:?} must not be compatible with v{PROTOCOL_VERSION}"
            );
        }
    }

    #[test]
    fn protocol_refusal_names_versions_builds_agents_and_both_ways_out() {
        // Issue #405: pinned character for character. The user may have live
        // agents under this daemon, so the message says they are still running,
        // names them, and offers the way out that keeps them before the one
        // that stops them.
        let msg = render_protocol_refusal(
            Some(PROTOCOL_VERSION + 1),
            Some("0.44.0-g1111new"),
            "0.43.0-g0000old",
            &["alpha".into(), "beta".into()],
        );
        let expected = format!(
            "error: daemon speaks attach protocol v{newer}, but this binary speaks v{local}\n\
             \x20  running daemon:  0.44.0-g1111new\n\
             \x20  this binary:     0.43.0-g0000old\n\
             \n\
             \x20  Not attaching: across an attach-protocol change the dashboard would look normal\n\
             \x20  while every event this binary cannot decode was silently dropped.\n\
             \n\
             \x20  The daemon is still running, and so are its 2 agent(s):\n\
             \x20  alpha\n\
             \x20  beta\n\
             \n\
             \x20  To keep them: attach with the daemon's own build (0.44.0-g1111new) instead of this binary.\n\
             \x20  To use this binary: `dot-agent-deck daemon stop` (which stops those agents too),\n\
             \x20  then relaunch.\n",
            newer = PROTOCOL_VERSION + 1,
            local = PROTOCOL_VERSION,
        );
        assert_eq!(msg, expected);
    }

    #[test]
    fn protocol_refusal_for_a_daemon_that_predates_the_field_and_unknown_agents() {
        // No `server_version`, no build id, and agents that could not be listed
        // (`AgentsPresent { names: [] }`): every placeholder must still read.
        let msg = render_protocol_refusal(None, None, "0.43.0-g0000old", &[]);
        assert!(
            msg.starts_with(&format!(
                "error: daemon predates the attach-protocol version field; this binary speaks \
                 v{PROTOCOL_VERSION}\n"
            )),
            "got: {msg}"
        );
        assert!(msg.contains("running daemon:  <unknown>\n"), "got: {msg}");
        assert!(
            msg.contains("this binary could not tell which agents are\n"),
            "got: {msg}"
        );
        assert!(
            msg.contains("To keep them: attach with the build that started the daemon instead"),
            "got: {msg}"
        );
    }

    #[test]
    fn protocol_refusal_sanitizes_daemon_supplied_text() {
        // The build id and agent names came over the wire; an ESC, a bidi
        // override or a newline in them must not reach the terminal or add lines.
        let msg = render_protocol_refusal(
            Some(PROTOCOL_VERSION + 1),
            Some("0.44.0-g\u{1b}[2J\u{202e}new"),
            "0.43.0",
            &["ev\nil\u{1b}".into()],
        );
        assert!(
            !msg.contains('\u{1b}') && !msg.contains('\u{202e}'),
            "{msg:?}"
        );
        assert!(msg.contains("running daemon:  0.44.0-g[2Jnew\n"), "{msg:?}");
        assert!(msg.contains("\n   evil\n"), "{msg:?}");
    }

    #[test]
    fn mismatch_prompt_under_protocol_skew_says_decline_exits() {
        // Issue #405: declining can no longer attach, so the prompt must not
        // promise "keep current daemon" as if it would — it names the skew and
        // says the decline exits with the daemon left running.
        let out = render_mismatch_prompt(
            Some("0.44.0-g1111new"),
            "0.43.0-g0000old",
            &["alpha".into()],
            ProtocolCheck::Skewed {
                daemon: Some(PROTOCOL_VERSION + 1),
            },
        );
        assert!(
            out.contains(&format!(
                "   This binary cannot attach to it: the daemon speaks attach protocol v{}, but \
                 this binary speaks v{PROTOCOL_VERSION}.\n",
                PROTOCOL_VERSION + 1
            )),
            "got: {out}"
        );
        assert!(
            out.ends_with(
                "   [S] restart daemon and continue   [any other key] exit, leaving the daemon running\n"
            ),
            "got: {out}"
        );
        assert!(!out.contains("keep current daemon"), "got: {out}");
    }

    #[test]
    fn non_tty_error_message_names_both_build_ids() {
        let msg = render_non_tty_error(Some("0.25.0-gabc1234"), "0.25.0-gdeadbee-dirty");
        assert_eq!(
            msg,
            "error: local daemon is build 0.25.0-gabc1234 but this TUI is build 0.25.0-gdeadbee-dirty\n\
             recover with: dot-agent-deck daemon stop\n"
        );
    }

    #[test]
    fn non_tty_error_message_renders_unknown_daemon_build() {
        // PRD #103 M2.1: a pre-PRD-103 daemon omits `build_version` on
        // the wire; the prompt still needs to surface a sensible
        // placeholder rather than `error: local daemon is build  but
        // this TUI is build ...` (note the empty span).
        let msg = render_non_tty_error(None, "0.25.0-gabc1234");
        assert!(
            msg.contains(
                "error: local daemon is build <unknown> but this TUI is build 0.25.0-gabc1234"
            ),
            "missing daemon build_version must surface <unknown> placeholder, got: {msg:?}"
        );
        assert!(msg.ends_with("recover with: dot-agent-deck daemon stop\n"));
    }

    #[test]
    fn non_tty_error_message_sanitizes_control_and_bidi_build_ids() {
        // Issue #250 audit finding 2: the daemon's build id arrives over the
        // wire, so this stderr surface needs the same sanitizer the interactive
        // render seam already applies — otherwise an ESC or bidi sequence in it
        // can clear or spoof the terminal / redirected log this message lands
        // in. The local id is sanitized too, for symmetry and because a
        // pre-#250 binary could have been built with any DAD_BUILD_ID at all.
        let msg = render_non_tty_error(
            Some("0.25.0-g\u{1b}[2Jabc\u{202e}1234"),
            "0.25.0-gdead\nbee",
        );
        // The ESC / bidi / newline codepoints are gone; the `[2J` that followed
        // the ESC survives as inert literal text, which is the point — only the
        // characters that can act on a terminal are removed.
        assert_eq!(
            msg,
            "error: local daemon is build 0.25.0-g[2Jabc1234 but this TUI is build \
             0.25.0-gdeadbee\nrecover with: dot-agent-deck daemon stop\n"
        );
        assert_eq!(
            msg.lines().count(),
            2,
            "a newline in a build id must not add lines to a two-line message: {msg:?}"
        );
    }

    #[test]
    fn mismatch_prompt_names_agents_and_offers_single_consent() {
        // PRD #161 Part A: the prompt is only shown when agents are
        // running (the no-agents path restarts silently with no prompt),
        // so it always names each live agent by its display name, states
        // that restarting stops them, and offers a single-key consent —
        // `s` to restart, any other key to keep the existing daemon. There
        // is no longer a "[Q] quit"/abort path or a two-`S` double-confirm.
        let out = render_mismatch_prompt(
            Some("0.31.0-g0000old"),
            "0.31.1-g1111new",
            &["zeta-live-77".into(), "alpha-2".into()],
            ProtocolCheck::Compatible,
        );
        let expected = "⚠  Daemon version mismatch  (2 agent(s) running)\n\
             \x20  running daemon:  0.31.0-g0000old\n\
             \x20  this binary:     0.31.1-g1111new\n\
             \n\
             \x20  Restarting to upgrade will stop these agents:\n\
             \x20  zeta-live-77\n\
             \x20  alpha-2\n\
             \n\
             \x20  [S] restart daemon and continue   [any other key] keep current daemon\n";
        assert_eq!(out, expected);
    }

    #[test]
    fn mismatch_prompt_conveys_restart_vs_keep_choice() {
        // The new single-consent model: `s` restarts (stopping agents); any
        // other key keeps the current daemon (decline = proceed-on-existing,
        // D4 never-strand). No abort/quit wording survives.
        let out = render_mismatch_prompt(
            Some("old"),
            "new",
            &["only".into()],
            ProtocolCheck::Compatible,
        );
        assert!(
            out.contains("[S] restart daemon and continue"),
            "must offer the single `s` restart consent, got: {out:?}"
        );
        assert!(
            out.contains("keep current daemon"),
            "must offer keeping the existing daemon as the decline path, got: {out:?}"
        );
        assert!(
            out.to_lowercase().contains("stop"),
            "must state that restarting stops the agents, got: {out:?}"
        );
        assert!(
            !out.to_lowercase().contains("quit"),
            "the abort/quit path is gone under Part A, got: {out:?}"
        );
    }

    #[test]
    fn mismatch_prompt_single_agent_pluralization() {
        // The header form is "(N agent(s) running)" with a literal "(s)" —
        // no clever singular/plural switching. Pin it so a future "be
        // helpful" cleanup doesn't drift the string.
        let single =
            render_mismatch_prompt(Some("a"), "b", &["only".into()], ProtocolCheck::Compatible);
        assert!(
            single.contains("(1 agent(s) running)"),
            "single-agent header must keep the literal '(s)', got: {single:?}"
        );
    }

    #[test]
    fn mismatch_prompt_renders_unknown_daemon_build() {
        // A pre-PRD-103 daemon omits `build_version`; the prompt surfaces
        // the `<unknown>` placeholder rather than an empty span.
        let out = render_mismatch_prompt(
            None,
            "0.31.1-g1111new",
            &["only".into()],
            ProtocolCheck::Compatible,
        );
        assert!(
            out.contains("running daemon:  <unknown>"),
            "missing daemon build_version must surface <unknown>, got: {out:?}"
        );
    }

    #[test]
    fn mismatch_prompt_for_a_daemon_that_predates_the_protocol_field_says_so() {
        // A daemon too old to report its attach protocol is still a skew: the
        // prompt says why it cannot attach and offers the exit that leaves the
        // daemon running, not the keep-it option a compatible daemon gets.
        let out = render_mismatch_prompt(
            Some("0.20.0-g0000old"),
            "0.31.1-g1111new",
            &["only".into()],
            ProtocolCheck::Skewed { daemon: None },
        );
        assert!(
            out.contains(&format!(
                "   This binary cannot attach to it: the daemon predates the attach-protocol \
                 version field, and this binary speaks v{PROTOCOL_VERSION}.\n"
            )),
            "got: {out:?}"
        );
        assert!(
            out.contains("[any other key] exit, leaving the daemon running\n"),
            "got: {out:?}"
        );
    }

    fn summary(count: usize, names: &[&str]) -> RunningAgentsSummary {
        RunningAgentsSummary {
            count,
            names: names.iter().map(|s| s.to_string()).collect(),
            ..RunningAgentsSummary::default()
        }
    }

    #[test]
    fn decide_summary_present_with_agents_is_consent_path() {
        // PRD #161 FIX 1: the M1.1 summary is authoritative — a non-zero count
        // takes the consent path and surfaces the summary's display names.
        let s = summary(2, &["alpha", "beta"]);
        assert_eq!(
            decide_mismatch_action(Some(&s), FallbackAgents::Unknown),
            MismatchAction::AgentsPresent {
                names: vec!["alpha".into(), "beta".into()]
            }
        );
    }

    #[test]
    fn decide_summary_present_zero_agents_is_silent_restart() {
        // `Some(0)` is a POSITIVE zero — silent restart, nothing to lose. The
        // `fallback` argument is ignored when the summary is present.
        let s = summary(0, &[]);
        assert_eq!(
            decide_mismatch_action(Some(&s), FallbackAgents::Present(vec!["ignored".into()])),
            MismatchAction::SilentRestart
        );
    }

    #[test]
    fn decide_summary_absent_list_agents_nonempty_is_consent_path() {
        // PRD #161 FIX 1 BLOCKER: a pre-#161 daemon omits `running_agents`
        // (`None`). Falling back to a NON-EMPTY `list_agents` must treat the
        // agents as PRESENT (consent path, named) — NOT silent-restart, which
        // would SIGTERM live agents the new TUI can't see.
        assert_eq!(
            decide_mismatch_action(
                None,
                FallbackAgents::Present(vec!["live-1".into(), "live-2".into()])
            ),
            MismatchAction::AgentsPresent {
                names: vec!["live-1".into(), "live-2".into()]
            }
        );
    }

    #[test]
    fn decide_summary_absent_list_agents_empty_is_silent_restart() {
        // `None` + a POSITIVE empty list = positively zero agents → silent
        // restart is correct (nothing to lose).
        assert_eq!(
            decide_mismatch_action(None, FallbackAgents::Empty),
            MismatchAction::SilentRestart
        );
    }

    #[test]
    fn decide_summary_absent_list_agents_error_is_consent_path() {
        // `None` + an INDETERMINATE `list_agents` (it errored) must be
        // conservative: take the consent path, never silently kill when
        // uncertain (never-strand, D4). No names to show.
        assert_eq!(
            decide_mismatch_action(None, FallbackAgents::Unknown),
            MismatchAction::AgentsPresent { names: Vec::new() }
        );
    }

    #[test]
    fn sanitize_for_prompt_strips_control_del_and_bidi() {
        // PRD #161 FIX 4: the render-seam backstop strips an embedded ESC
        // (0x1b), other C0 control bytes, 0x7F DEL, U+0085 (NEL, a C1
        // control), and the U+202E RIGHT-TO-LEFT OVERRIDE bidi codepoint,
        // leaving the printable characters intact.
        let dirty = "ze\x1bta\x07-\x7f\u{202e}live\u{0085}-77";
        assert_eq!(sanitize_for_prompt(dirty, false), "zeta-live-77");
        // A name containing a newline cannot inject extra prompt lines when
        // `keep_newlines` is false (the per-name pass).
        assert_eq!(sanitize_for_prompt("a\nb", false), "ab");
        // The whole-prompt backstop pass keeps `\n` (the prompt's own line
        // structure) while still stripping control / bidi.
        assert_eq!(sanitize_for_prompt("a\n\u{202e}b\x1b", true), "a\nb");
    }

    #[test]
    fn sanitize_for_prompt_covers_all_bidi_overrides() {
        // Every bidirectional format / override codepoint the backstop knows
        // about must be stripped (these are category Cf, which
        // `char::is_control` does NOT catch).
        for c in [
            '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}',
            '\u{2068}', '\u{2069}', '\u{200E}', '\u{200F}', '\u{061C}',
        ] {
            let input = format!("x{c}y");
            assert_eq!(
                sanitize_for_prompt(&input, false),
                "xy",
                "bidi codepoint U+{:04X} must be stripped",
                c as u32
            );
        }
    }

    /// PRD #1790 review R11: the mismatch prompt shows this build's forecast
    /// ahead of the running daemon's, since this build is the one a restart
    /// brings up; the daemon's fills in an agent this build does not name.
    #[test]
    fn the_mismatch_prompt_prefers_this_builds_forecast() {
        use crate::interrupted_work::RestoreReason;
        let back = ComesBack::conversation();
        let over = ComesBack::start_over(RestoreReason::AgentCannotResume);
        let agents = vec!["coder".to_string(), "reviewer".to_string()];
        let local = crate::auto_restore::LocalForecast {
            enabled: true,
            agents: vec![crate::auto_restore::LocalForecastAgent {
                id: "1".into(),
                label: Some("coder".into()),
                comes_back: back,
            }],
        };
        assert_eq!(
            merge_restart_forecast(Some(&[Some(over), Some(over)]), &agents, Some(&local)),
            vec![Some(back), Some(over)]
        );
        assert_eq!(
            merge_restart_forecast(Some(&[Some(over), Some(over)]), &agents, None),
            vec![Some(over), Some(over)]
        );
        assert_eq!(
            merge_restart_forecast(None, &agents, Some(&local)),
            vec![Some(back), None]
        );
        assert!(merge_restart_forecast(None, &agents, None).is_empty());
    }

    /// Scenario: Two running agents are both labelled `coder`. This build's
    /// forecast says the first comes back with its conversation and the
    /// second starts over, and the daemon's per-agent forecast says the same.
    /// The mismatch prompt keeps them apart: each agent gets its own forecast,
    /// never the first `coder`'s for both, and without the daemon's forecast
    /// the label alone does not hand the first one's to the second.
    #[spec("journal/restore/245")]
    #[test]
    fn journal_restore_245_agents_sharing_a_label_keep_their_own_forecasts() {
        use crate::interrupted_work::RestoreReason;
        let back = ComesBack::conversation();
        let over = ComesBack::start_over(RestoreReason::AgentCannotResume);
        let agents = vec!["coder".to_string(), "coder".to_string()];
        let local = crate::auto_restore::LocalForecast {
            enabled: true,
            agents: vec![
                crate::auto_restore::LocalForecastAgent {
                    id: "1".into(),
                    label: Some("coder".into()),
                    comes_back: back,
                },
                crate::auto_restore::LocalForecastAgent {
                    id: "2".into(),
                    label: Some("coder".into()),
                    comes_back: over,
                },
            ],
        };
        assert_eq!(
            merge_restart_forecast(Some(&[Some(back), Some(over)]), &agents, Some(&local)),
            vec![Some(back), Some(over)],
            "each `coder` keeps its own forecast"
        );
        assert_ne!(
            merge_restart_forecast(None, &agents, Some(&local)),
            vec![Some(back), Some(back)],
            "a label two agents share must not give the first one's forecast to both"
        );
    }

    /// Scenario: Two running agents are both labelled `coder`, and the
    /// daemon's summary names their ids, the second agent first. This build's
    /// forecast pairs each with its own by id, even with no forecast from the
    /// daemon, and an id this build does not know falls back to the daemon's
    /// forecast rather than to the label.
    #[spec("journal/restore/245")]
    #[test]
    fn journal_restore_245_agents_sharing_a_label_are_matched_by_id() {
        use crate::interrupted_work::RestoreReason;
        let back = ComesBack::conversation();
        let over = ComesBack::start_over(RestoreReason::AgentCannotResume);
        let agents = vec!["coder".to_string(), "coder".to_string()];
        let local = crate::auto_restore::LocalForecast {
            enabled: true,
            agents: vec![
                crate::auto_restore::LocalForecastAgent {
                    id: "1".into(),
                    label: Some("coder".into()),
                    comes_back: back,
                },
                crate::auto_restore::LocalForecastAgent {
                    id: "2".into(),
                    label: Some("coder".into()),
                    comes_back: over,
                },
            ],
        };
        let ids = vec!["2".to_string(), "1".to_string()];
        assert_eq!(
            merge_restart_forecast_by_id(None, &agents, &ids, Some(&local)),
            vec![Some(over), Some(back)]
        );
        let unknown = vec!["2".to_string(), "9".to_string()];
        assert_eq!(
            merge_restart_forecast_by_id(
                Some(&[Some(back), Some(over)]),
                &agents,
                &unknown,
                Some(&local)
            ),
            vec![Some(over), Some(over)],
            "an id this build does not know takes the daemon's forecast"
        );
    }

    /// Scenario: A daemon builds the running-agents summary its `Hello`
    /// carries for two agents both labelled `coder`. On the wire the summary
    /// names each agent's id beside its label, in the same order, so a client
    /// can tell the two apart.
    #[spec("journal/restore/245")]
    #[test]
    fn journal_restore_245_the_running_agents_summary_names_each_agents_id() {
        let records: Vec<crate::agent_pty::AgentRecord> = ["1", "2"]
            .iter()
            .map(|id| {
                serde_json::from_value(serde_json::json!({
                    "id": id, "display_name": "coder", "rows": 24, "cols": 80
                }))
                .expect("an agent record")
            })
            .collect();
        let wire = serde_json::to_value(RunningAgentsSummary::from_records(&records))
            .expect("the summary encodes");
        assert_eq!(wire["names"], serde_json::json!(["coder", "coder"]));
        assert_eq!(
            wire["ids"],
            serde_json::json!(["1", "2"]),
            "the summary must name each agent's id: {wire}"
        );
    }
}
