//! Lazy-spawn machinery for the on-remote daemon (PRD #76, M4.3 + M2.8).
//!
//! After the 2026-05-09 architectural pivot the laptop-side bridge that
//! ssh-exec'd `dot-agent-deck daemon attach` on the remote was removed
//! (M2.7). What survives in this module is the pieces that lazy-spawn the
//! daemon on the remote when something else needs it (the on-remote TUI
//! bootstrap from M2.8, or M2.9's `ssh -t` connect):
//!
//! - [`ensure_daemon_running`] — `flock(2)`-serialized "is the attach socket
//!   present? if not, run `spawn_fn` and poll for it" loop. Concurrent
//!   first-attaches serialize on `<state_dir>/spawn.lock` so only one races
//!   the bind. The loser re-checks after acquiring the lock and short-circuits.
//! - endpoint-trust verification — checks the path is a Unix socket owned by
//!   the current uid at mode 0o600 before any caller connects, defending
//!   against a same-uid attacker who pre-binds at the attach path. The check
//!   itself lives in [`crate::platform::fsperm::verify_endpoint_trusted`]
//!   (PRD #42 M1); this module maps its failure to [`AttachError::SocketUntrusted`].
//! - [`spawn_daemon_serve_detached`] — detach-spawn of `dot-agent-deck daemon
//!   serve` so the daemon survives the parent's exit. The platform-specific
//!   spawn (`setsid` + `O_NOFOLLOW` + 0o600 on Unix) lives in
//!   [`crate::platform::detach`].
//! - [`ensure_external_daemon_or_die`] — M2.8 entry point used by the TUI
//!   when `DOT_AGENT_DECK_VIA_DAEMON=1`: glues the three primitives above
//!   together against the production `state_dir()` and the production
//!   `dot-agent-deck daemon serve` binary.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::agent_pty::DOT_AGENT_DECK_VIA_DAEMON;
use crate::config::state_dir;
use crate::daemon_client::LocalEndpoint;
use crate::service_wait::{Phase, ServiceWait};

/// How long [`ensure_external_daemon_or_die`] polls for the freshly-spawned
/// daemon's endpoint before giving up.
///
/// **Derived from [`crate::login_shell::CAPTURE_TIMEOUT`] rather than picked as
/// a round number, and that derivation is the point.** The daemon we spawn does
/// real work *before* it binds: `main`'s `DaemonCmd::Serve` arm runs
/// `apply_login_shell_path` (an interactive-login `$SHELL`, up to
/// `CAPTURE_TIMEOUT`), then materializes the pi extension and runs every
/// agent's startup hook install — all ahead of `IpcListener::bind`. Since issue
/// #1157 that includes Claude Code's, which runs a bounded `claude --version`
/// probe (issue #714, up to `CLAUDE_VERSION_PROBE_TIMEOUT`). So the launcher's budget must cover the
/// daemon's worst-case *pre-bind* budget, or it is guaranteed to time out while
/// the daemon is still healthy.
///
/// This previously read `Duration::from_secs(5)` against a `CAPTURE_TIMEOUT` of
/// 10s — half the time the daemon was explicitly permitted to take before
/// binding. Any machine whose `$SHELL -ilc` exceeded 5s (a `compinit` + plugin
/// manager + generated-completions zsh measures ~6s) failed *every* first
/// attach: the launcher errored at 5s, the daemon bound at ~6s and stayed up,
/// and the retry then succeeded — so the bug presented as flaky startup rather
/// than a fixed misconfiguration.
///
/// The slack on top absorbs the post-capture pre-bind work and a loaded host.
/// The cost of a longer bound is only paid when a daemon is genuinely absent or
/// dead — the healthy path returns as soon as the endpoint appears, typically in
/// milliseconds.
pub const DAEMON_START_POLL_TIMEOUT: Duration =
    crate::login_shell::CAPTURE_TIMEOUT.saturating_add(Duration::from_secs(5));

/// e2e seam (PRD #1258): the variable an `e2e` build reads to widen
/// [`DAEMON_START_POLL_TIMEOUT`] for [`ensure_external_daemon_or_die`], in
/// milliseconds. The TUI harness (`tests/common/lib.rs`) sets it to the default
/// load-scaled, because on a starved box (io stalled ~70% of the window, load
/// 17 on 16 cores) a debug daemon measurably bound after the fixed 15 s and the
/// deck gave up while its daemon was still healthy.
///
/// The name is compiled into every build so the harness, which is also built
/// without the feature, can spell it; only an `e2e` build reads it (see
/// [`daemon_start_poll_timeout`]), for the reason `effective_current_exe` in
/// `src/platform/paths.rs` is gated: a shipped binary has no switch that moves
/// its start bound.
pub const DAEMON_START_TIMEOUT_ENV: &str = "DOT_AGENT_DECK_DAEMON_START_TIMEOUT_MS";

/// The most [`DAEMON_START_TIMEOUT_ENV`] can widen the start bound to: past
/// this, a start that has not bound is hung rather than slow, and waiting
/// longer only delays the error that says so.
#[cfg(feature = "e2e")]
pub const DAEMON_START_POLL_TIMEOUT_MAX: Duration = Duration::from_secs(120);

/// Parse a [`DAEMON_START_TIMEOUT_ENV`] value. Unset, empty or unparseable
/// yields [`DAEMON_START_POLL_TIMEOUT`]; a number is clamped into
/// `[DAEMON_START_POLL_TIMEOUT, DAEMON_START_POLL_TIMEOUT_MAX]`, so the seam
/// can only widen the bound, never shorten it below the daemon's own pre-bind
/// budget (see [`DAEMON_START_POLL_TIMEOUT`]'s doc for why that would fail).
#[cfg(feature = "e2e")]
pub fn parse_daemon_start_timeout(value: Option<&str>) -> Duration {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(DAEMON_START_POLL_TIMEOUT, |ms| {
            Duration::from_millis(ms)
                .clamp(DAEMON_START_POLL_TIMEOUT, DAEMON_START_POLL_TIMEOUT_MAX)
        })
}

/// The bound [`ensure_external_daemon_or_die`] polls with, and `daemon
/// install` waits for the service's daemon with:
/// [`DAEMON_START_POLL_TIMEOUT`], widened by [`DAEMON_START_TIMEOUT_ENV`] in an
/// `e2e` build only.
#[cfg(feature = "e2e")]
pub fn daemon_start_poll_timeout() -> Duration {
    parse_daemon_start_timeout(std::env::var(DAEMON_START_TIMEOUT_ENV).ok().as_deref())
}

#[cfg(not(feature = "e2e"))]
pub fn daemon_start_poll_timeout() -> Duration {
    DAEMON_START_POLL_TIMEOUT
}

/// How often [`ensure_external_daemon_or_die`] re-checks for the endpoint.
const DAEMON_START_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Errors surfaced by the lazy-spawn machinery. The CLI handler renders
/// these to stderr before exiting nonzero; tests match on the variant.
#[derive(Debug, Error)]
pub enum AttachError {
    #[error("failed to spawn detached daemon: {source}")]
    DaemonSpawnFailed {
        #[source]
        source: std::io::Error,
    },
    // "never became available" rather than "never appeared": on Windows the
    // endpoint is a named pipe with no filesystem presence, so what timed out is
    // the connect-probe, not a file materializing (PRD #163 M4).
    // Both files are named with what each holds: `daemon.log` takes only what
    // the daemon prints, so an empty one says nothing about whether it ran,
    // and the daemon that bound *after* the deadline is the usual case. Its
    // own log ([`crate::daemon_log`], issue #2468) opens before anything slow.
    #[error(
        "daemon failed to start within {timeout_ms}ms: endpoint {path} never became available. \
         {log_path} holds what the daemon printed, and is empty when it printed nothing. \
         {events} says when it started, unless DOT_AGENT_DECK_LOG sends its log elsewhere.",
        events = .log_path.with_file_name(crate::daemon_log::FILE_NAME).display()
    )]
    DaemonStartTimeout {
        path: PathBuf,
        log_path: PathBuf,
        timeout_ms: u128,
    },
    #[error(
        "refusing to connect to daemon attach socket {path}: {reason}. \
         Another user (or a hostile same-uid process) may have placed this file. \
         The deck will not remove it — it refuses rather than unlink an entry it cannot \
         vouch for, and in a sticky directory such as /tmp it could not anyway. Set \
         DOT_AGENT_DECK_ATTACH_SOCKET to a path only you can write, for example under \
         $XDG_RUNTIME_DIR or your home directory."
    )]
    SocketUntrusted { path: PathBuf, reason: String },
    /// On Windows, the running deck's pipe does not let this program in
    /// (PRD #2828). The source says why and what to do.
    #[error("{source}")]
    EndpointRefused {
        #[source]
        source: std::io::Error,
    },
    // Issue #1121 round two. Not reachable from any caller in `src/` today —
    // `run_tui_session` never hands a legacy address to the bootstrap — which
    // is precisely why the refusal is here as well as there: the property is
    // "this function never unlinks or polls an address this build does not
    // bind", and a property enforced only at one call site is one edit away
    // from being gone with every test still green.
    #[error(
        "refusing to lazy-spawn or recover a daemon at {path}: that is the pre-#1121 \
         compatibility endpoint, which this build binds only as a best-effort alias beside \
         its own. A daemon started now binds the current endpoint first and may not bind \
         this one at all, so unlinking this address and then polling it could wait out the \
         full start timeout while a healthy daemon was already running."
    )]
    NotAPrimaryEndpoint { path: PathBuf },
}

/// If `socket_path` doesn't exist, run `spawn_fn` to start a detached
/// daemon, then poll at `poll_interval` until either the socket accepts a
/// connection (Ok) or `poll_timeout` elapses (`DaemonStartTimeout`). The file
/// appearing is not enough: it exists from `bind(2)`, before `listen(2)`.
///
/// Concurrent callers serialize on an exclusive `flock(2)` over
/// `<state_dir>/spawn.lock` so only one of them runs `spawn_fn`; losers see
/// the socket present after acquiring the lock and short-circuit. This is
/// the only correct way to dedupe — a sleep-and-poll without the lock just
/// shrinks the race.
///
/// Pure of process-spawning details so tests can drive the loop by passing
/// a closure that synchronously creates the socket file (or doesn't). The
/// real production callsite uses [`spawn_daemon_serve_detached`].
///
/// Both the pre-existing-socket and freshly-spawned-socket branches run
/// [`verify_socket_trusted`] before returning so the caller knows the
/// socket is owned by the current uid at mode 0o600.
///
/// PRD #163 M4: on a platform whose endpoint is not a filesystem path (Windows
/// named pipes), the presence test is a connect-probe instead of `exists()`, and
/// trust verification happens inside that connect. See the body for why an
/// unconditional `exists()` would make Windows lazy-spawn always time out.
///
/// Issue #2861: when `poll_timeout` runs out while systemd is still stopping
/// or starting the deck's service, the wait goes on within
/// [`crate::service_wait::BOUNDS`], as the started daemon's own does.
pub async fn ensure_daemon_running<F>(
    endpoint: &LocalEndpoint,
    state_dir: &Path,
    spawn_fn: F,
    poll_interval: Duration,
    poll_timeout: Duration,
) -> Result<(), AttachError>
where
    F: FnOnce() -> std::io::Result<()>,
{
    ensure_daemon_running_beside(
        endpoint,
        state_dir,
        spawn_fn,
        poll_interval,
        poll_timeout,
        crate::service_wait::phase_at,
    )
    .await
}

/// [`ensure_daemon_running`], with the service's state from `service_phase`.
async fn ensure_daemon_running_beside<F>(
    endpoint: &LocalEndpoint,
    state_dir: &Path,
    spawn_fn: F,
    poll_interval: Duration,
    poll_timeout: Duration,
    service_phase: impl Fn(&Path) -> Phase + Clone + Send + 'static,
) -> Result<(), AttachError>
where
    F: FnOnce() -> std::io::Result<()>,
{
    // PRD #741 M2: a `&LocalEndpoint`, not a `&Path`. Two of the things this
    // function does are meaningful only against a daemon on this machine — it
    // `remove_file`s the inode at the address when the probe says nothing is
    // listening, and it starts a daemon process HERE. Neither is something to do
    // on behalf of a deck that lives somewhere else, and the unlink in
    // particular is safe only because `verify_socket_trusted` just proved the
    // inode is ours. `Endpoint::as_local()` is the only route to this type.
    let socket_path = endpoint.path();
    // Issue #1121 round two: and not merely a local one — a *primary* one.
    // Everything below is a write against the address: `remove_file` on a
    // stale inode, `spawn_fn`, then a poll loop waiting for the spawned daemon
    // to appear there. A daemon started now binds `paths::attach_socket_path()`
    // and nothing else, so for the compatibility spelling all three are wrong:
    // the unlink removes our own old socket, and the poll waits out its whole
    // budget on an address that will never be bound. See
    // `endpoint_resolve::client_attach_endpoint`.
    if !endpoint.is_primary() {
        return Err(AttachError::NotAPrimaryEndpoint {
            path: socket_path.to_path_buf(),
        });
    }
    // Lock file lives inside the state dir, so we have to make sure the dir
    // exists first. `ensure_owner_only_dir` creates idempotently AND enforces
    // mode 0o700 unconditionally — including repairing a pre-existing dir
    // that was left at looser permissions by a stale install.
    crate::platform::fsperm::ensure_owner_only_dir(state_dir)
        .map_err(|source| AttachError::DaemonSpawnFailed { source })?;

    // Acquire the spawn mutex. flock(2) blocks until granted, so this also
    // serves as the "wait for the in-flight spawn to finish" barrier.
    let lock_path = state_dir.join("spawn.lock");
    let _lock = crate::platform::lock::acquire_spawn_lock(&lock_path)
        .await
        .map_err(|source| AttachError::DaemonSpawnFailed { source })?;

    // First check happens INSIDE the lock so a waiter that lost the race sees
    // the socket the winner created and skips the spawn.
    //
    // PRD #163 M4: "is the endpoint there yet?" is platform-shaped, and getting
    // it wrong breaks lazy-spawn outright on Windows. A `\\.\pipe\` name has no
    // filesystem presence, so `exists()` is permanently false there — every
    // attach would spawn a second daemon and then time out waiting for a socket
    // file that can never appear. Where the endpoint is not a path, the
    // connect-probe *is* the presence test, and it doubles as the trust check
    // (`IpcStream::connect` verifies the pipe server's owner SID before handing
    // back a stream), so there is nothing to verify out of band and no inode to
    // unlink. The Unix branch below is byte-for-byte what it always was.
    //
    // PRD #741 M3: the boolean became three-valued. This function is
    // `LocalEndpoint`-only by type since M2 — it unlinks an inode and starts a
    // process HERE — so the presence it asks is the local one, and the third
    // answer (a deck on another machine) is unreachable rather than handled.
    if crate::platform::ipc::LOCAL_ENDPOINT_PRESENCE.is_daemon_owned_inode() {
        if endpoint_entry_present(socket_path) {
            verify_socket_trusted(socket_path)?;
            // Trust check only validates the inode (type, owner, mode) — it
            // doesn't know whether anyone is listening. A daemon that died
            // without unlinking (crash, SIGKILL, host reboot mid-write) leaves
            // a stale socket on disk that would otherwise short-circuit lazy-
            // spawn forever, with every subsequent client connect failing
            // `ECONNREFUSED`. Probe-connect here so we can distinguish a live
            // daemon from a leftover file; on failure, the inode is ours
            // (trust check just validated uid + mode) so unlinking and
            // falling through to the spawn branch is safe.
            if probe_socket_alive(socket_path).await {
                return Ok(());
            }
            let _ = std::fs::remove_file(socket_path);
        }
    } else {
        match crate::platform::ipc::IpcStream::connect(socket_path).await {
            Ok(_) => return Ok(()),
            // A pipe that refuses us is there, and holds the name a daemon
            // started now would need: another user's, or that of a deck that
            // runs as administrator.
            Err(source) if source.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(AttachError::EndpointRefused {
                    source: crate::platform::ipc::explain_refusal(source, socket_path),
                });
            }
            Err(_) => {}
        }
    }

    spawn_fn().map_err(|source| AttachError::DaemonSpawnFailed { source })?;

    let log_path = state_dir.join("daemon.log");
    let mut start = Instant::now();
    let mut service = ServiceWait::new(crate::service_wait::BOUNDS);
    loop {
        if crate::platform::ipc::LOCAL_ENDPOINT_PRESENCE.is_daemon_owned_inode() {
            if endpoint_entry_present(socket_path) {
                verify_socket_trusted(socket_path)?;
                // The inode appears at `bind(2)`, a moment before the daemon's
                // `listen(2)`, and a connect in between is refused. Our caller
                // connects straight away (the build-version handshake), so a
                // daemon preempted in that gap on a loaded machine used to fail
                // startup with "Connection refused". Ready means accepting a
                // connection; until then keep polling.
                if probe_socket_alive(socket_path).await {
                    return Ok(());
                }
            }
        } else if probe_socket_alive(socket_path).await {
            return Ok(());
        }
        if start.elapsed() >= poll_timeout {
            let at = socket_path.to_path_buf();
            let ask = service_phase.clone();
            let phase = tokio::task::spawn_blocking(move || ask(&at))
                .await
                .unwrap_or(Phase::Settled);
            if service.goes_on(phase) {
                tracing::info!("still waiting for the deck's service to start its daemon");
                start = Instant::now();
                continue;
            }
            return Err(AttachError::DaemonStartTimeout {
                path: socket_path.to_path_buf(),
                log_path,
                timeout_ms: poll_timeout.as_millis(),
            });
        }
        tokio::time::sleep(poll_interval).await;
    }
}

/// Is there a directory entry at `path` at all — `lstat`, not `stat`.
///
/// `Path::exists()` follows symlinks, so a **dangling** symlink planted at the
/// endpoint path read as absent: lazy-spawn skipped the trust check, ran
/// `spawn_fn`, and the daemon it started then failed its own `bind(2)` with
/// `EADDRINUSE`, because `bind` refuses any path that already has an entry —
/// link included. The operator got a spawn failure naming neither the squatter
/// nor the path's real problem, and on a sticky `/tmp` no amount of retrying
/// helps, since the deck cannot unlink an entry another uid owns.
///
/// With the `lstat`, every shape of planted entry — live link, dangling link,
/// regular file, foreign socket — reaches [`verify_socket_trusted`] and comes
/// back as one [`AttachError::SocketUntrusted`] that names the path and says
/// what to do (issue #1020). It does not make the path *usable* again; that
/// needs the endpoint out of the world-writable directory, which is
/// [#1121](https://github.com/vfarcic/dot-agent-deck/issues/1121).
///
/// Nothing this function reports changes for a real socket, an absent path, or
/// a regular file: `lstat` and `stat` agree on all three.
fn endpoint_entry_present(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Verify `path` is a trusted endpoint (a Unix socket owned by the current uid
/// at mode 0o600) before any caller connects.
///
/// Defends against a same-uid attacker pre-creating a socket at the attach
/// path before the real daemon binds: in that scenario `bind(2)` fails with
/// `EADDRINUSE` for the daemon and `connect(2)` succeeds for us against the
/// attacker's socket. Validating ownership and mode out-of-band closes the
/// gap.
///
/// This comment carried the same false "anchored … during this single call"
/// claim its platform counterpart did; the accurate statement, and where the
/// replacement window is actually closed, is written out once at
/// [`crate::platform::fsperm::verify_endpoint_trusted`] (issue #1121 round
/// two).
///
/// PRD #42 M1: the platform check lives in
/// [`crate::platform::fsperm::verify_endpoint_trusted`]; here we just map its
/// failure reason onto [`AttachError::SocketUntrusted`].
fn verify_socket_trusted(path: &Path) -> Result<(), AttachError> {
    crate::platform::fsperm::verify_endpoint_trusted(path).map_err(|reason| {
        AttachError::SocketUntrusted {
            path: path.to_path_buf(),
            reason,
        }
    })
}

/// Best-effort liveness probe for a Unix domain socket. Returns true iff
/// `connect(2)` succeeds; any error (typically `ECONNREFUSED` from a stale
/// inode whose binder is dead) returns false. The connection is dropped
/// immediately — this is only a "is anything listening" signal.
///
/// Used inside [`ensure_daemon_running`] to differentiate a live daemon
/// from a leftover socket file: file existence is not sufficient evidence
/// that the daemon is up, since `bind(2)` doesn't auto-unlink on the
/// binder's death.
///
/// PRD #42 M2: the transport is abstracted behind
/// [`crate::platform::ipc::IpcStream`]; on Unix this is the same
/// `UnixStream::connect` liveness probe, unchanged.
async fn probe_socket_alive(path: &Path) -> bool {
    crate::platform::ipc::IpcStream::connect(path).await.is_ok()
}

/// Spawn `dot-agent-deck daemon serve` as a detached background process
/// that survives the parent's exit. Used by lazy-spawn-on-attach (M4.3).
///
/// - The binary is located via [`std::env::current_exe`] rather than `$PATH`
///   because non-interactive ssh shells routinely skip `~/.local/bin` (we
///   hit this exact bug three times — commits 493248b, bbf2236, ea8c748).
/// - `setsid(2)` runs in the child via `pre_exec` so the daemon becomes
///   its own session leader and won't receive `SIGHUP` when the parent
///   shell exits.
/// - stdin is `/dev/null` and stdout/stderr append to `<state_dir>/daemon.log`.
///   The log is opened with `O_NOFOLLOW` and mode 0o600 so a same-uid
///   attacker can't pre-place a symlink to redirect daemon output (which
///   contains hook payloads and agent task strings) and the log file
///   itself isn't world-readable on the default umask.
///
/// Note: we do not wait for the child here — the spawned daemon stays up
/// after this function returns. Callers should poll the attach socket
/// (see [`ensure_daemon_running`]) to know when the daemon is ready.
pub fn spawn_daemon_serve_detached(state_dir: &Path) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    spawn_daemon_serve_detached_with_exe(state_dir, &exe).map(|_| ())
}

/// Same as [`spawn_daemon_serve_detached`] but takes an explicit `exe`
/// path and returns the spawned daemon's pid on success. Production callers
/// should always go through [`spawn_daemon_serve_detached`] (which discards
/// the pid); this variant exists so integration tests in `tests/` can
/// fork-exec the cargo-built `dot-agent-deck` binary (the test runner's
/// `current_exe()` is the test harness, not our binary) and recover the
/// pid for `kill(2)`-based cleanup.
///
/// PRD #42 M1: the platform-specific detach (Unix `setsid` + `O_NOFOLLOW` +
/// 0o600 log + `/dev/null`; Windows `DETACHED_PROCESS` + `NUL`) lives in
/// [`crate::platform::detach`]. This is a thin, signature-stable delegator.
pub fn spawn_daemon_serve_detached_with_exe(state_dir: &Path, exe: &Path) -> std::io::Result<u32> {
    crate::platform::detach::spawn_daemon_serve_detached_with_exe(state_dir, exe)
}

/// PRD #1487: spawn the daemon that replaces this one after an accepted
/// `restart-daemon`, detached as [`spawn_daemon_serve_detached_with_exe`] does
/// and inheriting this daemon's environment so it binds the same endpoint —
/// except the test-only orphan watchdog. That watchdog ties a daemon's life to
/// the process that started it, and the successor's starter is the daemon it
/// replaces, which exits by design; inherited, it shuts the successor down
/// about a second after the old daemon is gone. The test max-lifetime backstop
/// is still inherited.
pub fn spawn_restart_successor(state_dir: &Path, exe: &Path) -> std::io::Result<u32> {
    crate::platform::detach::spawn_daemon_serve_detached_without_env(
        state_dir,
        exe,
        &[crate::agent_pty::DOT_AGENT_DECK_EXIT_WHEN_ORPHANED],
    )
}

/// [`spawn_restart_successor`] started by another process than the daemon it
/// replaces, whose environment is `env` (issue #3150).
#[cfg(unix)]
pub fn spawn_restart_successor_in_env(
    state_dir: &Path,
    exe: &Path,
    env: &[(std::ffi::OsString, std::ffi::OsString)],
) -> std::io::Result<u32> {
    crate::platform::detach::spawn_daemon_serve_detached_in_env(
        state_dir,
        exe,
        Some(env),
        &[crate::agent_pty::DOT_AGENT_DECK_EXIT_WHEN_ORPHANED],
    )
}

/// Returns true if `DOT_AGENT_DECK_VIA_DAEMON` is set to a truthy value
/// (`1`, `true`, `yes`, case-insensitive). Pre-PRD-93 this controlled the
/// in-process-vs-external decision directly; now (PRD #93 M1.1) the default
/// is "external," and this helper exists only to recognize the historical
/// opt-in spelling. Kept because `connect.rs` still injects
/// `DOT_AGENT_DECK_VIA_DAEMON=1` over `ssh -t` for the remote bootstrap (a
/// no-op against the new default but harmless), and a few tests still drive
/// the parser directly.
pub fn via_daemon_enabled() -> bool {
    std::env::var(DOT_AGENT_DECK_VIA_DAEMON)
        .ok()
        .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false)
}

/// M2.8 TUI bootstrap entry point. When the dashboard is invoked with
/// `DOT_AGENT_DECK_VIA_DAEMON=1`, the TUI calls this before the first
/// [`crate::daemon_client::DaemonClient`] connect:
///
/// - If the attach socket is missing, fork-execs `dot-agent-deck daemon
///   serve` detached so it outlives the TUI (agents must survive TUI exit
///   per PRD #76 line 199), under [`flock`]-serialized
///   `<state_dir>/spawn.lock` so concurrent first-attaches don't double-spawn.
/// - Either way, runs [`verify_socket_trusted`] on the resulting socket
///   before returning Ok. A pre-existing regular file or wrong-mode socket
///   at the path is rejected with [`AttachError::SocketUntrusted`] — the
///   TUI must not silently fall back to the in-process daemon, since that
///   would mask a same-uid attacker.
///
/// Errors are surfaced as-is to the caller (the dashboard renders them to
/// stderr and exits nonzero — there is no in-process fallback). Polling uses
/// [`DAEMON_START_POLL_TIMEOUT`] at [`DAEMON_START_POLL_INTERVAL`]; see the
/// former's docs for why the budget is derived from the daemon's own pre-bind
/// work rather than hardcoded. An `e2e` build lets the test harness widen it
/// through [`DAEMON_START_TIMEOUT_ENV`].
pub async fn ensure_external_daemon_or_die(endpoint: &LocalEndpoint) -> Result<(), AttachError> {
    let state = state_dir();
    let state_for_spawn = state.clone();
    ensure_daemon_running(
        endpoint,
        &state,
        move || spawn_daemon_serve_detached(&state_for_spawn),
        DAEMON_START_POLL_INTERVAL,
        daemon_start_poll_timeout(),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The launcher's poll budget must strictly exceed the daemon's own
    /// worst-case *pre-bind* budget, because the daemon runs the login-shell
    /// PATH capture before it binds the endpoint the launcher is polling for.
    ///
    /// This is the regression guard for the flaky-startup bug: the two
    /// constants live in different modules, both look locally reasonable, and
    /// nothing but this assertion couples them. A timing test would be flaky
    /// and would only fail on a machine with a slow interactive shell — the
    /// ordering is the real invariant, so assert the ordering.
    ///
    /// Issue #714 x #1157: the Claude Code version probe now runs pre-bind too,
    /// so it is counted in the budget rather than left to the slack.
    #[test]
    fn attach_poll_timeout_exceeds_daemon_pre_bind_budget() {
        assert!(
            DAEMON_START_POLL_TIMEOUT
                > crate::login_shell::CAPTURE_TIMEOUT
                    + crate::hooks_manage::CLAUDE_VERSION_PROBE_TIMEOUT,
            "lazy-spawn would time out on a healthy but slow daemon: launcher waits \
             {DAEMON_START_POLL_TIMEOUT:?} but the daemon may spend up to {:?} in the \
             login-shell PATH capture plus {:?} in the Claude Code version probe before it \
             even calls bind",
            crate::login_shell::CAPTURE_TIMEOUT,
            crate::hooks_manage::CLAUDE_VERSION_PROBE_TIMEOUT,
        );
    }

    // Issue #2091: lane 1's shards select a test that exists only in the `e2e`
    // build by this module's name (`scripts/e2e-shard.sh`, linkage-check rule 19).
    #[cfg(feature = "e2e")]
    mod e2e_only {
        use super::*;

        /// PRD #1258: the e2e start-bound seam only ever widens the bound, and
        /// within a ceiling. Unset, empty and junk fall back to the default; a value
        /// below the daemon's pre-bind budget is raised to it rather than honoured,
        /// because shortening it would reintroduce the healthy-but-slow failure
        /// [`attach_poll_timeout_exceeds_daemon_pre_bind_budget`] guards.
        #[test]
        fn daemon_start_timeout_override_parses_and_clamps() {
            let ms = |d: Duration| d.as_millis();
            let default = ms(DAEMON_START_POLL_TIMEOUT);
            let max = ms(DAEMON_START_POLL_TIMEOUT_MAX);
            for (input, expected) in [
                (None, default),
                (Some(""), default),
                (Some("   "), default),
                (Some("soon"), default),
                (Some("-5"), default),
                (Some("12.5"), default),
                (Some("99999999999999999999999"), default),
                (Some("0"), default),
                (Some("1000"), default),
                (Some(" 40000 "), 40_000),
                (Some("90000"), 90_000),
                (Some("600000"), max),
                (Some(&*u64::MAX.to_string()), max),
            ] {
                assert_eq!(
                    ms(parse_daemon_start_timeout(input)),
                    expected,
                    "input {input:?}"
                );
            }
            assert!(DAEMON_START_POLL_TIMEOUT_MAX > DAEMON_START_POLL_TIMEOUT);
        }
    }

    /// Issue #1121 round two, B6: a non-primary endpoint — the pre-#1121
    /// compatibility spelling — is refused before anything is unlinked or
    /// spawned. The planted socket must survive untouched and `spawn_fn` must
    /// never run; both are the damage the refusal exists to prevent.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_non_primary_endpoint_is_refused_before_anything_is_unlinked_or_spawned() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().expect("tempdir");
        let legacy = dir.path().join("legacy.sock");
        // A dead socket: bound, then the listener dropped, so the inode stays
        // and nothing answers — exactly the state that sends a *primary*
        // endpoint down the `remove_file` branch.
        drop(std::os::unix::net::UnixListener::bind(&legacy).expect("bind"));
        crate::platform::fsperm::set_endpoint_mode_owner_only(&legacy).expect("0o600");

        let endpoint = LocalEndpoint::from_resolved(crate::platform::paths::ResolvedEndpoint::new(
            legacy.clone(),
            crate::platform::paths::EndpointSource::LegacyCompat,
        ));
        assert!(!endpoint.is_primary());

        let spawned = AtomicBool::new(false);
        let error = ensure_daemon_running(
            &endpoint,
            &dir.path().join("state"),
            || {
                spawned.store(true, Ordering::SeqCst);
                Ok(())
            },
            Duration::from_millis(1),
            Duration::from_millis(10),
        )
        .await
        .expect_err("a legacy address must be refused");

        assert!(
            matches!(error, AttachError::NotAPrimaryEndpoint { .. }),
            "{error}"
        );
        assert!(!spawned.load(Ordering::SeqCst), "nothing may be spawned");
        assert!(
            legacy.exists(),
            "our own legacy socket must not be unlinked: {}",
            legacy.display()
        );
    }

    /// The endpoint poll must actually get to poll. An interval at or above the
    /// total budget collapses the loop into a single check, which would
    /// reintroduce the failure for any daemon that is not already bound.
    #[test]
    fn attach_poll_interval_allows_repeated_checks() {
        assert!(
            DAEMON_START_POLL_INTERVAL * 10 < DAEMON_START_POLL_TIMEOUT,
            "poll interval {DAEMON_START_POLL_INTERVAL:?} is too coarse for a \
             {DAEMON_START_POLL_TIMEOUT:?} budget",
        );
    }

    /// Issue #1020 at the level a client actually reaches it. The unit tests on
    /// `verify_endpoint_trusted` pin the predicate; this pins that lazy-spawn
    /// *consults* it for each shape of planted entry, which is a separate
    /// property — `Path::exists()` follows links, so before this a dangling one
    /// routed around the check entirely.
    ///
    /// Three things are asserted per case, and the middle one is the point:
    /// the call fails `SocketUntrusted` naming the path, **`spawn_fn` never
    /// runs**, and the planted entry is left alone rather than unlinked. A fix
    /// that refused but still started a daemon would leave the operator with a
    /// process that cannot bind and an error about the wrong thing.
    ///
    /// `spawn_fn` is a `FnOnce`, so "did it run" is recorded through an `Arc`
    /// rather than returned.
    #[cfg(unix)]
    #[tokio::test]
    async fn ensure_daemon_running_refuses_a_planted_symlink_without_spawning() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let root = tempfile::tempdir().expect("tempdir");
        let state = root.path().join("state");
        let real = root.path().join("real.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&real).expect("bind");
        crate::platform::fsperm::set_endpoint_mode_owner_only(&real).expect("0o600");

        for (label, target) in [
            // The issue's own case: a link to a socket that would be trusted
            // under its own name, which is what used to be accepted.
            ("live", real.clone()),
            // And the one `Path::exists()` hid: a link to nothing resolves to
            // nothing, but `bind(2)` still sees an entry and returns EADDRINUSE.
            ("dangling", root.path().join("nowhere")),
        ] {
            let planted = root.path().join(format!("{label}.sock"));
            std::os::unix::fs::symlink(&target, &planted).expect("plant the symlink");

            let spawned = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&spawned);
            let err = ensure_daemon_running(
                &LocalEndpoint::at(&planted),
                &state,
                move || {
                    flag.store(true, Ordering::SeqCst);
                    Ok(())
                },
                Duration::from_millis(5),
                Duration::from_millis(50),
            )
            .await
            .expect_err(&format!(
                "a {label} symlink at the endpoint must be refused"
            ));

            assert!(
                matches!(err, AttachError::SocketUntrusted { .. }),
                "a {label} symlink must refuse as untrusted, not as a spawn or timeout \
                 failure: {err}"
            );
            let rendered = err.to_string();
            assert!(rendered.contains("symlink"), "{rendered}");
            assert!(
                rendered.contains(&planted.display().to_string()),
                "the refusal must name the path so the operator can clear it: {rendered}"
            );
            assert!(
                !spawned.load(Ordering::SeqCst),
                "a {label} symlink must be refused BEFORE a daemon is started — the one we \
                 spawn could not bind over it anyway"
            );
            assert!(
                std::fs::symlink_metadata(&planted)
                    .expect("lstat the planted link")
                    .file_type()
                    .is_symlink(),
                "the stale-inode unlink must not reach a path we refused to vouch for"
            );
        }
    }

    /// The control, and the half that matters most: the shapes lazy-spawn
    /// exists for still work. A trusted socket with a live listener short-
    /// circuits without spawning, and an absent path spawns exactly once.
    ///
    /// Without this, `endpoint_entry_present` returning a constant `true` or
    /// `false` would pass every assertion in the test above.
    #[cfg(unix)]
    #[tokio::test]
    async fn ensure_daemon_running_still_accepts_a_real_socket_and_spawns_for_an_absent_one() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let root = tempfile::tempdir().expect("tempdir");
        let state = root.path().join("state");

        let live = root.path().join("live.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&live).expect("bind");
        crate::platform::fsperm::set_endpoint_mode_owner_only(&live).expect("0o600");

        let spawned = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&spawned);
        ensure_daemon_running(
            &LocalEndpoint::at(&live),
            &state,
            move || {
                flag.store(true, Ordering::SeqCst);
                Ok(())
            },
            Duration::from_millis(5),
            Duration::from_millis(50),
        )
        .await
        .expect("a live 0o600 socket of ours is exactly what lazy-spawn short-circuits on");
        assert!(
            !spawned.load(Ordering::SeqCst),
            "a live daemon must not be double-spawned"
        );

        // Nothing at the path: spawn, and the closure creating the socket is
        // what the poll loop then finds.
        let fresh = root.path().join("fresh.sock");
        let fresh_for_spawn = fresh.clone();
        let fresh_holder = Arc::new(std::sync::Mutex::new(None));
        let fresh_holder_for_spawn = Arc::clone(&fresh_holder);
        ensure_daemon_running(
            &LocalEndpoint::at(&fresh),
            &state,
            move || {
                // The post-spawn branch re-checks presence and trust, then
                // probes, so the listener must outlive this closure: a dropped
                // one leaves an inode nobody listens on, which is not a daemon.
                // It need not accept — a listening socket's backlog completes
                // the probe's connect before any `accept`.
                let listener = std::os::unix::net::UnixListener::bind(&fresh_for_spawn)?;
                crate::platform::fsperm::set_endpoint_mode_owner_only(&fresh_for_spawn)?;
                *fresh_holder_for_spawn.lock().unwrap() = Some(listener);
                Ok(())
            },
            Duration::from_millis(5),
            Duration::from_millis(500),
        )
        .await
        .expect("an absent endpoint must be spawned for, not refused");
        drop(fresh_holder);
    }

    /// Issue #2861: the daemon a client starts leaves the sockets to a service
    /// systemd is still stopping, so the client must outwait that too rather
    /// than report that nothing started. Control: with the service settled,
    /// the timeout stands.
    #[cfg(unix)]
    #[tokio::test]
    async fn ensure_daemon_running_outwaits_a_service_that_is_still_stopping() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        for (phase, comes_up) in [(Phase::Stopping, true), (Phase::Settled, false)] {
            let root = tempfile::tempdir().expect("tempdir");
            let socket = root.path().join("attach.sock");
            let asked = Arc::new(AtomicUsize::new(0));
            let listener = Arc::new(Mutex::new(None));
            let (bound, at) = (listener.clone(), socket.clone());
            let outcome = ensure_daemon_running_beside(
                &LocalEndpoint::at(&socket),
                &root.path().join("state"),
                || Ok(()),
                Duration::from_millis(1),
                Duration::from_millis(20),
                move |_: &Path| {
                    // The service's daemon listens once the timeout has run
                    // out twice.
                    if phase == Phase::Stopping && asked.fetch_add(1, Ordering::SeqCst) == 1 {
                        let service =
                            std::os::unix::net::UnixListener::bind(&at).expect("the service binds");
                        crate::platform::fsperm::set_endpoint_mode_owner_only(&at).expect("0o600");
                        *bound.lock().unwrap() = Some(service);
                    }
                    phase
                },
            )
            .await;
            assert_eq!(outcome.is_ok(), comes_up, "{phase:?}: {outcome:?}");
            drop(listener);
        }
    }

    /// A Unix socket bound with `bind(2)` but not yet `listen(2)`ed: the inode
    /// is on disk at `0o600` and every `connect(2)` is refused. That is the
    /// state a freshly spawned daemon is in for the instant between the two
    /// calls inside `UnixListener::bind`. Returns the fd, which the caller
    /// later `listen`s on (or closes).
    #[cfg(unix)]
    fn bind_without_listening(path: &Path) -> std::os::fd::OwnedFd {
        use std::os::fd::FromRawFd;
        use std::os::unix::ffi::OsStrExt;

        // SAFETY: plain socket/bind syscalls on a zeroed `sockaddr_un` whose
        // path fits (asserted), with the fd owned by the returned `OwnedFd`.
        unsafe {
            let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
            assert!(fd >= 0, "socket: {}", std::io::Error::last_os_error());
            let owned = std::os::fd::OwnedFd::from_raw_fd(fd);
            let mut addr: libc::sockaddr_un = std::mem::zeroed();
            addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
            let bytes = path.as_os_str().as_bytes();
            assert!(bytes.len() < addr.sun_path.len(), "socket path too long");
            for (dst, src) in addr.sun_path.iter_mut().zip(bytes) {
                *dst = *src as libc::c_char;
            }
            let rc = libc::bind(
                fd,
                std::ptr::addr_of!(addr).cast(),
                std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
            );
            assert_eq!(rc, 0, "bind: {}", std::io::Error::last_os_error());
            owned
        }
    }

    /// The post-spawn poll must not report the daemon ready until it is
    /// LISTENING, not merely bound. Lazy-spawn's caller connects straight away
    /// (the build-version handshake), so returning on the inode alone handed it
    /// a socket that refused the connection whenever the daemon was preempted
    /// between `bind(2)` and `listen(2)` — the startup failure
    /// `build-version handshake probe failed: Connection refused (os error
    /// 111)` seen under heavy load. Here the stand-in daemon binds, then
    /// listens only after a delay; the first connect after `Ok` must succeed.
    #[cfg(unix)]
    #[tokio::test]
    async fn ensure_daemon_running_waits_for_a_listener_not_just_the_inode() {
        use std::os::fd::AsRawFd;

        let root = tempfile::tempdir().expect("tempdir");
        let state = root.path().join("state");
        let sock = root.path().join("slow.sock");
        let sock_for_spawn = sock.clone();
        let (fd_tx, fd_rx) = std::sync::mpsc::channel();

        let listener_thread = std::thread::spawn(move || {
            let fd: std::os::fd::OwnedFd = fd_rx.recv().expect("spawn_fn sends the fd");
            std::thread::sleep(Duration::from_millis(300));
            // SAFETY: `fd` is a bound AF_UNIX stream socket this thread owns.
            let rc = unsafe { libc::listen(fd.as_raw_fd(), 16) };
            assert_eq!(rc, 0, "listen: {}", std::io::Error::last_os_error());
            fd // keep it open until the test is done
        });

        ensure_daemon_running(
            &LocalEndpoint::at(&sock),
            &state,
            move || {
                let fd = bind_without_listening(&sock_for_spawn);
                crate::platform::fsperm::set_endpoint_mode_owner_only(&sock_for_spawn)?;
                fd_tx.send(fd).expect("listener thread is waiting");
                Ok(())
            },
            Duration::from_millis(5),
            Duration::from_secs(5),
        )
        .await
        .expect("a daemon that starts listening within the budget is ready");

        std::os::unix::net::UnixStream::connect(&sock).expect(
            "lazy-spawn reported the daemon ready, so the caller's first connect must succeed",
        );
        drop(listener_thread.join().expect("listener thread"));
    }

    /// And the converse: an inode that never starts listening is not a daemon,
    /// so the poll runs out its budget with `DaemonStartTimeout` (naming the
    /// log to read) instead of returning `Ok` for the caller's connect to fail.
    #[cfg(unix)]
    #[tokio::test]
    async fn ensure_daemon_running_times_out_on_an_inode_that_never_listens() {
        let root = tempfile::tempdir().expect("tempdir");
        let state = root.path().join("state");
        let sock = root.path().join("mute.sock");
        let sock_for_spawn = sock.clone();
        let holder = std::sync::Arc::new(std::sync::Mutex::new(None));
        let holder_for_spawn = std::sync::Arc::clone(&holder);

        let error = ensure_daemon_running(
            &LocalEndpoint::at(&sock),
            &state,
            move || {
                let fd = bind_without_listening(&sock_for_spawn);
                crate::platform::fsperm::set_endpoint_mode_owner_only(&sock_for_spawn)?;
                *holder_for_spawn.lock().unwrap() = Some(fd);
                Ok(())
            },
            Duration::from_millis(5),
            Duration::from_millis(100),
        )
        .await
        .expect_err("a bound socket nobody listens on must not read as a ready daemon");
        assert!(
            matches!(error, AttachError::DaemonStartTimeout { .. }),
            "{error}"
        );
        drop(holder);
    }
}
