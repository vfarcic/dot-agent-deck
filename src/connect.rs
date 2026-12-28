//! PRD #76 M2.4 + M2.9 — `dot-agent-deck connect [name]`.
//!
//! After the 2026-05-09 architectural pivot the laptop-side ssh socket
//! bridge was deleted (M2.7); M2.9 reintroduces `connect` as a thin
//! `ssh -t` exec wrapper:
//!
//! 1. **lookup / picker** — `lookup_remote` / `pick_deck` resolve the
//!    registry entry. A row of `remotes.toml` that is not an ssh row is
//!    refused: a deck in a cluster is registered in `cluster-decks.toml` with
//!    `remote add --kubernetes`, and `main.rs` opens it before reaching this
//!    module (PRD #2662 M9b).
//! 2. **version probe** — one short `ssh <target> dot-agent-deck --version`
//!    classifies host-unreachable and missing-binary outcomes before we hand
//!    the terminal over, and returns the remote's version for the upgrade
//!    nudge. A `daemon hello` handshake follows, as proof the installed binary
//!    runs; neither probe compares a version against the laptop's own
//!    (issue #491 — see [`probe_remote_protocol`]).
//! 3. **exec** — `ssh -t -- <target> env DOT_AGENT_DECK_VIA_DAEMON=1 <install_path>`
//!    runs the deck TUI on the remote with stdio inherited from the user.
//!    The TUI's M2.8 external-daemon mode lazy-spawns the persistent
//!    daemon; the laptop process blocks until ssh exits and propagates the
//!    exit code. The daemon and any agents on the remote keep running
//!    because the daemon is detached.
//!
//! No socket relay or laptop-side daemon ever runs in this flow — that's
//! M2.7's deliberate simplification.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use thiserror::Error;

use crate::build_version_handshake::KEEP_DAEMON_ENV;
use crate::cluster_link::registry::ClusterDeckEntry;
use crate::daemon_protocol::AttachResponse;
use crate::daemon_upgrade::{
    NotRestartedReason, RestartDecider, TtyDecider, UpgradeOutcome, client_is_newer,
};
use crate::deck_list::shown_field;
use crate::remote::{
    RemoteConfigError, RemoteEntry, RemoteShell, RemotesFile, SshError, SshExecutor, SshTarget,
};
use crate::version::parse_version_output;

/// The one `kind` of `remotes.toml` row `connect` opens. `remote add`
/// writes no other; a row of another kind was written by hand, and is
/// refused up front rather than failing as ssh deeper in the connect path.
const KIND_SSH: &str = "ssh";

/// Maximum invalid attempts on the picker prompt before bailing. Three is the
/// usual ergonomic choice for a numeric prompt — the user gets two retries
/// after the first miss before we conclude they're not paying attention.
const PICKER_MAX_RETRIES: usize = 3;

/// Where `remote add` installs `dot-agent-deck` on a remote with no Homebrew
/// install of it, and the binary `connect` runs for an entry that records no
/// other ([`RemoteEntry::remote_binary`]). Invoked by absolute path because a
/// non-interactive ssh shell typically doesn't have `~/.local/bin` on PATH.
///
/// Issue #1372 made the location a field on `RemoteEntry`, because a remote
/// whose deck came from Homebrew has it at `<prefix>/bin/dot-agent-deck`
/// instead. A client older than that still runs this path unconditionally, so
/// a remote whose only install is Homebrew's stays unreachable from one.
pub const REMOTE_INSTALL_PATH: &str = "~/.local/bin/dot-agent-deck";

/// Default budget for the version-probe ssh round-trip. Overridable via
/// `DOT_AGENT_DECK_SSH_PROBE_TIMEOUT_SECS` — useful when a remote is reachable
/// but slow (cold-start VMs, congested networks). The probe is intentionally
/// short: an unresponsive remote should fail-fast rather than wedge `connect`
/// for a TCP timeout. The override is clamped to
/// `[1, PROBE_TIMEOUT_SECS_MAX]` — see [`probe_timeout_secs`].
///
/// **This is what ssh is allowed, not when the laptop gives up.** It becomes
/// `ConnectTimeout` and `ServerAliveInterval` on the probe's ssh, which bound
/// ssh's own wallclock at roughly twice it; the laptop-side kill is armed
/// later still, at [`crate::remote::wallclock_kill_secs`] of this value, so it
/// backstops those options rather than pre-empting them. Issue #858 is what
/// that separation is for: armed at this number, the kill was the binding
/// constraint and reported a connection ssh had not finished with as an
/// unreachable host. Raising this default is therefore NOT the remedy for a
/// slow link failing at the deadline — it scales both bounds together and
/// leaves the relationship between them wherever it was.
const PROBE_TIMEOUT_SECS_DEFAULT: u64 = 10;
/// Upper bound on the parsed env var. One hour is well above any realistic
/// cold-start / VPN delay and prevents `Instant::now() + Duration::from_secs(secs)`
/// from panicking on extreme values (e.g. `u64::MAX`). Without this clamp,
/// the panic would unwind between `Command::spawn()` and the polling loop in
/// `remote::run_with_wallclock_kill`, leaking a live ssh child because
/// Rust's `Child` drop does not reap.
const PROBE_TIMEOUT_SECS_MAX: u64 = 3600;
const PROBE_TIMEOUT_ENV: &str = "DOT_AGENT_DECK_SSH_PROBE_TIMEOUT_SECS";

/// Env var the remote TUI reads to choose the M2.8 external-daemon mode.
/// Mirrored from `agent_pty::DOT_AGENT_DECK_VIA_DAEMON`; we don't depend on
/// that module here because connect.rs is built into the laptop CLI surface
/// and shouldn't pull agent-side internals into its dependency graph.
const VIA_DAEMON_ENV: &str = "DOT_AGENT_DECK_VIA_DAEMON";

/// PRD #148: SSH keepalive cadence for the *live* connect session. Once an
/// `ssh -t` session is up ssh otherwise keeps it alive indefinitely with no
/// liveness probing, so a connection killed by laptop sleep is never noticed
/// and the TUI freezes on a dead socket. `ServerAlive*` makes ssh probe the
/// peer over the encrypted channel every `LIVE_KEEPALIVE_INTERVAL_SECS` and
/// drop the session after `LIVE_KEEPALIVE_COUNT_MAX` consecutive unanswered
/// probes, so a dead connection is torn down within roughly
/// `interval × count` (~45s) instead of hanging forever.
///
/// Distinct from the probe path in `remote.rs` (`ServerAliveCountMax=1`, which
/// wants fail-fast): the live interactive session uses a higher count so a
/// brief real network blip (15–30s) doesn't tear down a working session.
const LIVE_KEEPALIVE_INTERVAL_SECS: u64 = 15;
const LIVE_KEEPALIVE_COUNT_MAX: u64 = 3;

/// PRD #148: total number of `ssh -t` spawns `run_connect` will attempt before
/// giving up — the initial connect plus up to `MAX_CONNECT_ATTEMPTS - 1`
/// automatic reconnects after a transport drop (ssh exit 255). Bounded so a
/// genuinely-gone remote surfaces an error and a sane exit code instead of
/// looping forever; with [`RECONNECT_BACKOFF`] this caps the reconnect window
/// at roughly `(MAX_CONNECT_ATTEMPTS - 1) × backoff` plus probe round-trips.
const MAX_CONNECT_ATTEMPTS: usize = 5;

/// PRD #148: fixed delay between reconnect attempts. Gives a just-woken
/// laptop's network a moment to come back (wifi association, DHCP, VPN) before
/// the next re-probe; the probe itself is the reachability gate, this just
/// avoids hammering it the instant ssh reports the drop.
const RECONNECT_BACKOFF: Duration = Duration::from_secs(2);

/// PRD #148: ssh's own exit code for a transport/auth failure (dropped
/// connection, keepalive timeout, refused, auth). ssh passes a clean remote
/// exit through verbatim, so 255 uniquely marks "the transport died, not the
/// user quit" — the signal auto-reconnect keys on. Also returned by
/// `run_connect` when the reconnect budget is exhausted, since a transport
/// failure is ultimately what happened. Mirrors the contract documented at
/// `src/remote.rs` (the exit-255 handling in `SystemSshExecutor::run`).
const SSH_TRANSPORT_FAILURE_EXIT_CODE: i32 = 255;

#[derive(Debug, Error)]
pub enum RemoteConnectError {
    #[error(
        "No remote named '{shown_name}'. Run `dot-agent-deck remote list` to see configured remotes.",
        shown_name = shown_field(name)
    )]
    UnknownName { name: String },
    #[error(
        "Remote '{shown_name}' is not an ssh row of remotes.toml, so connect cannot open it. Remove it with `dot-agent-deck remote remove {shown_name}`; a deck in a Kubernetes cluster is registered with `dot-agent-deck remote add <name> --kubernetes --context <context> --namespace <namespace>`.",
        shown_name = shown_field(name)
    )]
    NotAnSshRow { name: String },
    #[error(
        "No remotes configured. Run `dot-agent-deck remote add <name> <host>` to add one, or `dot-agent-deck remote add <name> --kubernetes --context <context> --namespace <namespace>` for a deck in a Kubernetes cluster."
    )]
    NoRemotesConfigured,
    #[error("Invalid selection after {attempts} attempts; aborting.")]
    PickerGaveUp { attempts: usize },
    /// Couldn't reach the remote at all (network, DNS, refused, timeout).
    /// `detail` carries ssh's stderr verbatim so the user sees what ssh
    /// itself complained about — that's almost always more diagnostic than
    /// any wrapping we could do.
    #[error(
        "Could not reach remote '{shown_name}': {detail}\nCheck your ssh config (`~/.ssh/config`), the host is up, and the network path is open.",
        shown_name = shown_field(name)
    )]
    HostUnreachable { name: String, detail: String },
    /// ssh reached the host but could not establish a requested remote
    /// forward. The client cannot distinguish a listener collision from an
    /// sshd policy refusal, so direct the user to the doctor instead of
    /// guessing which side is at fault.
    #[error(
        "SSH forwarding failed for remote '{shown_name}': {detail}\nThe remote port may already be bound, or `AllowTcpForwarding` may be disabled on the remote. Run `dot-agent-deck remote doctor {shown_name}` to distinguish the cause.",
        shown_name = shown_field(name)
    )]
    ForwardFailed { name: String, detail: String },
    /// The remote is reachable but `dot-agent-deck` isn't installed (or
    /// isn't on the absolute install path we expect). Hint at `remote
    /// upgrade` because that re-runs the install pipeline against the same
    /// registry entry.
    #[error(
        "Remote '{shown_name}' is reachable but `dot-agent-deck` was not found at {install_path}. {fix}",
        shown_name = shown_field(name),
        fix = reinstall_hint(name, install_path)
    )]
    RemoteBinaryMissing { name: String, install_path: String },
    /// The remote ran the deck (or its shell tried to) and that failed, so
    /// the host is reachable and trying again cannot help: a binary for
    /// another platform, a missing library. `detail` is what the remote said,
    /// escaped for a terminal.
    #[error(
        "Remote '{shown_name}' is reachable but `{install_path} --version` failed there: {detail}\n{fix}",
        shown_name = shown_field(name),
        fix = reinstall_hint(name, install_path)
    )]
    RemoteBinaryFailed {
        name: String,
        install_path: String,
        detail: String,
    },
    /// Could not even spawn ssh (e.g. ssh binary not on PATH, fork failed).
    /// Distinct from `HostUnreachable` — that one means ssh ran and
    /// reported a transport error, this one means ssh itself never started.
    #[error(
        "Failed to spawn `ssh` for remote '{shown_name}': {source}",
        shown_name = shown_field(name)
    )]
    SpawnFailed {
        name: String,
        #[source]
        source: std::io::Error,
    },
    /// PRD #76 M2.21, narrowed by issue #491: the remote never answered the
    /// `daemon hello` handshake, so we cannot confirm a working deck binary is
    /// installed there — the subcommand is missing (pre-M2.21), the install is
    /// broken, or something else answered in its place. Fatal, because
    /// `connect` is about to hand the user's terminal to that binary: a remote
    /// that cannot answer a one-line handshake has no business receiving it.
    ///
    /// This is the "remote too old to handshake" *floor* (PRD #161 D3) with the
    /// version *comparison* removed. It deliberately carries no version
    /// numbers: the laptop's compiled-in `PROTOCOL_VERSION` is never a party to
    /// any wire conversation in this flow (`connect` ssh's in and runs the
    /// *remote* binary's TUI, which attaches to the *remote* daemon), so
    /// quoting it at the user described a comparison that measured nothing.
    /// [`probe_remote_protocol`] carries the full reasoning.
    #[error(
        "Remote '{shown_name}' did not answer the `daemon hello` handshake, so its `dot-agent-deck` is too old or the install is broken. Run `dot-agent-deck remote upgrade {shown_name}` to reinstall.",
        shown_name = shown_field(name)
    )]
    RemoteHandshakeUnsupported { name: String },
    /// PRD #76 M2.21: the remote daemon answered the handshake but flagged
    /// `ok: false` in its response. The wire format isn't skewed (a legacy
    /// remote wouldn't reach this branch), so the right user action is to
    /// investigate the remote daemon rather than to upgrade either binary.
    /// `message` carries any `error` string the remote included, when present.
    #[error(
        "Remote '{shown_name}' rejected the protocol handshake{message_suffix}.\nInvestigate the remote daemon (logs, recent restarts, disk space) before retrying.",
        shown_name = shown_field(name),
        message_suffix = if message.is_empty() { String::new() } else { format!(": {message}") }
    )]
    RemoteHandshakeError { name: String, message: String },
    /// PRD #345 second audit: a probe's captured output reached its byte cap,
    /// so what arrived is a *prefix* of what the remote sent. Refusing to
    /// parse it is the entire point of the variant. Both probes are
    /// head-anchored parsers — `parse_version_output` reads the first two
    /// tokens and ignores the rest, `serde_json::from_str` runs after a
    /// `trim()` — so a flood that merely *begins* with a valid version pair,
    /// or a valid reply padded with whitespace to exactly the cap, parsed
    /// clean and was trusted as authoritative.
    ///
    /// Deliberately NOT folded into `HostUnreachable` (the host plainly IS
    /// reachable — it answered, at length) nor into `RemoteBinaryMissing`
    /// (something is installed there and it ran). `remote doctor` therefore
    /// reports the affected check UNKNOWN rather than PASS or FAIL, and
    /// `is_reachability_error` leaves it fatal: a remote that floods a probe
    /// will flood the retry too.
    #[error(
        "Remote '{shown_name}' produced more than {cap} bytes from `{probe}`, so the reply is a fragment and was not parsed.\nA probe answer is normally well under a kilobyte — investigate the remote binary and the shell startup files that run before it.",
        shown_name = shown_field(name)
    )]
    ProbeOutputTruncated {
        name: String,
        probe: &'static str,
        cap: usize,
    },
    #[error(transparent)]
    Registry(#[from] RemoteConfigError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// How to put a working deck at `install_path` on remote `name`. A Windows
/// path (a Unix one cannot hold a `\`, [`crate::remote::RemoteBinaryPath`])
/// means a Windows host, where `remote upgrade` cannot install.
fn reinstall_hint(name: &str, install_path: &str) -> String {
    if install_path.contains('\\') {
        "Install the deck on that machine with Scoop, or run `dot-agent-deck remote add` again so it records where the deck is.".to_string()
    } else {
        format!(
            "Run `dot-agent-deck remote upgrade {}` to (re)install.",
            shown_field(name)
        )
    }
}

/// Resolve a remote by name from the registry at `path`. Errors with
/// `UnknownName` if the name is missing or `NotAnSshRow` if the entry is
/// not an ssh row.
pub fn lookup_remote(name: &str, path: &Path) -> Result<RemoteEntry, RemoteConnectError> {
    let registry = RemotesFile::load(path)?;
    let entry = registry
        .remotes
        .into_iter()
        .find(|r| r.name == name)
        .ok_or_else(|| RemoteConnectError::UnknownName {
            name: name.to_string(),
        })?;
    if entry.kind != KIND_SSH {
        return Err(RemoteConnectError::NotAnSshRow { name: entry.name });
    }
    Ok(entry)
}

/// A deck the picker offers ([`pick_deck`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickedDeck {
    /// A row of `remotes.toml`.
    Remote(Box<RemoteEntry>),
    /// PRD #2662 M9b: a deck in a cluster, from `cluster-decks.toml`.
    Cluster(ClusterDeckEntry),
}

impl PickedDeck {
    fn name(&self) -> &str {
        match self {
            Self::Remote(entry) => &entry.name,
            Self::Cluster(deck) => &deck.name,
        }
    }

    /// The deck, unless it is a row `connect` cannot open.
    fn openable(self) -> Result<Self, RemoteConnectError> {
        match self {
            Self::Remote(entry) if entry.kind != KIND_SSH => {
                Err(RemoteConnectError::NotAnSshRow { name: entry.name })
            }
            deck => Ok(deck),
        }
    }
}

/// Render one picker row. A row that is not an ssh row is listed but tagged,
/// so the user knows why picking it fails.
fn format_picker_row(idx: usize, deck: &PickedDeck) -> String {
    let about = match deck {
        PickedDeck::Remote(entry) if entry.kind != KIND_SSH => {
            "not an ssh row; connect cannot open it".to_string()
        }
        PickedDeck::Remote(entry) => format!("ssh, {}", shown_field(&entry.host)),
        PickedDeck::Cluster(deck) => format!(
            "in a cluster, context {}, namespace {}",
            shown_field(&deck.context),
            shown_field(&deck.namespace)
        ),
    };
    format!("  {idx}) {:<12} ({about})\n", shown_field(deck.name()))
}

/// Run the env picker, over the registry at `path` and then `cluster_decks`.
///
/// - 0 entries: error with the empty-state hint (this is a hard "can't
///   proceed" — distinct from `remote list`'s ambient empty state).
/// - 1 entry: auto-pick. Print "Connecting to <name>..." and return without
///   prompting. A registry whose one row is not an ssh row is refused.
/// - 2+ entries: numbered prompt. Up to [`PICKER_MAX_RETRIES`] invalid
///   attempts before giving up.
///
/// Generic over `BufRead` / `Write` so tests can inject fake I/O.
pub fn pick_deck<R: BufRead, W: Write>(
    path: &Path,
    cluster_decks: Vec<ClusterDeckEntry>,
    input: &mut R,
    output: &mut W,
) -> Result<PickedDeck, RemoteConnectError> {
    let mut decks: Vec<PickedDeck> = RemotesFile::load(path)?
        .remotes
        .into_iter()
        .map(|entry| PickedDeck::Remote(Box::new(entry)))
        .chain(cluster_decks.into_iter().map(PickedDeck::Cluster))
        .collect();
    if decks.is_empty() {
        return Err(RemoteConnectError::NoRemotesConfigured);
    }
    if decks.len() == 1 {
        let deck = decks.remove(0).openable()?;
        writeln!(output, "Connecting to {}...", shown_field(deck.name()))?;
        return Ok(deck);
    }

    writeln!(output, "Select a remote:")?;
    for (i, deck) in decks.iter().enumerate() {
        write!(output, "{}", format_picker_row(i + 1, deck))?;
    }

    let mut attempts = 0usize;
    loop {
        write!(output, "> ")?;
        output.flush()?;
        let mut line = String::new();
        let n = input.read_line(&mut line)?;
        // EOF without a valid pick is the same failure mode as an invalid
        // entry — bail rather than spin forever.
        if n == 0 {
            return Err(RemoteConnectError::PickerGaveUp {
                attempts: attempts + 1,
            });
        }
        let trimmed = line.trim();
        match trimmed.parse::<usize>() {
            Ok(n) if (1..=decks.len()).contains(&n) => {
                return decks.remove(n - 1).openable();
            }
            _ => {
                attempts += 1;
                if attempts >= PICKER_MAX_RETRIES {
                    return Err(RemoteConnectError::PickerGaveUp { attempts });
                }
                writeln!(
                    output,
                    "Please enter a number between 1 and {}.",
                    decks.len()
                )?;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// M2.9 — version probe + ssh -t exec wrapper.
// ---------------------------------------------------------------------------

/// Read the probe-timeout override, falling back to [`PROBE_TIMEOUT_SECS_DEFAULT`].
/// Invalid values fall back silently — a malformed env var should not block
/// `connect` outright.
///
/// Result is clamped to `[1, PROBE_TIMEOUT_SECS_MAX]`:
/// - Lower bound `1`: OpenSSH treats `ConnectTimeout=0` as "no explicit
///   timeout" and `ServerAliveInterval=0` as "keepalives disabled" (so a
///   literal 0 disables the ssh-side guard entirely), AND the laptop-side
///   wallclock kill in `remote::run_with_wallclock_kill` would fire instantly
///   on `Duration::from_secs(0)`. A 1-second floor avoids both fail-open
///   modes; LAN round-trips are well under a second so it's a defensible
///   minimum.
/// - Upper bound `PROBE_TIMEOUT_SECS_MAX` (one hour): prevents
///   `Instant::now() + Duration::from_secs(secs)` from panicking on absurd
///   values (e.g. `u64::MAX`). The clamp closes a self-DoS / ssh-child-leak
///   path: without it, an extreme env var would panic *after* the ssh child
///   was spawned, and `Child::drop` does not reap.
pub fn probe_timeout_secs() -> u64 {
    std::env::var(PROBE_TIMEOUT_ENV)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(PROBE_TIMEOUT_SECS_DEFAULT)
        .clamp(1, PROBE_TIMEOUT_SECS_MAX)
}

/// Maximum bytes the binary-version probe keeps from either stream.
///
/// `dot-agent-deck --version` prints one short line, and the biggest thing ssh
/// itself ever writes here is a handful of lines of transport complaint, so
/// 8 KiB is three orders of magnitude of headroom. The cap is not about the
/// honest case: `SshExecutor::run` drains both pipes with `read_to_end`, and
/// the wallclock deadline bounds *duration*, not *bytes* — so before this a
/// hostile remote (or a shell startup file that never stops printing) could
/// stream at line rate for the whole
/// `DOT_AGENT_DECK_SSH_PROBE_TIMEOUT_SECS` window, which the user can stretch
/// to an hour, and grow the laptop's capture the entire time. Same class of
/// bug, and same remedy, as the bounded `--task-file`/stdin reads in `f6162aa`
/// (issue #328). Applies symmetrically to stdout and stderr under
/// [`crate::remote::SystemSshExecutor`]; stderr matters here because it is the
/// stream this function quotes back into `HostUnreachable`.
pub const PROBE_VERSION_CAP: usize = 8 * 1024;

/// Run a one-shot version probe over ssh and return the remote's version.
///
/// PRD #161 M1.2 (D3): this probe is part of the connect **floor** — it
/// detects an unreachable host or a missing/foreign binary so the user gets
/// an actionable message before the terminal is handed over. It no longer
/// *compares* the remote version against the laptop's: the laptop is only
/// ssh + a terminal, so a laptop↔remote version difference guards nothing.
/// The returned version string instead feeds the newer-only upgrade nudge
/// ([`maybe_nudge_upgrade`]); an un-upgraded remote connects normally.
///
/// Two failure modes are distinguished so the caller can give the user an
/// actionable message:
///
/// - **Host-unreachable** — ssh itself failed to connect (transport error,
///   surfaced by `SshError::ConnectionRefused` / `Io` / `Other`). Wrapped
///   into `HostUnreachable` with ssh's stderr verbatim.
/// - **Binary-missing** — ssh succeeded but the remote shell reported
///   "command not found" (exit 127) or stdout doesn't look like a version
///   line. Wrapped into `RemoteBinaryMissing` with a `remote upgrade` hint.
/// - **Binary-failed** — ssh succeeded and the command failed in some other
///   way. Wrapped into `RemoteBinaryFailed` with the remote's own words, and
///   not into `HostUnreachable`: the host answered, so `connect` does not try
///   again and `remote doctor` does not blame the connection.
///
/// On success the parsed remote version string is returned (e.g. `0.31.0`).
///
/// Auth failures and host-key issues are folded into `HostUnreachable` —
/// the message tells the user to check their ssh config, which is the right
/// recourse for both cases. The `connect` flow can't paper over a missing
/// key the way `remote add` can't, so the wording is uniform.
pub fn probe_remote_version(
    executor: &dyn SshExecutor,
    target: &SshTarget,
    name: &str,
    install_path: &str,
) -> Result<String, RemoteConnectError> {
    probe_remote_version_in(executor, target, name, install_path, RemoteShell::Posix)
}

/// [`probe_remote_version`] with the command line written for `shell`, the
/// host's shell (PRD #164).
pub fn probe_remote_version_in(
    executor: &dyn SshExecutor,
    target: &SshTarget,
    name: &str,
    install_path: &str,
    shell: RemoteShell,
) -> Result<String, RemoteConnectError> {
    // The probe command runs through the remote shell; we use the absolute
    // install_path because non-interactive ssh shells typically don't have
    // ~/.local/bin on PATH (same fix as ea8c748).
    let cmd = shell.deck_command(install_path, "--version");
    match classify_version_probe(executor.run_capped(target, &cmd, PROBE_VERSION_CAP)) {
        Ok(version) => Ok(version),
        Err(VersionProbeFailure::Ssh(ssh_err)) => Err(map_probe_ssh_error(name, ssh_err)),
        Err(VersionProbeFailure::Truncated) => Err(RemoteConnectError::ProbeOutputTruncated {
            name: name.to_string(),
            probe: "--version",
            cap: PROBE_VERSION_CAP,
        }),
        Err(VersionProbeFailure::BinaryMissing) => Err(RemoteConnectError::RemoteBinaryMissing {
            name: name.to_string(),
            install_path: install_path.to_string(),
        }),
        // Any other non-zero exit means the remote ran *something* and it
        // failed, so the user sees what it said rather than a misleading
        // "binary missing" hint.
        Err(VersionProbeFailure::Failed { detail }) => {
            Err(RemoteConnectError::RemoteBinaryFailed {
                name: name.to_string(),
                install_path: install_path.to_string(),
                detail,
            })
        }
    }
}

/// Why the binary-version probe (`<install_path> --version` over ssh) produced
/// no version: [`classify_version_probe`]'s classification, shared by
/// [`probe_remote_version`] and the desktop's remote start
/// ([`crate::daemon_start`], issue #1490) so the two cannot disagree about what
/// a reply means.
#[derive(Debug)]
pub enum VersionProbeFailure {
    /// ssh itself failed: unreachable, authentication, host key.
    Ssh(SshError),
    /// A stream reached its cap, so the reply is a prefix and was not parsed.
    Truncated,
    /// ssh succeeded and the remote shell found no deck binary at the path
    /// (or something that does not print a deck version line).
    BinaryMissing,
    /// The remote ran something and it failed; `detail` is its stderr,
    /// escaped for a terminal.
    Failed { detail: String },
}

/// Whether a remote command's exit `status` and `stderr` say the binary it
/// named is not there. Exit 127 (and the typical bash "command not found"
/// message) is the canonical signal; any non-zero exit whose stderr mentions
/// "not found" or "no such file" counts too, because some shells use 126/127
/// inconsistently for permission vs missing. `cmd.exe` on a Windows host exits
/// 1 with either of two sentences, which an English Windows prints as here.
pub fn is_missing_binary(status: i32, stderr: &str) -> bool {
    let stderr = stderr.to_ascii_lowercase();
    status == 127
        || stderr.contains("not found")
        || stderr.contains("no such file")
        || stderr.contains("is not recognized as an internal or external command")
        || stderr.contains("the system cannot find the path specified")
}

/// Classify what one binary-version probe returned: the remote's version, or
/// why there is none. See [`probe_remote_version`] for the failure modes.
pub fn classify_version_probe(
    result: Result<crate::remote::CappedOutput, SshError>,
) -> Result<String, VersionProbeFailure> {
    let capped = result.map_err(VersionProbeFailure::Ssh)?;
    // A stream that reached its cap is a prefix, and `parse_version_output`
    // reads only the FIRST two tokens — so a status-0 remote emitting exactly
    // `PROBE_VERSION_CAP` bytes that merely *begin* with a valid
    // `dot-agent-deck <version>` pair would otherwise PASS on the strength of
    // output we know we stopped reading (PRD #345 second audit). Refusing to
    // trust a truncated handshake is strictly safer for `connect` too, not
    // only for the doctor.
    if capped.truncated {
        return Err(VersionProbeFailure::Truncated);
    }
    let output = capped.output;
    if is_missing_binary(output.status, &output.stderr) {
        return Err(VersionProbeFailure::BinaryMissing);
    }
    if output.status != 0 {
        // The remote wrote this. It reaches a terminal verbatim (and `remote
        // doctor` quotes the first 200 characters of it into its report), so a
        // malicious remote binary or shell startup file could otherwise smuggle
        // CSI/OSC sequences that repaint the screen, retitle the terminal or
        // forge a hyperlink — including over the diagnostic's own conclusions.
        // Escape, don't strip: the user should be able to SEE that the remote
        // sent something peculiar.
        let detail = if output.stderr.trim().is_empty() {
            format!("ssh exited with status {}", output.status)
        } else {
            crate::untrusted_text::escape_control_and_bidi(&crate::deck_list::hide_credentials(
                output.stderr.trim(),
            ))
        };
        return Err(VersionProbeFailure::Failed { detail });
    }
    // PRD #161 M1.2: no laptop↔remote comparison — just surface the remote
    // version for the newer-only nudge decision. Status 0 but stdout that does
    // not look like a version line (e.g. `dot-agent-deck` replaced with a stub
    // script) is binary-missing, because `remote upgrade` is the right
    // recovery path.
    parse_version_output(&output.stdout).ok_or(VersionProbeFailure::BinaryMissing)
}

/// Maximum bytes of stdout the protocol probe accepts before declaring the
/// remote response unparseable. A legitimate `AttachResponse` from `daemon
/// hello` is well under 100 bytes; the cap leaves ~1000x headroom for any
/// future fields and still bounds the in-memory capture so a hostile or
/// broken remote binary that streams unbounded stdout (PRD #76 M2.21 audit
/// P2) can't push the laptop into memory pressure before the probe parses.
/// 64 KiB also matches the typical Linux pipe buffer, so the cap is reached
/// in one buffer's worth of reads.
const PROBE_PROTOCOL_STDOUT_CAP: usize = 64 * 1024;

/// PRD #76 M2.21: run the `daemon hello` handshake over ssh and confirm the
/// remote has a working deck binary to hand the terminal to.
///
/// The remote runs `<install_path> daemon hello`, which prints a JSON
/// `AttachResponse` carrying `server_version` (the remote binary's
/// compiled-in `PROTOCOL_VERSION`). The probe reads that reply as *proof of
/// life* — a real deck binary ran there and answered — and, since issue #491,
/// does not compare the number against the laptop's own.
///
/// `daemon hello` is a static print rather than a round-trip against a running
/// daemon, which is why the probe costs one ssh command and never spawns
/// anything on the remote: the values it reports are properties of the binary
/// on disk, so a live daemon would have nothing to add.
///
/// # Why there is no version comparison (issue #491)
///
/// `connect` is `ssh -t -- <target> env DOT_AGENT_DECK_VIA_DAEMON=1
/// <install_path>` (see [`build_connect_command`], which requests no port or
/// socket forwarding). That runs the *remote* binary's TUI on the remote's
/// pty, and that TUI attaches to the *remote* daemon over a socket resolved by
/// [`crate::config::attach_socket_path`] — a function that takes no host and
/// can only name a path on the machine it runs on. The laptop opens no attach
/// connection at all in this flow; it blocks on ssh until the session ends.
///
/// So both ends of the attach conversation are the same install on the same
/// machine and agree on `PROTOCOL_VERSION` by construction, and the laptop's
/// constant was never a party to it. Comparing the two constants refused
/// internally-consistent, fully working remotes, and its recommended recovery
/// (`remote upgrade`) swaps the remote binary under the user's live agents —
/// after which the remote's *own* build-id handshake prompts to restart the
/// daemon serving them. The "your remote is older" axis belongs to
/// [`maybe_nudge_upgrade`] instead: newer-only, TTY-only, default-N, and it
/// names the running-agent count as the restart cost. That nudge runs three
/// stages later and was unreachable whenever the protocol digits happened to
/// differ, because the fatal fired first.
///
/// # Failure modes
///
/// All of them mean "the remote could not answer"; none is about skew.
///
/// - Remote answered with `{"ok":false,...}` →
///   [`RemoteConnectError::RemoteHandshakeError`]. The wire shape is
///   compatible; the daemon is signaling an error. User's recovery is to
///   investigate the remote, not to upgrade.
/// - Remote exits non-zero (e.g. pre-M2.21 binary that doesn't recognize
///   `daemon hello`) → [`RemoteConnectError::RemoteHandshakeUnsupported`].
/// - Remote exits 0 but stdout doesn't parse as a JSON `AttachResponse`, or
///   parses without a `server_version` at all → same variant: something ran
///   there, but nothing we can identify as a deck.
///
/// PRD #161 M1.2 (D3) had already removed the finer-grained `build_version`
/// comparison on identical reasoning — "that laptop↔remote build-id comparison
/// guarded nothing (the laptop is only ssh + a terminal)" — while keeping the
/// protocol digits as a "structural floor". Issue #491 is that same sentence
/// applied to the half it spared. What survives as the floor is the *presence*
/// of an answer, not its value.
///
/// On success the probe returns the remote's `running_agents` count (when the
/// reply carries one) so the upgrade nudge can state the restart cost; the
/// static `daemon hello` CLI has no registry to enumerate, so that is `None`
/// today.
///
/// Transport failures (`SshError`) fold into `HostUnreachable` via the same
/// `map_probe_ssh_error` the binary-version probe uses — the user's
/// recovery hint (check ssh config) is identical.
///
/// Stdout is capped at [`PROBE_PROTOCOL_STDOUT_CAP`] bytes; see that
/// constant for the threat model.
pub fn probe_remote_protocol(
    executor: &dyn SshExecutor,
    target: &SshTarget,
    name: &str,
    install_path: &str,
) -> Result<Option<usize>, RemoteConnectError> {
    probe_remote_protocol_in(executor, target, name, install_path, RemoteShell::Posix)
}

/// [`probe_remote_protocol`] with the command line written for `shell`, the
/// host's shell (PRD #164).
pub fn probe_remote_protocol_in(
    executor: &dyn SshExecutor,
    target: &SshTarget,
    name: &str,
    install_path: &str,
    shell: RemoteShell,
) -> Result<Option<usize>, RemoteConnectError> {
    // SAFETY (audit P3b): `install_path` is interpolated unquoted into a
    // command the remote shell runs, so it must never carry a shell
    // metacharacter. It is either the constant `REMOTE_INSTALL_PATH` or a
    // registry-recorded `RemoteBinaryPath` (issue #1372), which refuses any
    // character outside `[A-Za-z0-9/._+-]` both when parsed from the remote
    // and when `remotes.toml` is deserialized —
    // `remote::homebrew_remote_tests::a_registry_binary_with_shell_metacharacters_is_refused`.
    // On a Windows host it is the constant `WINDOWS_DEFAULT_BINARY` or a
    // recorded `WindowsBinaryPath`, which `cmd_line` quotes.
    let cmd = shell.deck_command(install_path, "daemon hello");
    let result = executor.run_capped(target, &cmd, PROBE_PROTOCOL_STDOUT_CAP);
    match result {
        Err(ssh_err) => Err(map_probe_ssh_error(name, ssh_err)),
        // The parse runs on `output.stdout.trim()`, so a valid reply padded
        // with whitespace to exactly `PROBE_PROTOCOL_STDOUT_CAP` survives
        // truncation as valid JSON and would otherwise be accepted as an
        // authoritative protocol answer (PRD #345 second audit). A fragment is
        // never a handshake, whichever side of it happens to parse.
        Ok(capped) if capped.truncated => Err(RemoteConnectError::ProbeOutputTruncated {
            name: name.to_string(),
            probe: "daemon hello",
            cap: PROBE_PROTOCOL_STDOUT_CAP,
        }),
        Ok(capped) => {
            let output = capped.output;
            if output.status != 0 {
                // A pre-M2.21 binary doesn't know `daemon hello`. clap exits
                // with status 2 and a "unrecognized subcommand" message; some
                // shells fold the message into stdout, others stderr —
                // either way, the right reading is "remote is older than the
                // handshake landed". The non-zero exit also covers any other
                // unexpected runtime failure on the remote (broken install,
                // dependency missing, etc.) which the user resolves the same
                // way: re-run `remote upgrade`.
                return Err(RemoteConnectError::RemoteHandshakeUnsupported {
                    name: name.to_string(),
                });
            }
            let resp: AttachResponse = match serde_json::from_str(output.stdout.trim()) {
                Ok(r) => r,
                Err(_) => {
                    return Err(RemoteConnectError::RemoteHandshakeUnsupported {
                        name: name.to_string(),
                    });
                }
            };
            // Check `ok` before `server_version`: a daemon that responds
            // with `{"ok":false,"error":"..."}` is healthy enough to speak
            // the wire format but is signaling a runtime error. Collapsing
            // it into the legacy-remote hint would point users at the wrong
            // recovery action (audit P3).
            if !resp.ok {
                return Err(RemoteConnectError::RemoteHandshakeError {
                    name: name.to_string(),
                    message: resp.error.unwrap_or_default(),
                });
            }
            match resp.server_version {
                // Issue #491: presence, not equality. A parseable reply
                // carrying a version field is a live deck binary answering;
                // *which* version it reports cannot matter here, because the
                // laptop's constant never joins the attach conversation (see
                // the doc comment above). Surface the running-agent count when
                // the reply carries one so the upgrade nudge can state the
                // restart cost; the static `daemon hello` CLI omits it
                // (`None`).
                Some(_) => Ok(resp.running_agents.map(|s| s.count)),
                // Kept as a floor, deliberately not as a version verdict: a
                // reply with no `server_version` at all is not an older deck
                // disagreeing with us, it is something we cannot identify as a
                // deck. `AttachResponse::hello` always sets the field, so this
                // is a stub, a hand-rolled reply, or a pre-M2.21 shape — none
                // of which should be handed a terminal.
                None => Err(RemoteConnectError::RemoteHandshakeUnsupported {
                    name: name.to_string(),
                }),
            }
        }
    }
}

/// The best-effort human-readable detail carried by an `SshError`. Shared by
/// [`map_probe_ssh_error`] and `remote_doctor`, which needs the same text to
/// decide whether a probe died on a forward failure rather than on the host
/// being unreachable.
///
/// Every arm but the I/O one carries ssh's own stderr, which is written by a
/// peer we do not control and ends up on a terminal. It is escaped here — once,
/// at the single point the probe error paths funnel through — so a hostile
/// endpoint cannot repaint the message that describes it. Escaping is
/// idempotent, so `remote_doctor::render` escaping again at its own seam costs
/// nothing.
///
/// Since issue #723 the two `detail`-carrying arms arrive already **stripped**
/// by `remote::scrub_remote_text`, so this escape is now a second line of
/// defence for them rather than the first. One consequence is deliberate and
/// worth knowing: what the doctor quotes for a transport failure is the
/// printable residue (`[2J`) rather than the escaped original (`\u{1b}[2J`),
/// because the bytes were dropped before this saw them. The escape still does
/// the original work for the `Io` and `HostKeyVerificationFailed` arms, and
/// for every other producer-controlled field the doctor renders — including
/// `probe_remote_version`'s own stderr path above, which escapes at its own
/// seam and is untouched by that change.
pub fn ssh_error_detail(err: &SshError) -> String {
    let raw = match err {
        SshError::ConnectionRefused { detail, .. } => detail.clone(),
        SshError::AuthFailed { detail, .. } => detail.clone(),
        SshError::Io { source, .. } => source.to_string(),
        SshError::HostKeyVerificationFailed { .. } => err.to_string(),
        SshError::Other { detail, .. } => detail.clone(),
    };
    crate::untrusted_text::escape_control_and_bidi(&crate::deck_list::hide_credentials(&raw))
}

/// The canonical fragments OpenSSH emits when a requested forward could not be
/// established. Issue #344: kept deliberately narrow. An ordinary
/// `ssh: connect to host x port 22: Connection refused` must NOT match — an
/// over-broad pattern that swallowed real unreachability would be strictly
/// worse than the misclassification this replaces.
///
/// The first three are TCP-shaped, because a TCP forward was the only kind this
/// tree made when they were written. **PRD #741 M5 makes the first Unix-socket
/// forward**, and OpenSSH reports that failure in words none of the three
/// contain: `unix_listener` bind failures read `unix_listener: cannot bind to
/// path /run/…/t.sock: Address already in use`, which does not contain the
/// substring `bind: address already in use`, and `ssh_init_forwarding` follows
/// them with `Could not request local forwarding.`. Without the last two
/// entries an `ssh -L` collision on a Unix socket classified as
/// `HostUnreachable` and sent the user to debug a network path that was never
/// broken — exactly the defect #344 exists to prevent, reappearing through the
/// hole the wording left.
///
/// Both additions stay inside #344's rule. Neither can appear in a transport
/// failure: `cannot bind to path` is emitted only by `unix_listener`, and
/// `could not request local forwarding` only when a `-L` listener could not be
/// set up. Pinned in both directions by
/// `map_probe_ssh_error_classifies_forward_failures` and
/// `widening_the_forward_markers_did_not_swallow_transport_failures`.
const FORWARD_FAILURE_MARKERS: &[&str] = &[
    "remote port forwarding failed for listen port",
    "bind: address already in use",
    "cannot listen to port",
    "cannot bind to path",
    "could not request local forwarding",
];

/// True when ssh's stderr names a forwarding failure rather than a transport
/// failure. Case-insensitive; see [`FORWARD_FAILURE_MARKERS`] for the scope.
pub fn is_forward_failure_detail(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    FORWARD_FAILURE_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

/// Translate an `SshError` from the version probe into the connect-side
/// error. Auth + host-key failures fold into `HostUnreachable` because the
/// recovery hint (check ssh config / known_hosts) is the same for the user.
///
/// Issue #344 (folded into PRD #345): a forward that could not bind is
/// checked FIRST, because ssh reports it with exit 255 exactly like a
/// transport failure and the old blanket `HostUnreachable` sent users to
/// debug a network path that was never broken. The forward markers are
/// narrow on purpose — the doctor, not this constructor, is what tells the
/// user *which* of the two indistinguishable causes applies.
fn map_probe_ssh_error(name: &str, err: SshError) -> RemoteConnectError {
    let detail = ssh_error_detail(&err);
    if is_forward_failure_detail(&detail) {
        return RemoteConnectError::ForwardFailed {
            name: name.to_string(),
            detail,
        };
    }
    RemoteConnectError::HostUnreachable {
        name: name.to_string(),
        detail,
    }
}

/// Build the `ssh -t` command that runs the deck TUI on the remote.
///
/// Shape: `ssh -t -o ConnectTimeout=N -p PORT [-i KEY] -- <user@host> env DOT_AGENT_DECK_VIA_DAEMON=1 <install_path>`.
///
/// Notes worth keeping in mind for future edits:
/// - `-t` forces a pty allocation. The remote TUI needs a real terminal to
///   render; without `-t` ratatui sees a pipe and bails.
/// - `BatchMode=yes` from `remote::SystemSshExecutor` is *intentionally
///   absent* here. Connect IS the user's interactive entry point; if ssh
///   needs to prompt for a passphrase or accept a host key, that prompt
///   should reach the user's terminal.
/// - The remote command is passed as a single argv entry. `env VAR=val cmd`
///   is portable on every remote shell we support; we don't need to reach
///   for ssh's `SendEnv` / `AcceptEnv` dance.
/// - The user@host argument goes through `arg(...)` (no shell), so even a
///   hostile host string can't shell-inject locally. Same defense as
///   `remote::SystemSshExecutor::build_command`.
/// - `target.jump` (the deck list's jump host) is ignored: connect routing
///   through a jump host is not supported yet (PRD #1487 uses it only for
///   `remote upgrade`).
/// - `keep_daemon` (PRD #1487) adds [`KEEP_DAEMON_ENV`]`=1`: the user chose to
///   keep the remote's current daemon when upgrading, so the remote TUI attaches
///   to it without asking about a restart a second time. Only ever set after a
///   successful install, so the remote binary always understands it.
pub fn build_connect_command(target: &SshTarget, install_path: &str, keep_daemon: bool) -> Command {
    build_connect_command_in(target, install_path, RemoteShell::Posix, keep_daemon)
}

/// [`build_connect_command`] with the remote command written for `shell`,
/// the host's shell (PRD #164). For `cmd.exe` the variables go in as
/// `set "NAME=1" && ` before the binary ([`connect_remote_command`]).
pub fn build_connect_command_in(
    target: &SshTarget,
    install_path: &str,
    shell: RemoteShell,
    keep_daemon: bool,
) -> Command {
    let mut cmd = Command::new("ssh");
    cmd.arg("-t");
    // ConnectTimeout caps only the pre-handshake phase. Once the session is up
    // ssh would otherwise keep it alive indefinitely with no liveness probing,
    // so a connection killed by laptop sleep is never noticed and the TUI
    // freezes on a dead socket. ServerAlive* (PRD #148) makes ssh probe the
    // peer over the encrypted channel (works through NAT/firewalls, unlike
    // TCPKeepAlive) and abort after ServerAliveCountMax consecutive unanswered
    // probes — so a dead connection is dropped within ~interval×count instead
    // of hanging forever. CountMax here is higher than the remote.rs probe
    // path's (=1) so a brief real network blip doesn't tear down a live
    // interactive session.
    cmd.arg("-o")
        .arg(format!("ConnectTimeout={}", probe_timeout_secs()));
    let keepalive_interval = format!("ServerAliveInterval={LIVE_KEEPALIVE_INTERVAL_SECS}");
    let keepalive_count = format!("ServerAliveCountMax={LIVE_KEEPALIVE_COUNT_MAX}");
    cmd.arg("-o").arg(&keepalive_interval);
    cmd.arg("-o").arg(&keepalive_count);
    cmd.arg("-p").arg(target.port.to_string());
    if let Some(key) = &target.key {
        cmd.arg("-i").arg(key);
    }
    cmd.arg("--");
    cmd.arg(target.user_host());
    cmd.arg(connect_remote_command(install_path, shell, keep_daemon));
    cmd
}

/// The remote command `connect` hands the terminal to: the deck's TUI with
/// [`VIA_DAEMON_ENV`] set, and [`KEEP_DAEMON_ENV`] too when `keep_daemon`.
pub fn connect_remote_command(install_path: &str, shell: RemoteShell, keep_daemon: bool) -> String {
    match shell {
        // `env VAR=value cmd` runs `cmd` with VAR set in its environment. We
        // hard-code the install_path expansion to the remote shell — `~` will
        // be expanded by the remote shell, which is what we want (and what the
        // install pipeline relies on).
        RemoteShell::Posix => {
            let keep = if keep_daemon {
                format!(" {KEEP_DAEMON_ENV}=1")
            } else {
                String::new()
            };
            format!("env {VIA_DAEMON_ENV}=1{keep} {install_path}")
        }
        RemoteShell::Cmd => {
            let mut env = vec![(VIA_DAEMON_ENV, "1")];
            if keep_daemon {
                env.push((KEEP_DAEMON_ENV, "1"));
            }
            crate::remote::cmd_line(&env, install_path, "")
        }
    }
}

/// Abstraction over actually spawning `ssh -t` and waiting on it. Tests use
/// a fake spawner to assert exit-code propagation and `last_connected`
/// bookkeeping without spawning a real ssh.
pub trait ConnectSpawner {
    /// Spawn the connect command, inherit stdio, and block until the child
    /// exits. Return ssh's exit code (or `1` if the child died of a signal).
    /// `keep_daemon` is [`build_connect_command`]'s.
    /// `shell` is the host's ([`build_connect_command_in`]).
    fn spawn(
        &self,
        target: &SshTarget,
        install_path: &str,
        shell: RemoteShell,
        keep_daemon: bool,
    ) -> Result<i32, std::io::Error>;
}

/// Production spawner: builds the ssh command via [`build_connect_command`]
/// and runs it inheriting stdin/stdout/stderr (Command::status does this by
/// default).
///
/// **What ssh itself prints in this session reaches the person's terminal
/// unfiltered**, the host it was given included, though the messages the deck
/// writes about the connect hide a token in it (PRD #2662 M9b recheck 2). The
/// session is the person's own and interactive (no
/// `BatchMode`): its standard error is where ssh asks for something, such as a
/// touch of a security key, and shows a server's banner, so it is not captured
/// and read first. The probes before it, whose ssh nobody answers, are
/// captured, and what the deck quotes from them is hidden.
pub struct SystemConnectSpawner;

impl SystemConnectSpawner {
    pub fn new() -> Self {
        Self
    }
}

impl Default for SystemConnectSpawner {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnectSpawner for SystemConnectSpawner {
    fn spawn(
        &self,
        target: &SshTarget,
        install_path: &str,
        shell: RemoteShell,
        keep_daemon: bool,
    ) -> Result<i32, std::io::Error> {
        let mut cmd = build_connect_command_in(target, install_path, shell, keep_daemon);
        let terminal = crate::platform::tty_state::TtyState::capture();
        // PRD #2828: Ctrl-Break ends ssh on Windows, and the terminal has to
        // be put back after that too.
        let _ctrl_break = crate::platform::tty_state::ignore_ctrl_break();
        let status = cmd.status()?;
        let mut stdout = std::io::stdout();
        let draws =
            stdout.is_terminal() && crate::platform::tty_state::make_stdout_read_escape_sequences();
        Ok(end_session(&status, draws.then_some(&mut stdout), || {
            terminal.restore()
        }))
    }
}

/// PRD #148: abstraction over the inter-attempt backoff sleep in the
/// reconnect loop. Production sleeps for real ([`SleepBackoff`]); unit tests
/// inject a recorder that returns immediately and counts invocations, so the
/// reconnect state machine can be exercised without real wall-clock delays.
/// Modeled on the [`ConnectSpawner`] / [`SshExecutor`] seams already used to
/// keep the connect path testable.
pub trait ReconnectBackoff {
    /// Sleep before the next reconnect attempt. `attempt` is the 1-based index
    /// of the reconnect about to be made (the production impl uses a fixed
    /// delay and ignores it; the parameter leaves room for an exponential
    /// policy later without another signature change).
    fn backoff(&self, attempt: usize);
}

/// Production backoff: sleeps [`RECONNECT_BACKOFF`] on the calling thread.
pub struct SleepBackoff;

impl SleepBackoff {
    pub fn new() -> Self {
        Self
    }
}

impl Default for SleepBackoff {
    fn default() -> Self {
        Self::new()
    }
}

impl ReconnectBackoff for SleepBackoff {
    fn backoff(&self, _attempt: usize) {
        std::thread::sleep(RECONNECT_BACKOFF);
    }
}

/// Upgrade a remote from the connect nudge's `y` path: install the laptop's
/// version and restart the remote daemon onto it, through
/// [`crate::daemon_upgrade::upgrade_daemon`] — the same function `remote
/// upgrade` and the desktop run (PRD #1487). Modeled on the [`ConnectSpawner`]
/// / [`ReconnectBackoff`] seams so unit tests inject a fake that records the
/// call and returns a scripted outcome.
///
/// The daemon applies its own live-agent policy: an idle daemon restarts
/// without a question, and when agents or orchestration roles would stop the
/// upgrader asks `decider` — on the terminal the nudge itself is using — before
/// anything is stopped. Whatever the outcome, connect goes ahead (D4: never
/// strand).
pub trait RemoteUpgrader {
    /// Upgrade remote `name` to `version` (the laptop's version).
    fn upgrade(&self, name: &str, version: &str, decider: &dyn RestartDecider) -> UpgradeOutcome;
}

/// Production upgrader: [`crate::daemon_upgrade::upgrade_daemon`] with an
/// [`crate::daemon_upgrade::SshInstaller`] and an
/// [`crate::remote_daemon::SshDaemonPort`] for the registry row, both on the
/// keepalive ssh executor (a release download can outlast the short probe
/// timeout, so a dead link is detected by keepalives instead of a wallclock
/// cap — PRD #161 FIX 3).
pub struct SystemRemoteUpgrader {
    remotes_path: PathBuf,
}

impl SystemRemoteUpgrader {
    pub fn new(remotes_path: PathBuf) -> Self {
        Self { remotes_path }
    }
}

impl RemoteUpgrader for SystemRemoteUpgrader {
    fn upgrade(&self, name: &str, version: &str, decider: &dyn RestartDecider) -> UpgradeOutcome {
        use crate::daemon_upgrade::{
            SshInstaller, UpgradePlan, UpgradeStage, upgrade_daemon, upgrade_ssh_executor,
        };
        let entry = match lookup_remote(name, &self.remotes_path) {
            Ok(entry) => entry,
            Err(e) => {
                return UpgradeOutcome::Failed {
                    stage: UpgradeStage::Installing,
                    reason: e.to_string(),
                    installed_version: None,
                    old_daemon_gone: false,
                    installed_binary: None,
                };
            }
        };
        let installer = SshInstaller::for_entry(
            &entry,
            self.remotes_path.clone(),
            Box::new(std::io::stdout()),
        );
        let port = crate::remote_daemon::SshDaemonPort::for_entry(upgrade_ssh_executor(), &entry);
        let plan = UpgradePlan {
            version: version.to_string(),
            successor: crate::daemon_protocol::RestartSuccessor::Installed,
        };
        upgrade_daemon(name, &plan, &installer, &port, decider, &mut |p| {
            print_upgrade_progress(name, &p, &mut std::io::stdout())
        })
    }
}

/// One line per upgrade stage, shared by `connect` and `remote upgrade`.
pub fn print_upgrade_progress(
    name: &str,
    progress: &crate::daemon_upgrade::UpgradeProgress,
    out: &mut dyn Write,
) {
    use crate::daemon_upgrade::UpgradeStage;
    let name = shown_field(name);
    let line = match progress.stage {
        UpgradeStage::Installing => format!("Installing the new build on '{name}'..."),
        UpgradeStage::Restarting => format!("Asking the daemon on '{name}' to restart..."),
        UpgradeStage::Verifying => format!("Waiting for the new daemon on '{name}' to answer..."),
    };
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// PRD #161 M1.2 (D3/D4), PRD #1487: the one-step, laptop-side, pre-handover
/// upgrade nudge.
///
/// Shown **only** when the laptop is strictly newer than the remote
/// ([`client_is_newer`]) *and* stdin is a TTY (`is_tty`); otherwise this is a
/// no-op and `connect` proceeds against the existing remote. The prompt
/// defaults to **No** — empty / `Enter` / EOF / anything that isn't an
/// explicit `y`/`yes`:
///
/// - `y`/`yes` → install and restart through `upgrader`, which may ask the
///   restart question on this same terminal, then print the outcome and
///   connect whatever it was (never strand — D4). A failed install says so and
///   connects to the **existing** version.
/// - `Enter` / `n` / EOF → connect as-is against the existing version.
///
/// `agent_count` (from the `daemon hello` probe's `running_agents`) is folded
/// into the prompt as "(N running agents)" when known.
///
/// Generic over `BufRead` / `Write` so tests inject fake I/O (same seam as
/// [`pick_deck`]). Returns the upgrade's outcome when one ran.
#[allow(clippy::too_many_arguments)]
fn maybe_nudge_upgrade<R: BufRead, W: Write>(
    upgrader: &dyn RemoteUpgrader,
    name: &str,
    remote_version: &str,
    local_version: &str,
    agent_count: Option<usize>,
    is_tty: bool,
    input: &mut R,
    output: &mut W,
) -> Result<Option<UpgradeOutcome>, RemoteConnectError> {
    // A build that does not know its version (issue #326) is neither older
    // nor newer than anything, so it is never nudged and never nudges: read
    // as the `0.1.0` it carries, a remote built that way would be offered an
    // upgrade on every connect. The remote's case is said once per connect,
    // so it reads as a version that cannot be resolved rather than as skew.
    if crate::version::is_unknown_version(local_version) {
        return Ok(None);
    }
    let shown_name = shown_field(name);
    if crate::version::is_unknown_version(remote_version) {
        if is_tty {
            let shown = crate::untrusted_text::display_line(
                remote_version,
                crate::untrusted_text::REMOTE_NAME_MAX_BYTES,
            );
            // The bare command installs this build's own version, which
            // `remote upgrade` refuses when it carries other build metadata,
            // so it is named only when it would work.
            let fix = if crate::remote::validate_version_string(local_version).is_ok() {
                format!(
                    "`dot-agent-deck remote upgrade {shown_name}` installs {local_version} there."
                )
            } else {
                format!(
                    "`dot-agent-deck remote upgrade {shown_name} --version <x.y.z>` installs a release there."
                )
            };
            writeln!(
                output,
                "Remote '{shown_name}' runs a dot-agent-deck build that does not know its own version ({shown}), so no upgrade is offered. {fix}"
            )?;
            output.flush()?;
        }
        return Ok(None);
    }
    // Newer-only: never suggest a downgrade or a same-version no-op.
    if !client_is_newer(local_version, remote_version) {
        return Ok(None);
    }
    // Non-TTY: no one to answer the prompt — connect as-is, no nudge.
    if !is_tty {
        return Ok(None);
    }

    let agents_note = match agent_count {
        Some(n) if n > 0 => format!(" ({n} running agents)"),
        _ => String::new(),
    };
    // Remote-reported: the display copy only (PRD #1487 audit A3).
    let remote_version = &crate::untrusted_text::display_line(
        remote_version,
        crate::untrusted_text::REMOTE_NAME_MAX_BYTES,
    );
    write!(
        output,
        "Remote '{shown_name}' runs {remote_version}; you have {local_version}{agents_note}. Upgrade and connect? [y/N] "
    )?;
    output.flush()?;

    let mut line = String::new();
    let n = input.read_line(&mut line)?;
    let answer = line.trim();
    // Default N: empty input / bare Enter / EOF / anything but an explicit yes.
    let yes = n != 0 && (answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes"));
    if !yes {
        return Ok(None);
    }

    // `y` → install and restart to the laptop's version, then connect whatever
    // the outcome (D4).
    let outcome = {
        let decider = TtyDecider::new(&mut *input, &mut *output);
        upgrader.upgrade(name, local_version, &decider)
    };
    let summary = outcome.summary(name);
    match &outcome {
        UpgradeOutcome::Failed {
            installed_version: None,
            ..
        } => writeln!(
            output,
            "warning: {summary}\nConnecting to the existing {remote_version} install instead."
        )?,
        UpgradeOutcome::Failed { .. } => writeln!(output, "warning: {summary}")?,
        _ => writeln!(output, "{summary}")?,
    }
    output.flush()?;
    Ok(Some(outcome))
}

/// The exit code of an ssh session that ended with `status`, with the local
/// terminal put back.
///
/// Whatever the status: a dropped connection and a killed ssh end the session
/// without the remote TUI's own teardown, and so does Ctrl-Break on Windows,
/// where ssh then exits 0 (PRD #2828). After a session that did run the
/// teardown this changes nothing.
fn end_session(
    status: &std::process::ExitStatus,
    out: Option<&mut impl Write>,
    restore_settings: impl FnOnce(),
) -> i32 {
    take_back_terminal(out, restore_settings);
    exit_code_from_status(status)
}

/// Put the local terminal back after a session that may have ended without the
/// remote TUI's own teardown: first the sequences, to `out` when it is a
/// terminal, then the settings. The old Windows console prints sequences as
/// text once its settings are back (PRD #2828).
fn take_back_terminal(out: Option<&mut impl Write>, restore_settings: impl FnOnce()) {
    if let Some(out) = out {
        restore_local_terminal(out);
    }
    restore_settings();
}

/// Undo the modes the remote TUI set on the local terminal, for a session that
/// ended without the TUI's own teardown: ssh lost its connection, or was
/// killed. Best effort; the line discipline is
/// [`crate::platform::tty_state::TtyState`]'s.
///
/// The modes are those `ui::TerminalModes` sets (mouse, bracketed paste, focus
/// reports), the cursor, and the alternate screen. Left on, focus reports type
/// `[I` and `[O` into the shell whenever the window gains or loses focus. The
/// keyboard-enhancement push is not popped: the deck pushes it on the
/// alternate screen, whose stack goes with it, and popping one that was never
/// pushed would take another program's.
///
/// Cursor saving comes first because leaving the alternate screen restores the
/// saved cursor, even when the TUI has left it already; the shell's cursor
/// would then jump back over what the remote printed after its teardown.
fn restore_local_terminal(out: &mut impl Write) {
    let _ = out.write_all(
        b"\x1b7\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1015l\x1b[?1006l\x1b[?2004l\x1b[?1004l\x1b[?1049l\x1b[?25h\x1b[0m",
    );
    let _ = out.flush();
}

/// Map a child `ExitStatus` to the conventional shell exit code.
///
/// - Normal exit: pass through `status.code()` verbatim, so a remote shell
///   that exits 17 makes the laptop process exit 17 (mirrors ssh's own
///   contract one level up).
/// - Killed by signal: encode as `128 + signal`. SIGINT (Ctrl-C) → 130,
///   SIGTERM → 143, SIGKILL → 137. This is what every Unix shell does and
///   what scripts checking `$?` already expect; mapping signal-exits to a
///   bare `1` (the M2.9 first cut) erased that information.
/// - Truly unknown (neither code nor signal): fall back to `1`. This branch
///   is unreachable on Unix in practice — `ExitStatus` is always one of the
///   two — but Rust's stdlib doesn't promise it, so we keep the fallback
///   rather than `unreachable!()`-ing.
fn exit_code_from_status(status: &std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return 128 + sig;
        }
    }
    1
}

/// What `dot-agent-deck connect` exits with for the code its ssh child
/// exited with ([`exit_code_from_status`]), decided by [`connect_exit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectExit {
    /// A code that fits a byte, through `ExitCode::from`.
    Byte(u8),
    /// The whole code, through `std::process::exit`: a Windows status such as
    /// `0xC000013A` (the session ended by Ctrl-C or a closed console) is
    /// passed on as it is, rather than cut to a byte or clamped to 0, which
    /// would report a session ended that way as a success.
    Whole(i32),
}

/// [`ConnectExit`] for `code` on a Windows client (`windows`) or not (PRD
/// #164 item 5). A code in `0..=255` is that byte on either. Off Windows ssh's
/// code is always in that range (a signal is mapped to 128 + its number), so
/// anything else falls back to 255, ssh's own failure code; on Windows a
/// process exits with 32 bits, and every one of them is kept.
pub fn connect_exit(code: i32, windows: bool) -> ConnectExit {
    match u8::try_from(code) {
        Ok(byte) => ConnectExit::Byte(byte),
        Err(_) if windows => ConnectExit::Whole(code),
        Err(_) => ConnectExit::Byte(255),
    }
}

/// Bump `last_connected` on the registry entry whose name matches `name`.
/// Returns the new timestamp on success; absent entry is a silent no-op
/// (the entry could have been removed concurrently — better to skip than to
/// crash the post-session bookkeeping).
fn touch_last_connected(name: &str, path: &Path) -> Result<Option<String>, RemoteConfigError> {
    let now = chrono::Utc::now().to_rfc3339();
    // One row against a fresh read (issue #1350), so a session that ran for
    // hours does not write back the registry it loaded when it started.
    let touched = crate::deck_list::update(path, crate::deck_list::DeckRef::Name(name), |entry| {
        entry.last_connected = Some(now.clone());
    })?;
    Ok(touched.map(|_| now))
}

/// PRD #148: classify a probe error as the "host not reachable *yet*" class
/// (transient) vs a genuine incompatibility (fatal). Every ssh-transport-level
/// probe failure folds into [`RemoteConnectError::HostUnreachable`] (see
/// `map_probe_ssh_error`), so that single variant captures the reachability
/// class. Everything else — binary missing, protocol/build mismatch, handshake
/// rejection, spawn/IO/registry failures — is a problem retrying can't fix, so
/// it stays fatal even on a reconnect and we never blindly retry into an
/// incompatible or absent remote.
fn is_reachability_error(err: &RemoteConnectError) -> bool {
    matches!(err, RemoteConnectError::HostUnreachable { .. })
}

/// PRD #148: which situation triggered a transport failure. This controls
/// ONLY the user-visible "we'll retry" line printed before the backoff — the
/// give-up message, terminal restore, and bounded-retry logic are identical
/// for both. Distinguishing them matters because the two read very differently
/// to a user (Greptile PR #152 finding 1): a dropped live session is "you were
/// connected and it broke", a still-unreachable reconnect probe is "the host
/// hasn't come back yet".
#[derive(Clone, Copy)]
enum TransportFailureKind {
    /// A live `ssh -t` session was up and then dropped (spawn returned 255).
    SessionDropped,
    /// A reconnect-attempt probe found the host still unreachable; no session
    /// ran this round.
    StillUnreachable,
}

/// PRD #148: the stderr line printed before backing off for another attempt.
/// Pure (no I/O) so it can be unit-tested directly without capturing process
/// stderr. `attempt` is the 1-based number of the attempt that just failed;
/// the message advertises `attempt + 1`, the one we're about to make.
fn retry_message(kind: TransportFailureKind, name: &str, attempt: usize) -> String {
    let name = shown_field(name);
    let next = attempt + 1;
    match kind {
        // Live session dropped — "connection lost" is accurate here.
        TransportFailureKind::SessionDropped => {
            format!(
                "connection to '{name}' lost — reconnecting… (attempt {next}/{MAX_CONNECT_ATTEMPTS})"
            )
        }
        // Host was already unreachable this round; "connection lost" would
        // mislead the user into thinking a fresh session dropped again.
        TransportFailureKind::StillUnreachable => {
            format!(
                "'{name}' not reachable yet — retrying… (attempt {next}/{MAX_CONNECT_ATTEMPTS})"
            )
        }
    }
}

/// PRD #148: the stderr line printed when the last attempt failed too.
fn give_up_message(name: &str) -> String {
    let name = shown_field(name);
    format!(
        "connection to '{name}' lost and could not be re-established after {MAX_CONNECT_ATTEMPTS} attempts — giving up."
    )
}

/// PRD #148: shared bounded-retry decision for a transport failure on attempt
/// `attempt` (1-based) — either a spawn that returned 255 ([`TransportFailureKind::SessionDropped`])
/// or a reconnect-time reachability probe failure
/// ([`TransportFailureKind::StillUnreachable`]). Returns `Some(exit_code)` when
/// the retry budget is exhausted (caller should `return Ok(code)`); returns
/// `None` after backing off (caller should `continue` to the next attempt).
///
/// On give-up it prints the "giving up" line to stderr, the same for both
/// kinds (only the per-attempt "we'll retry" line, via [`retry_message`],
/// differs by `kind`). Keeping this in one place is what guarantees a
/// still-unreachable host on a reconnect can't escape the loop without
/// counting against the budget and backing off. The local terminal is not
/// restored here: [`SystemConnectSpawner`] does that as the session ends, so
/// these lines are already on the user's own screen.
fn on_transport_failure(
    attempt: usize,
    name: &str,
    kind: TransportFailureKind,
    backoff: &dyn ReconnectBackoff,
) -> Option<i32> {
    if attempt >= MAX_CONNECT_ATTEMPTS {
        // Budget exhausted: the remote stayed unreachable across every attempt.
        eprintln!("{}", give_up_message(name));
        return Some(SSH_TRANSPORT_FAILURE_EXIT_CODE);
    }
    // Message goes to stderr, between the handed-over terminal sessions.
    eprintln!("{}", retry_message(kind, name, attempt));
    backoff.backoff(attempt);
    None
}

/// Issue #858: which blocking phase of a connect the progress indicator is
/// currently reporting. Both are ssh round-trips to the remote, and both can
/// take the whole probe budget on a cold link — which is what made the old
/// behaviour (silence, then a wall of red) hard to interpret.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ConnectPhase {
    /// Stage 1: `<install_path> --version` over ssh.
    BinaryProbe,
    /// Stage 1b: the `daemon hello` handshake over ssh.
    Handshake,
}

/// Issue #858: the text of the progress indicator for `phase`. Pure, like
/// [`retry_message`], so what the user reads can be asserted directly.
///
/// It names the phase rather than saying only "Connecting…", because the two
/// phases fail for different reasons and a user watching one stall for ten
/// seconds is the person best placed to know which.
fn progress_line(name: &str, phase: ConnectPhase) -> String {
    let name = shown_field(name);
    match phase {
        ConnectPhase::BinaryProbe => format!("Connecting to '{name}'… checking the remote deck"),
        ConnectPhase::Handshake => format!("Connecting to '{name}'… waiting for the handshake"),
    }
}

/// Issue #858: a single-line, in-place progress indicator for the blocking ssh
/// round-trips `connect` makes before it hands the terminal over.
///
/// Deliberately not animated and deliberately dependency-free: it writes the
/// line, and erases it with a carriage return and spaces. There is no redraw
/// thread and no ANSI, so there is nothing to race the `ssh -t` handoff and
/// nothing to leave behind on a terminal that does not speak escape sequences.
/// An animation was the least important part of the issue and is not worth a
/// timer fighting the handoff.
///
/// Two invariants:
///
/// - **It draws only when `enabled`.** `run_connect_default` sets that from
///   stdio being a terminal, so a piped or redirected `connect` gets exactly
///   the bytes it got before.
/// - **It is erased before anything else writes.** Every caller clears it as
///   soon as the round-trip returns — before the upgrade nudge prompts, before
///   a retry line reaches stderr, before an error is returned, and so before
///   the terminal is handed to `ssh -t`. Drawing only around the blocking call
///   is what makes that hold on every path rather than on the ones someone
///   remembered.
///
/// Write errors are swallowed. The indicator is cosmetic; a failing stdout is
/// not a reason to fail a connect that is otherwise fine.
///
/// The erase is exact for a line that fits the terminal, which the ~50-column
/// text does on any ordinary one. On a terminal narrow enough to wrap it, `\r`
/// returns to the start of the last visual row only, so a fragment of the
/// first row can survive — cosmetic, on a width where everything else `connect`
/// prints wraps too, and the honest price of not emitting escape sequences at a
/// terminal we are about to hand to somebody else.
struct ConnectProgress {
    enabled: bool,
    /// Characters currently on screen, so [`Self::clear`] erases exactly what
    /// it drew. Zero when nothing is drawn.
    drawn: usize,
}

impl ConnectProgress {
    fn new(enabled: bool) -> Self {
        Self { enabled, drawn: 0 }
    }

    /// Draw the indicator for `phase`, replacing whatever it drew before.
    fn show<W: Write>(&mut self, out: &mut W, name: &str, phase: ConnectPhase) {
        if !self.enabled {
            return;
        }
        self.clear(out);
        let line = progress_line(name, phase);
        let _ = write!(out, "\r{line}");
        let _ = out.flush();
        self.drawn = line.chars().count();
    }

    /// Erase the indicator and leave the cursor at column 0. A no-op when
    /// nothing is drawn, so callers can clear unconditionally.
    fn clear<W: Write>(&mut self, out: &mut W) {
        if self.drawn == 0 {
            return;
        }
        let _ = write!(out, "\r{:width$}\r", "", width = self.drawn);
        let _ = out.flush();
        self.drawn = 0;
    }
}

/// Issue #858: what the caller should do after a **reachability** probe
/// failure on attempt `attempt`. Three outcomes, because the give-up differs
/// by whether a session ever ran.
enum ProbeRetry {
    /// Backed off after printing the retry line; try the next attempt.
    Again,
    /// Budget exhausted after a live session had already been established:
    /// the local terminal is restored and the give-up line printed, so return
    /// this exit code.
    GaveUp(i32),
    /// Budget exhausted before any session ran. Nothing was "lost", so return
    /// the probe's own error verbatim.
    Fatal,
}

/// Issue #858: bounded-retry decision for a reachability probe failure,
/// covering the INITIAL connect as well as a reconnect.
///
/// `run_connect` already owned a retry budget, but a probe failure only
/// entered it on a reconnect — the first attempt was fatal, so a user whose
/// initial probe lost a race with a cold link had to retry by hand, and the
/// output carried no `not reachable yet — retrying…` line to say why. The
/// machinery to retry existed; it just did not cover attempt 1.
///
/// `session_established` is what separates the two give-ups, and it is a
/// user-visible difference rather than bookkeeping. After a live session
/// dropped, "connection to 'x' lost and could not be re-established" is
/// accurate and the process exits 255 like any transport failure. Before one
/// ever ran, that sentence would be a fiction: nothing was lost, and the
/// probe's own `Could not reach remote 'x': <detail>` — with its "check your
/// ssh config, the host is up, the network path is open" recovery hint — is
/// both true and the thing the user can act on. So an exhausted initial
/// connect keeps the error it always had; only the number of attempts behind
/// it changed.
///
/// Note what this does NOT widen: only [`is_reachability_error`] failures come
/// here. A missing binary, a rejected handshake, a protocol mismatch or a
/// forward that could not bind stays fatal on the first attempt, because
/// retrying a fatal classification would turn one fast, actionable error into
/// five slow ones.
///
/// That is narrower than "nothing hopeless is retried", and the difference is
/// worth stating rather than discovering. `map_probe_ssh_error` deliberately
/// folds an auth failure and a host-key rejection into `HostUnreachable` too —
/// the user's recourse is the same "check your ssh config" either way — so
/// those DO enter the budget, and a bad key now costs four extra fast ssh
/// round-trips and the backoff between them before the same message arrives.
/// That is the price of not splitting a classification the rest of `connect`
/// treats as one thing; it is bounded, it is the behaviour a reconnect has
/// always had, and `remote add` fails on the same condition long before
/// `connect` is ever reached. If it becomes the common case, the fix is a
/// finer classification in the mapper, not a special case here.
fn on_probe_unreachable(
    attempt: usize,
    name: &str,
    session_established: bool,
    backoff: &dyn ReconnectBackoff,
) -> ProbeRetry {
    if attempt >= MAX_CONNECT_ATTEMPTS && !session_established {
        return ProbeRetry::Fatal;
    }
    match on_transport_failure(
        attempt,
        name,
        TransportFailureKind::StillUnreachable,
        backoff,
    ) {
        Some(code) => ProbeRetry::GaveUp(code),
        None => ProbeRetry::Again,
    }
}

/// Orchestrate one connect: probe → spawn `ssh -t` → record `last_connected`,
/// with PRD #148 auto-reconnect wrapped around the probe/spawn step.
///
/// The whole probe + spawn + bookkeeping flow runs inside a loop keyed on
/// ssh's transport-failure exit code (255). ssh passes a clean remote exit
/// through verbatim (TUI quit → 0, Ctrl-C → 130, SIGTERM → 143, remote panic
/// → its own non-255 code) and reserves 255 for its own connection/auth
/// failures, so we reconnect *only* on a dropped transport — never on a user
/// quitting or a crashing remote TUI (which would just crash again):
///
/// - **exit 255** → print a "reconnecting…" line to stderr, back off
///   ([`ReconnectBackoff`], injectable so tests don't really sleep), and loop
///   to re-probe + re-spawn. The remote daemon is external and persistent
///   (#93) and the remote TUI restores its view from daemon state on startup
///   (#89), so a fresh `ssh -t` re-attaches to the *same* running agents.
/// - **any other code** → terminal; returned verbatim. ssh's exit code
///   propagates as the laptop process's exit code (a remote shell that exits
///   17 makes the laptop exit 17 — same contract one level up).
///
/// The re-probe each attempt doubles as the reachability gate: right after
/// sleep/wake the laptop's wifi/DHCP may not be back, so a probe
/// **reachability** failure ([`is_reachability_error`]) folds into the SAME
/// bounded-retry/backoff/give-up path a dropped session uses — otherwise a
/// still-down network would let the connect escape the loop without counting
/// against the budget or backing off. Since issue #858 that covers the
/// *initial* connect too, not only a reconnect: the first attempt used to be
/// fatal, which is why `connect` regularly failed once and worked when the user immediately ran it again. What an exhausted initial
/// connect returns is unchanged — the actionable "Could not reach…" error, not
/// a "connection lost" line about a session that never existed (see
/// [`on_probe_unreachable`]). Genuine incompatibilities (protocol mismatch,
/// missing binary) stay fatal on every attempt.
///
/// Reconnection is bounded by [`MAX_CONNECT_ATTEMPTS`]. When exhausted we
/// print a "giving up" line and return [`SSH_TRANSPORT_FAILURE_EXIT_CODE`] —
/// surfacing the transport failure as the process exit code rather than
/// looping forever.
///
/// `last_connected` is only updated on a genuine clean exit (status 0), never
/// on an intermediate 255 reconnect:
///
/// - User exits the TUI cleanly → laptop registry records the session.
/// - User Ctrl-C's the ssh, daemon dies, network drops mid-session, or we
///   exhaust reconnects → no bookkeeping update; the registry only ever shows
///   sessions that actually ran to completion.
#[allow(clippy::too_many_arguments)]
pub fn run_connect<R: BufRead, W: Write>(
    entry: &RemoteEntry,
    executor: &dyn SshExecutor,
    spawner: &dyn ConnectSpawner,
    backoff: &dyn ReconnectBackoff,
    upgrader: &dyn RemoteUpgrader,
    remotes_path: &Path,
    local_version: &str,
    install_path: &str,
    input: &mut R,
    output: &mut W,
    is_tty: bool,
) -> Result<i32, RemoteConnectError> {
    // PRD #1487 gave `SshTarget` the deck list's jump host, for `remote
    // upgrade`. Connect routing does not use it yet (`build_connect_command`
    // ignores it), so the probes are kept on the same direct route as the
    // session they precede.
    let mut target = entry.ssh_target();
    target.jump = None;
    let mut install_path = install_path.to_string();
    // PRD #164: every command line below is written for the host's shell.
    let shell = entry.remote_shell();

    // 1-based count of connect attempts made (initial connect + reconnects).
    // This is the retry budget: a transport failure on attempt N — a spawn
    // that returned 255, OR a reachability probe failure on ANY attempt
    // (issue #858; it used to be reconnects only) — gives up once N reaches
    // MAX_CONNECT_ATTEMPTS.
    let mut attempt = 0usize;
    // Whether the terminal was ever handed to a live `ssh -t` session. Decides
    // the give-up wording and exit code when the budget runs out, and gates the
    // one-shot upgrade nudge: a retried initial connect is still the initial
    // connect and should still nudge, while a reconnect after a drop must
    // re-attach without re-prompting.
    let mut session_established = false;
    // Issue #858: the two probes below are ssh round-trips that can each take
    // the whole probe budget, and used to run in silence. Drawn around the
    // blocking call and erased the moment it returns, so nothing has to
    // remember to tear it down before the `ssh -t` handoff, the nudge prompt
    // or an error.
    let mut progress = ConnectProgress::new(is_tty);
    // A transient SSH failure after discovery may retry the handshake. Keep
    // the verified candidate until the handshake succeeds and we record it.
    let mut discovered_binary = None;
    // PRD #1487: the user upgraded but kept the remote's running daemon, so the
    // remote TUI must attach to it without asking about a restart again. Kept
    // for reconnects too: the choice was about this daemon, not this session.
    let mut keep_daemon = false;
    loop {
        attempt += 1;

        // Stage 1: binary-version probe. PRD #161 M1.2 (D3): this no longer
        // compares laptop↔remote versions (the laptop is only ssh + a
        // terminal, so the comparison guarded nothing). It still catches an
        // unreachable host or a missing/foreign binary (the connect floor) and
        // returns the remote version for the newer-only nudge below. A
        // reachability failure — the normal "wifi/DHCP not back yet" state
        // after sleep/wake, and equally the cold-link case on a first connect —
        // folds into the same bounded-retry/backoff/give-up path a dropped
        // session uses, on every attempt since issue #858. Everything else
        // stays fatal immediately. See `on_probe_unreachable`.
        progress.show(output, &entry.name, ConnectPhase::BinaryProbe);
        let probed_version =
            probe_remote_version_in(executor, &target, &entry.name, &install_path, shell);
        progress.clear(output);
        let remote_version = match probed_version {
            Ok(v) => v,
            Err(RemoteConnectError::RemoteBinaryMissing { .. })
                if install_path == REMOTE_INSTALL_PATH && shell == RemoteShell::Posix =>
            {
                // Legacy registry entries have no recorded binary path. If
                // their ~/.local/bin copy has been removed, check for the
                // Homebrew formula before telling the user to reinstall.
                // Verify the discovered binary with the ordinary version and
                // handshake probes before handing it the terminal.
                let discovered = match crate::remote::discover_homebrew_binary(executor, &target) {
                    Ok(binary) => binary,
                    Err(e) => {
                        let e = map_probe_ssh_error(&entry.name, e);
                        if is_reachability_error(&e) {
                            match on_probe_unreachable(
                                attempt,
                                &entry.name,
                                session_established,
                                backoff,
                            ) {
                                ProbeRetry::Again => continue,
                                ProbeRetry::GaveUp(code) => return Ok(code),
                                ProbeRetry::Fatal => return Err(e),
                            }
                        }
                        return Err(e);
                    }
                };
                let Some(binary) = discovered else {
                    return Err(RemoteConnectError::RemoteBinaryMissing {
                        name: entry.name.clone(),
                        install_path,
                    });
                };
                install_path = binary.as_str().to_string();
                discovered_binary = Some(binary);
                progress.show(output, &entry.name, ConnectPhase::BinaryProbe);
                let version = probe_remote_version(executor, &target, &entry.name, &install_path);
                progress.clear(output);
                match version {
                    Ok(v) => v,
                    Err(e) if is_reachability_error(&e) => {
                        match on_probe_unreachable(
                            attempt,
                            &entry.name,
                            session_established,
                            backoff,
                        ) {
                            ProbeRetry::Again => continue,
                            ProbeRetry::GaveUp(code) => return Ok(code),
                            ProbeRetry::Fatal => return Err(e),
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
            Err(e) if is_reachability_error(&e) => {
                match on_probe_unreachable(attempt, &entry.name, session_established, backoff) {
                    ProbeRetry::Again => continue,
                    ProbeRetry::GaveUp(code) => return Ok(code),
                    ProbeRetry::Fatal => return Err(e),
                }
            }
            Err(e) => return Err(e),
        };

        // Stage 1b: `daemon hello` handshake — the structural floor ("remote
        // too old to handshake" stays; the build-id comparison went with the
        // laptop probe in PRD #161 M1.2, and the version comparison with issue
        // #491). It answers "does a deck binary actually run there", not "do we
        // agree on a version", and returns the remote's running-agent count
        // when the reply carries one so the nudge can state the restart cost.
        // Same reachability-vs-fatal split as the version probe: a transient
        // transport failure retries on any attempt (issue #858), but an
        // unanswerable handshake stays fatal so we never hand the terminal to a
        // remote whose install we could not confirm.
        progress.show(output, &entry.name, ConnectPhase::Handshake);
        let probed_protocol =
            probe_remote_protocol_in(executor, &target, &entry.name, &install_path, shell);
        progress.clear(output);
        let agent_count = match probed_protocol {
            Ok(count) => count,
            Err(e) if is_reachability_error(&e) => {
                match on_probe_unreachable(attempt, &entry.name, session_established, backoff) {
                    ProbeRetry::Again => continue,
                    ProbeRetry::GaveUp(code) => return Ok(code),
                    ProbeRetry::Fatal => return Err(e),
                }
            }
            Err(e) => return Err(e),
        };

        // Record a verified discovery for subsequent connects and `remote
        // doctor`. Do not clobber a concurrent move or upgrade of the row.
        if let Some(binary) = discovered_binary.take()
            && let Err(e) =
                crate::remote::record_homebrew_binary(remotes_path, entry, binary, &remote_version)
        {
            eprintln!(
                "warning: connected to '{}' but could not record its Homebrew binary: {e}",
                shown_field(&entry.name)
            );
        }

        // Stage 1c: one-step, pre-handover upgrade nudge (PRD #161 M1.2). Only
        // on the *initial* connect — a reconnect after a transport drop must
        // re-attach without re-prompting. Keyed on "no session has run yet"
        // rather than on `attempt == 1` since issue #858, because an initial
        // connect whose first probe was retried is still the initial connect
        // and would otherwise silently lose its nudge. Newer-only +
        // non-TTY-skip + default-N are decided inside `maybe_nudge_upgrade`; on
        // `y` it runs the binary-swap `remote upgrade` then returns so we
        // connect to the upgraded remote (a failed upgrade falls back to the
        // existing version).
        // PRD #164: `remote upgrade` cannot install onto a Windows host, so a
        // Windows row is not offered one.
        if !session_established && shell == RemoteShell::Posix {
            let outcome = maybe_nudge_upgrade(
                upgrader,
                &entry.name,
                &remote_version,
                local_version,
                agent_count,
                is_tty,
                input,
                output,
            )?;
            // Issue #1372: `remote upgrade` re-detects how the remote's deck
            // is installed and records the binary it found, which can differ
            // from the one this connect started with — an entry that recorded
            // no method, on a remote whose deck Homebrew installed. Connect to
            // the binary that was just upgraded, not to the one before it.
            if let Some(outcome) = &outcome {
                match outcome {
                    UpgradeOutcome::Failed {
                        installed_version: None,
                        ..
                    } => {}
                    // Issue #1604: a step after the install (the hooks, the
                    // deck list) failed, so the deck list may still name the
                    // binary from before — on a remote with a legacy
                    // ~/.local/bin copy beside the Homebrew install that was
                    // just upgraded, that is the old copy. Run the binary the
                    // install chose. Validated like a recorded one, since it
                    // reaches the remote shell unquoted.
                    UpgradeOutcome::Failed {
                        installed_binary: Some(binary),
                        ..
                    } if crate::remote::RemoteDeckBinary::try_from(binary.as_str()).is_ok() => {
                        install_path = binary.clone();
                    }
                    _ => {
                        if let Ok(updated) = lookup_remote(&entry.name, remotes_path) {
                            install_path = updated.remote_binary().to_string();
                        }
                    }
                }
                keep_daemon = matches!(
                    outcome,
                    UpgradeOutcome::InstalledNotRestarted {
                        reason: NotRestartedReason::KeptByUser { .. }
                            | NotRestartedReason::NoOneToAsk { .. },
                        ..
                    }
                );
            }
        }

        // Stage 2: hand the terminal over. This blocks until the user exits.
        let exit_code = spawner
            .spawn(&target, &install_path, shell, keep_daemon)
            .map_err(|source| RemoteConnectError::SpawnFailed {
                name: entry.name.clone(),
                source,
            })?;
        if !session_established {
            session_established = true;
            // Greptile P1 on PR #859: the probe retries that got this FIRST
            // session up and the reconnects PRD #148 promises after it drops
            // are two separate budgets, and `attempt` was carrying both. A
            // connect whose probe finally succeeded on attempt 5 dropped
            // straight into the exhausted branch and got ZERO reconnects —
            // the "up to four automatic reconnects after a transport drop"
            // spent on getting connected in the first place.
            //
            // Reset ONCE, at the boundary between the two, so the session that
            // just started is attempt 1 of the reconnect budget. It stays
            // bounded: the reset is gated on `!session_established`, so a
            // session that keeps flapping still gets `MAX_CONNECT_ATTEMPTS`
            // spawns in total rather than a fresh budget per reconnect. On the
            // ordinary path — probe succeeds first time — `attempt` is already
            // 1 and this changes nothing.
            attempt = 1;
        }

        // Stage 3: route on the exit code. Reconnect ONLY on ssh's
        // transport-failure code (255); any other code is terminal.
        if exit_code == SSH_TRANSPORT_FAILURE_EXIT_CODE {
            match on_transport_failure(
                attempt,
                &entry.name,
                TransportFailureKind::SessionDropped,
                backoff,
            ) {
                Some(code) => return Ok(code),
                None => continue,
            }
        }

        // Terminal exit (clean 0, Ctrl-C 130, SIGTERM 143, non-255 crash).
        // Bookkeeping only on a genuine clean exit — see doc comment.
        if exit_code == 0 {
            // Registry I/O failures here are reported but don't fail the
            // command — the user already finished their session, and a busted
            // registry shouldn't surface as a connect error after the fact.
            if let Err(e) = touch_last_connected(&entry.name, remotes_path) {
                eprintln!(
                    "warning: connect to '{}' succeeded but the registry update failed: {}",
                    shown_field(&entry.name),
                    e
                );
            }
        }

        return Ok(exit_code);
    }
}

/// Public entry point used by `main.rs`'s `run_connect` handler. Wires up
/// the production executor + spawner so the call site stays a one-liner;
/// tests construct their own `run_connect` calls with fakes.
pub fn run_connect_default(
    entry: &RemoteEntry,
    remotes_path: &Path,
    local_version: &str,
) -> Result<i32, RemoteConnectError> {
    use crate::remote::SystemSshExecutor;
    // Probe executor carries the wallclock cap; without this, a remote that
    // accepts the TCP connection but never produces stdout would pin
    // `connect` indefinitely (cmd.output() has no timeout of its own).
    let executor = SystemSshExecutor::with_wallclock_timeout(probe_timeout_secs());
    let spawner = SystemConnectSpawner::new();
    let backoff = SleepBackoff::new();
    // The upgrader runs the binary-swap `remote upgrade` with its OWN uncapped
    // executor (a release download can outlast the short probe timeout).
    let upgrader = SystemRemoteUpgrader::new(remotes_path.to_path_buf());
    // PRD #161 M1.2: the nudge reads from stdin / writes the prompt to stdout
    // and is skipped entirely when stdio is not a TTY. Issue #858 folded the
    // progress indicator behind the same flag and made it read BOTH ends:
    // every surface it gates writes to stdout and waits on a human, so a
    // prompt nobody can see is as useless as an indicator drawn into a
    // redirected file.
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let is_tty = stdin.is_terminal() && stdout.is_terminal();
    let mut input = stdin.lock();
    let mut output = stdout.lock();
    run_connect(
        entry,
        &executor,
        &spawner,
        &backoff,
        &upgrader,
        remotes_path,
        local_version,
        entry.remote_binary(),
        &mut input,
        &mut output,
        is_tty,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn args_of(cmd: &Command) -> Vec<String> {
        cmd.get_args()
            .map(OsStr::to_string_lossy)
            .map(|s| s.into_owned())
            .collect()
    }

    fn ssh_target(target: &str, port: u16) -> SshTarget {
        SshTarget::parse(target, port, None)
    }

    // -- ssh -t command construction --

    #[test]
    fn build_connect_command_has_t_flag_and_via_daemon_env() {
        let target = ssh_target("viktor@host.example.com", 22);
        let cmd = build_connect_command(&target, "~/.local/bin/dot-agent-deck", false);
        let args = args_of(&cmd);

        // -t must be present (remote TUI requires a pty); install_path is
        // passed verbatim and the env var is set on the remote shell.
        assert_eq!(args[0], "-t", "must request remote pty: {args:?}");
        // PRD #148: the live session carries ConnectTimeout *and* the
        // ServerAlive* keepalive pair so a sleep-killed connection is detected
        // and dropped instead of hanging forever. The keepalive count is the
        // tolerant value (3), distinct from the probe path's fail-fast 1.
        assert!(
            args.iter().any(|a| a.starts_with("ConnectTimeout=")),
            "must set ConnectTimeout: {args:?}"
        );
        assert!(
            args.iter()
                .any(|a| a == &format!("ServerAliveInterval={LIVE_KEEPALIVE_INTERVAL_SECS}")),
            "must set ServerAliveInterval={LIVE_KEEPALIVE_INTERVAL_SECS}: {args:?}"
        );
        assert!(
            args.iter()
                .any(|a| a == &format!("ServerAliveCountMax={LIVE_KEEPALIVE_COUNT_MAX}")),
            "must set ServerAliveCountMax={LIVE_KEEPALIVE_COUNT_MAX}: {args:?}"
        );
        assert!(
            args.iter()
                .any(|a| a == "DOT_AGENT_DECK_VIA_DAEMON=1"
                    || a.contains("DOT_AGENT_DECK_VIA_DAEMON=1")),
            "must set DOT_AGENT_DECK_VIA_DAEMON=1: {args:?}"
        );
        // `--` precedes the destination so a hostile-looking host string
        // can't be reinterpreted as a flag (same hygiene as
        // remote::SystemSshExecutor::build_command).
        let dash_dash_pos = args
            .iter()
            .position(|a| a == "--")
            .expect("-- must precede destination");
        // Destination is one argv entry — not double-quoted, not joined.
        assert_eq!(
            args[dash_dash_pos + 1],
            "viktor@host.example.com",
            "destination must be a single un-quoted argv entry: {args:?}"
        );
        // Remote command is the LAST argv entry and contains the install
        // path verbatim — the remote shell expands `~`.
        let remote_cmd = args.last().expect("remote command must be present");
        assert!(
            remote_cmd.contains("~/.local/bin/dot-agent-deck"),
            "remote command must use install_path verbatim: {remote_cmd}"
        );
        assert!(
            remote_cmd.starts_with("env DOT_AGENT_DECK_VIA_DAEMON=1 "),
            "remote command must lead with env var: {remote_cmd}"
        );
    }

    /// PRD #164: on a Windows host the session is a `cmd.exe` line: each
    /// variable as a `set "…" && ` prefix and the binary in quotes. The kept
    /// daemon rides the same way. Pinned here because lane 1 cannot reach the
    /// kept-daemon line: only the upgrade question on a terminal sets it.
    #[test]
    fn a_windows_session_is_a_cmd_line_with_set_prefixes() {
        let shim = r"C:\Users\deck\scoop\shims\dot-agent-deck.exe";
        assert_eq!(
            connect_remote_command(shim, RemoteShell::Cmd, false),
            format!(r#"set "DOT_AGENT_DECK_VIA_DAEMON=1" && "{shim}""#)
        );
        assert_eq!(
            connect_remote_command(shim, RemoteShell::Cmd, true),
            format!(
                r#"set "DOT_AGENT_DECK_VIA_DAEMON=1" && set "DOT_AGENT_DECK_KEEP_DAEMON=1" && "{shim}""#
            )
        );
        let default = crate::remote::WINDOWS_DEFAULT_BINARY;
        assert_eq!(
            connect_remote_command(default, RemoteShell::Cmd, false),
            r#"set "DOT_AGENT_DECK_VIA_DAEMON=1" && "%USERPROFILE%\scoop\shims\dot-agent-deck.exe""#
        );
        let args = args_of(&build_connect_command_in(
            &ssh_target("h", 22),
            shim,
            RemoteShell::Cmd,
            false,
        ));
        assert_eq!(args.first().map(String::as_str), Some("-t"));
        assert_eq!(
            args.last().unwrap(),
            &connect_remote_command(shim, RemoteShell::Cmd, false)
        );
        // The POSIX line is unchanged by the shell parameter.
        assert_eq!(
            connect_remote_command(REMOTE_INSTALL_PATH, RemoteShell::Posix, false),
            format!("env DOT_AGENT_DECK_VIA_DAEMON=1 {REMOTE_INSTALL_PATH}")
        );
    }

    /// PRD #1487: a kept daemon is passed to the remote TUI as
    /// `DOT_AGENT_DECK_KEEP_DAEMON=1`, inside the same `env` prefix.
    #[test]
    fn build_connect_command_carries_keep_daemon_only_when_asked() {
        let target = ssh_target("h", 22);
        let kept = build_connect_command(&target, REMOTE_INSTALL_PATH, true);
        assert_eq!(
            args_of(&kept).last().unwrap(),
            &format!(
                "env DOT_AGENT_DECK_VIA_DAEMON=1 DOT_AGENT_DECK_KEEP_DAEMON=1 {REMOTE_INSTALL_PATH}"
            )
        );
        let plain = build_connect_command(&target, REMOTE_INSTALL_PATH, false);
        assert!(!args_of(&plain).last().unwrap().contains("KEEP_DAEMON"));
    }

    #[test]
    fn build_connect_command_passes_port_and_key() {
        let target = SshTarget {
            host: "host".to_string(),
            user: Some("u".to_string()),
            port: 2222,
            key: Some(std::path::PathBuf::from("/tmp/key id_rsa")),
            jump: None,
        };
        let cmd = build_connect_command(&target, "~/.local/bin/dot-agent-deck", false);
        let args = args_of(&cmd);
        // -p PORT must appear (custom port survives the round-trip).
        let p_pos = args.iter().position(|a| a == "-p").expect("missing -p");
        assert_eq!(args[p_pos + 1], "2222");
        // -i KEY argument preserved as a single argv entry, including spaces.
        let i_pos = args.iter().position(|a| a == "-i").expect("missing -i");
        assert_eq!(args[i_pos + 1], "/tmp/key id_rsa");
    }

    #[test]
    fn build_connect_command_omits_key_when_none() {
        let target = ssh_target("h", 22);
        let cmd = build_connect_command(&target, REMOTE_INSTALL_PATH, false);
        let args = args_of(&cmd);
        assert!(
            !args.iter().any(|a| a == "-i"),
            "no -i when key is None: {args:?}"
        );
    }

    // ----- parse_version_output edge cases -----

    #[test]
    fn parse_version_output_accepts_canonical_and_v_prefixed() {
        // Both shapes the install pipeline produces are accepted; the parser
        // returns the version token verbatim (callers compare strings).
        assert_eq!(
            parse_version_output("dot-agent-deck 0.24.5\n"),
            Some("0.24.5".to_string())
        );
        assert_eq!(
            parse_version_output("dot-agent-deck v0.24.5-rc.1\n"),
            Some("v0.24.5-rc.1".to_string())
        );
    }

    #[test]
    fn parse_version_output_rejects_wrong_program_name() {
        // A binary named something else at the install path must NOT be
        // mistaken for dot-agent-deck — even if it prints a sensible version
        // line. The probe upgrades this to RemoteBinaryMissing because
        // `remote upgrade` is the right recovery path.
        assert_eq!(parse_version_output("nano 7.0\n"), None);
        assert_eq!(parse_version_output("ssh OpenSSH_9.0\n"), None);
    }

    #[test]
    fn parse_version_output_rejects_garbage_and_empty() {
        // Stub script / missing program / unparseable output all collapse to
        // None; the probe layer turns this into RemoteBinaryMissing.
        assert_eq!(parse_version_output(""), None);
        assert_eq!(parse_version_output("\n\n"), None);
        assert_eq!(parse_version_output("hello world"), None);
        // Right program name but version doesn't start with a digit.
        assert_eq!(parse_version_output("dot-agent-deck unknown"), None);
        // Right program name but version has no `.` separator (a build that
        // accidentally printed a single integer is unlikely to be ours).
        assert_eq!(parse_version_output("dot-agent-deck 9"), None);
    }

    /// Scenario: Map each canonical ssh forward-failure message — TCP and Unix
    /// socket alike — to the dedicated error instead of misreporting the host as
    /// unreachable.
    #[test]
    fn map_probe_ssh_error_classifies_forward_failures() {
        let cases = [
            "remote port forwarding failed for listen port 1080",
            "bind: Address already in use",
            "cannot listen to port",
            // PRD #741 M5: the two Unix-socket shapes, verbatim as OpenSSH
            // writes them. Neither contains any of the three above, which is
            // why a `ssh -L <unix>:<unix>` collision used to be reported as an
            // unreachable host.
            "unix_listener: cannot bind to path /run/user/1000/dot-agent-deck/tunnels/t.sock: \
             Address already in use",
            "Could not request local forwarding.",
        ];

        for detail in cases {
            let error = map_probe_ssh_error(
                "prod",
                SshError::Other {
                    target: "ops@prod.example.com".to_string(),
                    detail: detail.to_string(),
                },
            );
            assert!(
                matches!(
                    error,
                    RemoteConnectError::ForwardFailed {
                        ref name,
                        detail: ref mapped_detail,
                    } if name == "prod" && mapped_detail == detail
                ),
                "forward stderr must map to ForwardFailed: {detail:?}; got {error:?}"
            );
        }
    }

    /// Scenario: The messages a *transport* failure produces must still be
    /// HostUnreachable after PRD #741 M5 widened the forward markers — an
    /// over-broad pattern that swallowed real unreachability would be strictly
    /// worse than the misclassification the markers exist to prevent.
    #[test]
    fn widening_the_forward_markers_did_not_swallow_transport_failures() {
        for detail in [
            "ssh: connect to host build-box port 22: Connection refused",
            "ssh: connect to host build-box port 22: Network is unreachable",
            "ssh: Could not resolve hostname build-box: Name or service not known",
            "build-box: Permission denied (publickey).",
            "Host key verification failed.",
            "bind [::1]:8080: Cannot assign requested address",
        ] {
            assert!(
                !is_forward_failure_detail(detail),
                "must not read as a forward failure: {detail:?}"
            );
        }
    }

    /// Scenario: Feed an ordinary refused TCP connection through the same
    /// mapper and retain the existing HostUnreachable classification.
    #[test]
    fn map_probe_ssh_error_keeps_unreachable_host_classification() {
        let detail = "ssh: connect to host x port 22: Connection refused";
        let error = map_probe_ssh_error(
            "prod",
            SshError::ConnectionRefused {
                host: "x".to_string(),
                port: 22,
                detail: detail.to_string(),
            },
        );

        assert!(
            matches!(
                error,
                RemoteConnectError::HostUnreachable {
                    ref name,
                    detail: ref mapped_detail,
                } if name == "prod" && mapped_detail == detail
            ),
            "ordinary connection refusal must stay HostUnreachable: {error:?}"
        );
    }

    /// Scenario: Render an ambiguous forward failure with its listen port and
    /// both honest possible causes, then point at `remote doctor` to distinguish them.
    #[test]
    fn forward_failed_message_names_ambiguous_causes_and_doctor() {
        let message = RemoteConnectError::ForwardFailed {
            name: "prod".to_string(),
            detail: "remote port forwarding failed for listen port 1080".to_string(),
        }
        .to_string();
        let lower = message.to_ascii_lowercase();

        assert!(message.contains("prod"));
        assert!(message.contains("1080"));
        assert!(lower.contains("already") && lower.contains("bound"));
        assert!(lower.contains("allowtcpforwarding"));
        assert!(lower.contains("may") && lower.contains(" or "));
        assert!(message.contains("remote doctor prod"));
    }

    /// What a deck TUI switches on is all off again after
    /// [`restore_local_terminal`], and a cursor already back on the shell's
    /// screen stays where it is.
    #[test]
    fn restoring_the_terminal_undoes_what_the_remote_tui_set() {
        let mut out = Vec::new();
        restore_local_terminal(&mut out);
        let mut terminal = crate::vt_grid::parser(24, 80, 0);
        terminal.process(b"$ connect\r\n\x1b[?1049h\x1b[?25l\x1b[?1003h\x1b[?1006h\x1b[?2004h");
        terminal.process(&out);
        let screen = terminal.screen();
        assert!(!screen.alternate_screen());
        assert!(!screen.hide_cursor());
        assert!(!screen.bracketed_paste());
        assert!(screen.contents().contains("$ connect"));
        let written = String::from_utf8(out.clone()).unwrap();
        for mode in ["1000", "1002", "1003", "1004", "1006", "1015"] {
            assert!(written.contains(&format!("\x1b[?{mode}l")), "{written:?}");
        }

        // After a teardown the TUI did itself, the text it printed next is
        // not overwritten.
        let mut terminal = crate::vt_grid::parser(24, 80, 0);
        terminal.process(b"$ connect\r\n\x1b[?1049hTUI\x1b[?1049lerror: no daemon\r\n");
        terminal.process(&out);
        terminal.process(b"$ ");
        let contents = terminal.screen().contents();
        assert!(contents.contains("error: no daemon\n$"), "{contents:?}");
    }

    /// PRD #2828: the old Windows console draws escape sequences only while
    /// the settings ssh left are in force.
    #[test]
    fn the_terminal_is_cleaned_up_before_its_settings_are_put_back() {
        let out = std::cell::RefCell::new(Vec::new());
        struct Screen<'a>(&'a std::cell::RefCell<Vec<u8>>);
        impl Write for Screen<'_> {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.borrow_mut().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut written_before = None;
        take_back_terminal(Some(&mut Screen(&out)), || {
            written_before = Some(out.borrow().len());
        });
        assert!(written_before.unwrap() > 0);
        assert_eq!(written_before, Some(out.borrow().len()));

        let mut restored = false;
        take_back_terminal(None::<&mut Vec<u8>>, || restored = true);
        assert!(
            restored,
            "the settings come back without a terminal to draw on"
        );
    }

    /// PRD #2828: Windows' ssh exits 0 when Ctrl-Break ends it, so a good exit
    /// code does not show that the remote TUI put the terminal back.
    #[test]
    fn the_terminal_is_cleaned_up_whatever_ssh_exits_with() {
        #[cfg(unix)]
        use std::os::unix::process::ExitStatusExt;
        #[cfg(windows)]
        use std::os::windows::process::ExitStatusExt;

        for code in [0, 1, 255] {
            #[cfg(unix)]
            let status = std::process::ExitStatus::from_raw(code << 8);
            #[cfg(windows)]
            let status = std::process::ExitStatus::from_raw(code as u32);
            let mut out = Vec::new();
            let mut restored = false;
            let answer = end_session(&status, Some(&mut out), || restored = true);
            assert_eq!(answer, code);
            assert!(restored, "exit code {code}");

            let mut terminal = crate::vt_grid::parser(24, 80, 0);
            terminal.process(b"$ connect\r\n\x1b[?1049h\x1b[?25lremote picture");
            terminal.process(&out);
            let contents = terminal.screen().contents();
            assert!(contents.contains("$ connect"), "{code}: {contents:?}");
            assert!(!contents.contains("remote picture"), "{code}: {contents:?}");
        }
    }

    /// A deck command the host's shell could not run, or that failed there, is
    /// about the deck and not about the connection: `cmd.exe`'s two answers
    /// read as a missing deck, anything else as a deck that failed, and
    /// neither is the unreachable host `connect` would keep retrying.
    #[test]
    fn a_failed_version_command_does_not_read_as_an_unreachable_host() {
        struct Answers(i32, &'static str);
        impl SshExecutor for Answers {
            fn run(&self, _: &SshTarget, _: &str) -> Result<SshOutput, SshError> {
                Ok(SshOutput {
                    status: self.0,
                    stdout: String::new(),
                    stderr: self.1.to_string(),
                })
            }
        }
        let probe = |shell, path, status, stderr| {
            let error = probe_remote_version_in(
                &Answers(status, stderr),
                &ssh_target("h", 22),
                "prod",
                path,
                shell,
            )
            .unwrap_err();
            assert!(!is_reachability_error(&error), "{error:?}");
            error
        };
        let shim = r"C:\Users\deck\scoop\shims\dot-agent-deck.exe";
        for stderr in [
            "'\"C:\\Users\\deck\\x.exe\"' is not recognized as an internal or external command,\r\noperable program or batch file.\r\n",
            "The system cannot find the path specified.\r\n",
        ] {
            let error = probe(RemoteShell::Cmd, shim, 1, stderr);
            assert!(
                matches!(error, RemoteConnectError::RemoteBinaryMissing { .. }),
                "{error:?}"
            );
            let text = error.to_string();
            assert!(
                text.contains("Scoop") && !text.contains("remote upgrade"),
                "{text}"
            );
        }
        let error = probe(
            RemoteShell::Posix,
            REMOTE_INSTALL_PATH,
            126,
            "cannot execute binary file: Exec format error",
        );
        assert!(
            matches!(error, RemoteConnectError::RemoteBinaryFailed { .. }),
            "{error:?}"
        );
        let text = error.to_string();
        assert!(
            text.contains("is reachable")
                && text.contains("Exec format error")
                && text.contains("remote upgrade prod"),
            "{text}"
        );
    }

    // ----- signal exit-code mapping -----

    #[cfg(unix)]
    #[test]
    fn exit_code_from_status_passes_through_normal_exit() {
        // A plain `exit 17` from the remote should round-trip verbatim,
        // mirroring ssh's own contract one level up.
        use std::os::unix::process::ExitStatusExt;
        let status = std::process::ExitStatus::from_raw(17 << 8);
        assert_eq!(exit_code_from_status(&status), 17);
    }

    #[cfg(unix)]
    #[test]
    fn exit_code_from_status_maps_signal_to_128_plus_signal() {
        // `from_raw` packs signals into the low 7 bits of the status word,
        // matching how the kernel reports them. SIGINT(2) → 130, SIGTERM(15)
        // → 143, SIGKILL(9) → 137 — the conventional shell encoding that
        // every `$?` consumer already understands.
        use std::os::unix::process::ExitStatusExt;
        let sigint = std::process::ExitStatus::from_raw(2);
        assert_eq!(exit_code_from_status(&sigint), 130);
        let sigterm = std::process::ExitStatus::from_raw(15);
        assert_eq!(exit_code_from_status(&sigterm), 143);
        let sigkill = std::process::ExitStatus::from_raw(9);
        assert_eq!(exit_code_from_status(&sigkill), 137);
    }

    /// PRD #164 item 5 (gap 5): on a Windows client ssh's exit code passes
    /// through whole, a 32-bit status included.
    #[cfg(windows)]
    #[test]
    fn exit_code_from_status_passes_a_windows_status_through_whole() {
        use std::os::windows::process::ExitStatusExt;
        let status = std::process::ExitStatus::from_raw(17);
        assert_eq!(exit_code_from_status(&status), 17);
        let ctrl_c = std::process::ExitStatus::from_raw(0xC000_013A);
        assert_eq!(exit_code_from_status(&ctrl_c), 0xC000_013A_u32 as i32);
        assert_eq!(exit_code_from_status(&ctrl_c), -1_073_741_510);
    }

    /// PRD #164 item 5 (gap 5): what `connect` exits with. A byte stays a
    /// byte on both; a Windows status such as `0xC000013A` is kept whole on a
    /// Windows client, never cut to a byte or clamped to 0 (a success); off
    /// Windows, where ssh's code is always a byte, anything else is 255.
    #[test]
    fn connect_exits_with_a_windows_status_whole() {
        let ctrl_c = 0xC000_013A_u32 as i32;
        for windows in [false, true] {
            assert_eq!(connect_exit(0, windows), ConnectExit::Byte(0));
            assert_eq!(connect_exit(17, windows), ConnectExit::Byte(17));
            assert_eq!(connect_exit(255, windows), ConnectExit::Byte(255));
        }
        assert_eq!(connect_exit(ctrl_c, true), ConnectExit::Whole(ctrl_c));
        assert_eq!(connect_exit(256, true), ConnectExit::Whole(256));
        assert_eq!(connect_exit(ctrl_c, false), ConnectExit::Byte(255));
        assert_eq!(connect_exit(-1, false), ConnectExit::Byte(255));
    }

    // ----- PRD #148: auto-reconnect state machine -----

    use crate::daemon_protocol::PROTOCOL_VERSION;
    use crate::remote::SshOutput;
    use std::cell::Cell;

    /// Scenario: Connect to a legacy remote entry after its old ~/.local/bin copy has been removed, leaving only its Homebrew install. The command should hand the terminal to the Homebrew binary without asking the user to reinstall or upgrade; a working local-bin install should still use its recorded path.
    #[test]
    fn connect_recovers_legacy_entry_with_homebrew_only_install() {
        struct LegacyInstallExecutor {
            commands: std::cell::RefCell<Vec<String>>,
            missing_local_bin: bool,
            fail_homebrew_version_once: Cell<bool>,
            fail_handshake_once: Cell<bool>,
            concurrent_upgrade: Option<PathBuf>,
        }
        impl SshExecutor for LegacyInstallExecutor {
            fn run(&self, target: &SshTarget, command: &str) -> Result<SshOutput, SshError> {
                self.commands.borrow_mut().push(command.to_string());
                if command == format!("{REMOTE_INSTALL_PATH} --version") && self.missing_local_bin {
                    return Ok(SshOutput {
                        status: 127,
                        stdout: String::new(),
                        stderr: "not found".to_string(),
                    });
                }
                if command.contains("local-bin=") && command.contains("homebrew=") {
                    return Ok(SshOutput {
                        status: 0,
                        stdout: "local-bin=\nhomebrew=/opt/homebrew\n".to_string(),
                        stderr: String::new(),
                    });
                }
                if command.ends_with("--version") {
                    if command.starts_with("/opt/homebrew/")
                        && self.fail_homebrew_version_once.replace(false)
                    {
                        return Err(SshError::ConnectionRefused {
                            host: target.host.clone(),
                            port: target.port,
                            detail: "transient network drop".to_string(),
                        });
                    }
                    return Ok(SshOutput {
                        status: 0,
                        stdout: "dot-agent-deck 9.9.9\n".to_string(),
                        stderr: String::new(),
                    });
                }
                if command.ends_with("daemon hello") {
                    if self.fail_handshake_once.replace(false) {
                        return Err(SshError::ConnectionRefused {
                            host: target.host.clone(),
                            port: target.port,
                            detail: "transient network drop".to_string(),
                        });
                    }
                    if let Some(path) = &self.concurrent_upgrade {
                        crate::deck_list::update(
                            path,
                            crate::deck_list::DeckRef::Name("mac-studio"),
                            |row| row.install = Some(crate::remote::INSTALL_LOCAL_BIN.to_string()),
                        )
                        .unwrap();
                    }
                    return Ok(SshOutput {
                        status: 0,
                        stdout: hello_body(Some(PROTOCOL_VERSION)),
                        stderr: String::new(),
                    });
                }
                panic!("unexpected remote command: {command}");
            }
        }

        let entry = test_entry("mac-studio");
        for (missing_local_bin, fail_version, fail_hello, expected_path) in [
            (true, false, false, "/opt/homebrew/bin/dot-agent-deck"),
            (true, true, false, "/opt/homebrew/bin/dot-agent-deck"),
            (true, false, true, "/opt/homebrew/bin/dot-agent-deck"),
            (false, false, false, REMOTE_INSTALL_PATH),
        ] {
            let (_dir, path) = registry_with(&entry);
            let executor = LegacyInstallExecutor {
                commands: Default::default(),
                missing_local_bin,
                fail_homebrew_version_once: Cell::new(fail_version),
                fail_handshake_once: Cell::new(fail_hello),
                concurrent_upgrade: None,
            };
            let spawner = ScriptedSpawner::new(vec![0]);
            let backoff = RecordingBackoff::new();
            let code = run_connect_no_nudge(&entry, &executor, &spawner, &backoff, &path)
                .expect("a working remote install should connect");
            assert_eq!(code, 0);
            assert_eq!(backoff.count(), usize::from(fail_version || fail_hello));
            assert_eq!(*spawner.install_paths.borrow(), vec![expected_path]);
            let recorded = lookup_remote(&entry.name, &path).unwrap();
            assert_eq!(
                recorded.remote_binary(),
                expected_path,
                "the discovered path should be available to future connections"
            );
            assert_eq!(
                executor
                    .commands
                    .borrow()
                    .iter()
                    .filter(|cmd| cmd.contains("local-bin=") && cmd.contains("homebrew="))
                    .count(),
                usize::from(missing_local_bin),
                "only a missing legacy path should trigger install discovery"
            );
        }

        // A concurrent upgrade that records a local-bin install must not be
        // overwritten by our discovery, even though its binary field is None.
        let (_dir, path) = registry_with(&entry);
        let executor = LegacyInstallExecutor {
            commands: Default::default(),
            missing_local_bin: true,
            fail_homebrew_version_once: Cell::new(false),
            fail_handshake_once: Cell::new(false),
            concurrent_upgrade: Some(path.clone()),
        };
        let spawner = ScriptedSpawner::new(vec![0]);
        run_connect_no_nudge(&entry, &executor, &spawner, &RecordingBackoff::new(), &path).unwrap();
        let recorded = lookup_remote(&entry.name, &path).unwrap();
        assert_eq!(
            recorded.install.as_deref(),
            Some(crate::remote::INSTALL_LOCAL_BIN)
        );
        assert_eq!(recorded.binary, None);
    }

    const TEST_LOCAL_VERSION: &str = "9.9.9";

    /// Fake executor whose probes always succeed: `--version` echoes the
    /// laptop version and `daemon hello` returns a matching protocol/build
    /// handshake. Counts invocations so a test can confirm the *full* probe
    /// (version + protocol) re-runs on every reconnect attempt.
    struct ProbeOkExecutor {
        local_version: String,
        runs: Cell<usize>,
    }

    impl ProbeOkExecutor {
        fn new(local_version: &str) -> Self {
            Self {
                local_version: local_version.to_string(),
                runs: Cell::new(0),
            }
        }
        fn run_count(&self) -> usize {
            self.runs.get()
        }
    }

    impl SshExecutor for ProbeOkExecutor {
        fn run(&self, _target: &SshTarget, command: &str) -> Result<SshOutput, SshError> {
            self.runs.set(self.runs.get() + 1);
            if command.contains("daemon hello") {
                // `hello()` carries a `server_version`, which since issue
                // #491 is all `probe_remote_protocol` asks of the reply — its
                // presence, not its value. Using the in-process constant keeps
                // this fixture reading as "an ordinary matched remote".
                let body = serde_json::to_string(&AttachResponse::hello(PROTOCOL_VERSION))
                    .expect("serialize hello");
                Ok(SshOutput {
                    status: 0,
                    stdout: body,
                    stderr: String::new(),
                })
            } else if command.contains("--version") {
                Ok(SshOutput {
                    status: 0,
                    stdout: format!("dot-agent-deck {}\n", self.local_version),
                    stderr: String::new(),
                })
            } else {
                panic!("unexpected probe command: {command}");
            }
        }
    }

    /// Fake executor whose `--version` probe outcome is **scripted per call**:
    /// `true` = reachable (a normal version line), `false` = an ssh transport
    /// error, which `probe_remote_version` folds into
    /// [`RemoteConnectError::HostUnreachable`] — the canonical "host not
    /// reachable yet" state. Past the end of the script the last entry repeats,
    /// so `vec![true, false]` is "reachable once, then never again".
    ///
    /// One fake covers both configurations of the same behaviour: a
    /// reachability failure on a RECONNECT (`[true, false]`, the PRD #148
    /// case) and one on the INITIAL connect (`[false, …]`, issue #858). They
    /// differ only in when the failure lands, so they share a fixture rather
    /// than a near-duplicate of it.
    ///
    /// `daemon hello` always succeeds; on an unreachable round the `--version`
    /// probe fails first and short-circuits before the handshake runs.
    struct ScriptedProbeExecutor {
        local_version: String,
        reachable: Vec<bool>,
        version_calls: Cell<usize>,
    }

    impl ScriptedProbeExecutor {
        fn new(local_version: &str, reachable: Vec<bool>) -> Self {
            assert!(!reachable.is_empty(), "script needs at least one outcome");
            Self {
                local_version: local_version.to_string(),
                reachable,
                version_calls: Cell::new(0),
            }
        }

        fn version_calls(&self) -> usize {
            self.version_calls.get()
        }
    }

    impl SshExecutor for ScriptedProbeExecutor {
        fn run(&self, target: &SshTarget, command: &str) -> Result<SshOutput, SshError> {
            if command.contains("daemon hello") {
                let body = serde_json::to_string(&AttachResponse::hello(PROTOCOL_VERSION))
                    .expect("serialize hello");
                return Ok(SshOutput {
                    status: 0,
                    stdout: body,
                    stderr: String::new(),
                });
            }
            if command.contains("--version") {
                let n = self.version_calls.get();
                self.version_calls.set(n + 1);
                let reachable = self
                    .reachable
                    .get(n)
                    .copied()
                    .unwrap_or_else(|| *self.reachable.last().expect("non-empty"));
                if reachable {
                    return Ok(SshOutput {
                        status: 0,
                        stdout: format!("dot-agent-deck {}\n", self.local_version),
                        stderr: String::new(),
                    });
                }
                // An ssh transport error maps to HostUnreachable in
                // probe_remote_version.
                return Err(SshError::ConnectionRefused {
                    host: target.host.clone(),
                    port: target.port,
                    detail: "connection refused".to_string(),
                });
            }
            panic!("unexpected probe command: {command}");
        }
    }

    /// Fake spawner returning a scripted sequence of exit codes, counting
    /// spawns. Past the end of the script it repeats the last code, so "always
    /// 255" is a one-element script and an unexpected extra spawn surfaces as a
    /// failed count assertion rather than a panic.
    struct ScriptedSpawner {
        codes: Vec<i32>,
        calls: Cell<usize>,
        install_paths: std::cell::RefCell<Vec<String>>,
        keep_daemon: std::cell::RefCell<Vec<bool>>,
    }

    impl ScriptedSpawner {
        fn new(codes: Vec<i32>) -> Self {
            assert!(!codes.is_empty(), "script needs at least one exit code");
            Self {
                codes,
                calls: Cell::new(0),
                install_paths: Default::default(),
                keep_daemon: Default::default(),
            }
        }
        fn spawn_count(&self) -> usize {
            self.calls.get()
        }
    }

    impl ConnectSpawner for ScriptedSpawner {
        fn spawn(
            &self,
            _target: &SshTarget,
            install_path: &str,
            _shell: RemoteShell,
            keep_daemon: bool,
        ) -> Result<i32, std::io::Error> {
            self.install_paths
                .borrow_mut()
                .push(install_path.to_string());
            self.keep_daemon.borrow_mut().push(keep_daemon);
            let n = self.calls.get();
            self.calls.set(n + 1);
            let code = self
                .codes
                .get(n)
                .copied()
                .unwrap_or_else(|| *self.codes.last().expect("non-empty"));
            Ok(code)
        }
    }

    /// Fake backoff that records how many times it was asked to sleep and never
    /// actually sleeps, so reconnect tests run instantly.
    struct RecordingBackoff {
        calls: Cell<usize>,
    }

    impl RecordingBackoff {
        fn new() -> Self {
            Self {
                calls: Cell::new(0),
            }
        }
        fn count(&self) -> usize {
            self.calls.get()
        }
    }

    impl ReconnectBackoff for RecordingBackoff {
        fn backoff(&self, _attempt: usize) {
            self.calls.set(self.calls.get() + 1);
        }
    }

    /// Fake `RemoteUpgrader` that records each `upgrade` call (name + version)
    /// and returns a scripted outcome. `failing` returns an install failure,
    /// so the nudge's fallback can be exercised without ssh. `asking` first
    /// asks the decider it is handed, as the real one does when the daemon
    /// names live work, and keeps or restarts by the answer.
    struct RecordingUpgrader {
        calls: std::cell::RefCell<Vec<(String, String)>>,
        outcome: UpgradeOutcome,
        asking: bool,
    }

    fn restarted() -> UpgradeOutcome {
        UpgradeOutcome::Restarted {
            from_version: "0.31.0".into(),
            to_version: "0.31.1".into(),
            stopped: Default::default(),
        }
    }

    impl RecordingUpgrader {
        fn new() -> Self {
            Self {
                calls: std::cell::RefCell::new(Vec::new()),
                outcome: restarted(),
                asking: false,
            }
        }
        fn failing() -> Self {
            Self {
                outcome: UpgradeOutcome::Failed {
                    stage: crate::daemon_upgrade::UpgradeStage::Installing,
                    reason: "install failed: download 404".into(),
                    installed_version: None,
                    old_daemon_gone: false,
                    installed_binary: None,
                },
                ..Self::new()
            }
        }
        fn asking() -> Self {
            Self {
                asking: true,
                ..Self::new()
            }
        }
        fn calls(&self) -> Vec<(String, String)> {
            self.calls.borrow().clone()
        }
    }

    impl RemoteUpgrader for RecordingUpgrader {
        fn upgrade(
            &self,
            name: &str,
            version: &str,
            decider: &dyn RestartDecider,
        ) -> UpgradeOutcome {
            self.calls
                .borrow_mut()
                .push((name.to_string(), version.to_string()));
            if !self.asking {
                return self.outcome.clone();
            }
            let at_stake = crate::daemon_protocol::RestartStopSet {
                agents: vec![crate::daemon_protocol::RestartAgent {
                    id: "a1".into(),
                    label: "worker".into(),
                    pane_id: Some("p1".into()),
                    cwd: None,
                    comes_back: None,
                }],
                roles: vec![],
            };
            match decider.decide(name, &at_stake, false) {
                crate::daemon_upgrade::RestartChoice::RestartNow => restarted(),
                _ => UpgradeOutcome::InstalledNotRestarted {
                    from_version: Some("0.31.0".into()),
                    installed_version: version.into(),
                    reason: NotRestartedReason::KeptByUser { at_stake },
                },
            }
        }
    }

    /// Fake executor whose `--version` probe reports a *specific* remote
    /// version (independent of the laptop's) and whose `daemon hello` is always
    /// compatible. Lets a test drive the un-upgraded-remote case (remote older
    /// than the laptop) end-to-end through `run_connect`.
    struct VersionExecutor {
        remote_version: String,
        /// Raw `daemon hello` stdout. Overridable so a test can drive a remote
        /// whose `server_version` differs from the laptop's, or omits it
        /// entirely — the two cases issue #491 separates.
        hello: String,
    }

    impl VersionExecutor {
        fn new(remote_version: &str) -> Self {
            Self {
                remote_version: remote_version.to_string(),
                hello: hello_body(Some(PROTOCOL_VERSION)),
            }
        }

        fn with_hello(mut self, body: String) -> Self {
            self.hello = body;
            self
        }
    }

    /// `daemon hello` stdout carrying `server_version` (or omitting it, which
    /// is the wire shape for `None` — `skip_serializing_if`).
    fn hello_body(server_version: Option<u32>) -> String {
        match server_version {
            Some(v) => serde_json::to_string(&AttachResponse::hello(v)).expect("serialize hello"),
            None => r#"{"ok":true}"#.to_string(),
        }
    }

    impl SshExecutor for VersionExecutor {
        fn run(&self, _target: &SshTarget, command: &str) -> Result<SshOutput, SshError> {
            if command.contains("daemon hello") {
                Ok(SshOutput {
                    status: 0,
                    stdout: self.hello.clone(),
                    stderr: String::new(),
                })
            } else if command.contains("--version") {
                Ok(SshOutput {
                    status: 0,
                    stdout: format!("dot-agent-deck {}\n", self.remote_version),
                    stderr: String::new(),
                })
            } else {
                panic!("unexpected probe command: {command}");
            }
        }
    }

    /// Drive `run_connect` with the nudge disabled (non-TTY) and a no-op
    /// upgrader, so the reconnect/exit-code tests below stay focused on the
    /// PRD #148 state machine. PRD #161 M1.2 added the nudge seam; these tests
    /// don't exercise it (the probe reports the same version as the laptop, so
    /// `client_is_newer` is false regardless).
    fn run_connect_no_nudge(
        entry: &RemoteEntry,
        executor: &dyn SshExecutor,
        spawner: &dyn ConnectSpawner,
        backoff: &dyn ReconnectBackoff,
        path: &Path,
    ) -> Result<i32, RemoteConnectError> {
        let upgrader = RecordingUpgrader::new();
        let mut input: &[u8] = b"";
        let mut output: Vec<u8> = Vec::new();
        run_connect(
            entry,
            executor,
            spawner,
            backoff,
            &upgrader,
            path,
            TEST_LOCAL_VERSION,
            REMOTE_INSTALL_PATH,
            &mut input,
            &mut output,
            false,
        )
    }

    fn test_entry(name: &str) -> RemoteEntry {
        RemoteEntry {
            name: name.to_string(),
            kind: "ssh".to_string(),
            host: "viktor@host.example.com".to_string(),
            port: 22,
            key: None,
            version: TEST_LOCAL_VERSION.to_string(),
            added_at: "2026-06-12T00:00:00Z".to_string(),
            upgraded_at: None,
            last_connected: None,
            install: None,
            binary: None,
            id: None,
            user: None,
            jump_host: None,
            socket: None,
            platform: None,
            windows_binary: None,
        }
    }

    /// Write a registry containing `entry` to a fresh temp file. Returns the
    /// tempdir (kept alive by the caller so the file isn't removed) and the
    /// registry path.
    fn registry_with(entry: &RemoteEntry) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("remotes.toml");
        RemotesFile {
            remotes: vec![entry.clone()],
        }
        .save(&path)
        .expect("save registry");
        (dir, path)
    }

    #[test]
    fn reconnect_then_clean_exit_returns_zero() {
        // [255, 0] ⇒ exactly two spawns + one reconnect, returns 0. Backoff
        // fires once; the full probe re-runs on the reconnect; last_connected
        // is recorded once (on the final clean exit, not the 255 drop).
        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        let executor = ProbeOkExecutor::new(TEST_LOCAL_VERSION);
        let spawner = ScriptedSpawner::new(vec![255, 0]);
        let backoff = RecordingBackoff::new();

        let code = run_connect_no_nudge(&entry, &executor, &spawner, &backoff, &path)
            .expect("run_connect should succeed after one reconnect");

        assert_eq!(code, 0, "clean exit on the second attempt");
        assert_eq!(
            spawner.spawn_count(),
            2,
            "exactly two spawns: initial + one reconnect"
        );
        assert_eq!(
            backoff.count(),
            1,
            "backoff invoked once, for the single reconnect"
        );
        assert_eq!(
            executor.run_count(),
            4,
            "full probe (version + protocol) re-ran on each of the two attempts"
        );
        let reloaded = RemotesFile::load(&path).expect("reload registry");
        assert!(
            reloaded.remotes[0].last_connected.is_some(),
            "last_connected recorded on the clean exit"
        );
    }

    #[test]
    fn clean_exit_does_not_reconnect() {
        // [0] ⇒ one spawn, no reconnect, returns 0.
        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        let executor = ProbeOkExecutor::new(TEST_LOCAL_VERSION);
        let spawner = ScriptedSpawner::new(vec![0]);
        let backoff = RecordingBackoff::new();

        let code = run_connect_no_nudge(&entry, &executor, &spawner, &backoff, &path)
            .expect("run_connect");

        assert_eq!(code, 0);
        assert_eq!(spawner.spawn_count(), 1, "single spawn, no reconnect");
        assert_eq!(backoff.count(), 0, "no backoff on a clean exit");
    }

    #[test]
    fn ctrl_c_exit_is_terminal_no_reconnect() {
        // [130] (Ctrl-C / SIGINT) is a user-intent exit, not a transport
        // failure ⇒ one spawn, no reconnect, returned verbatim. Non-zero exit
        // ⇒ no last_connected bookkeeping.
        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        let executor = ProbeOkExecutor::new(TEST_LOCAL_VERSION);
        let spawner = ScriptedSpawner::new(vec![130]);
        let backoff = RecordingBackoff::new();

        let code = run_connect_no_nudge(&entry, &executor, &spawner, &backoff, &path)
            .expect("run_connect");

        assert_eq!(code, 130, "Ctrl-C exit returned verbatim");
        assert_eq!(spawner.spawn_count(), 1, "single spawn, no reconnect");
        assert_eq!(backoff.count(), 0, "no backoff on a terminal exit");
        let reloaded = RemotesFile::load(&path).expect("reload registry");
        assert!(
            reloaded.remotes[0].last_connected.is_none(),
            "no bookkeeping on a non-zero exit"
        );
    }

    #[test]
    fn repeated_transport_failure_is_bounded() {
        // Always 255 ⇒ exactly MAX_CONNECT_ATTEMPTS spawns, then give up with
        // the transport-failure exit code. Backoff fires only *between*
        // attempts (MAX_CONNECT_ATTEMPTS - 1 times). The 255 path never records
        // last_connected, so it stays None.
        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        let executor = ProbeOkExecutor::new(TEST_LOCAL_VERSION);
        let spawner = ScriptedSpawner::new(vec![255]);
        let backoff = RecordingBackoff::new();

        let code = run_connect_no_nudge(&entry, &executor, &spawner, &backoff, &path)
            .expect("run_connect returns Ok with the terminal-error code");

        assert_eq!(
            code, SSH_TRANSPORT_FAILURE_EXIT_CODE,
            "give-up returns the transport-failure exit code"
        );
        assert_eq!(
            spawner.spawn_count(),
            MAX_CONNECT_ATTEMPTS,
            "spawns are capped at the retry budget"
        );
        assert_eq!(
            backoff.count(),
            MAX_CONNECT_ATTEMPTS - 1,
            "backoff invoked between attempts only"
        );
        let reloaded = RemotesFile::load(&path).expect("reload registry");
        assert!(
            reloaded.remotes[0].last_connected.is_none(),
            "no bookkeeping on a transport-failure give-up"
        );
    }

    #[test]
    fn reconnect_time_unreachable_is_bounded_not_immediate() {
        // Regression for Blocker 1: a re-probe that keeps failing with the
        // reachability error after a first successful connect + a 255 drop must
        // be BOUNDED — counted against the budget, backed off, and given up on
        // with the terminal error code — NOT returned immediately on the first
        // re-probe failure.
        //
        // Trace with MAX_CONNECT_ATTEMPTS = 5:
        //   attempt 1: probe ok → spawn 255 (drop)            → backoff(1)
        //   attempts 2..=4: --version probe → HostUnreachable → backoff(2..4)
        //   attempt 5: --version probe → HostUnreachable      → give up → 255
        // So: exactly ONE spawn (the initial connect), MAX-1 backoffs, return
        // 255. The buggy code would back off once then return Err on attempt 2.
        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        let executor = ScriptedProbeExecutor::new(TEST_LOCAL_VERSION, vec![true, false]);
        let spawner = ScriptedSpawner::new(vec![255]);
        let backoff = RecordingBackoff::new();

        let code = run_connect_no_nudge(&entry, &executor, &spawner, &backoff, &path).expect(
            "run_connect folds reconnect-time unreachable into bounded retry, returns Ok(255)",
        );

        assert_eq!(
            code, SSH_TRANSPORT_FAILURE_EXIT_CODE,
            "give-up after exhausting reconnects returns the transport-failure code, \
             not an early HostUnreachable error"
        );
        assert_eq!(
            backoff.count(),
            MAX_CONNECT_ATTEMPTS - 1,
            "every reconnect attempt backed off — proves it did NOT return early \
             after the first re-probe failure (the bug would back off once)"
        );
        assert_eq!(
            spawner.spawn_count(),
            1,
            "only the initial connect spawned; reconnects fail at the probe before spawning"
        );
        let reloaded = RemotesFile::load(&path).expect("reload registry");
        assert!(
            reloaded.remotes[0].last_connected.is_none(),
            "no bookkeeping when reconnects exhaust on an unreachable host"
        );
    }

    #[test]
    fn initial_probe_unreachable_is_retried_then_connects() {
        // Issue #858 (the reported symptom): `connect` failed on the first
        // invocation and worked when run again by hand, because a reachability
        // failure on the INITIAL probe was fatal — the MAX_CONNECT_ATTEMPTS
        // budget only ever covered a reconnect. The retry the user was
        // performing manually is exactly the one the code already knew how to
        // do.
        //
        // Trace with the script [false, false, true]:
        //   attempt 1: --version → HostUnreachable → retry line + backoff(1)
        //   attempt 2: --version → HostUnreachable → retry line + backoff(2)
        //   attempt 3: --version ok → handshake ok → spawn → clean exit 0
        // So: Ok(0) from ONE spawn after two backoffs. Before the fix this
        // returned Err(HostUnreachable) with zero backoffs and zero spawns.
        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        let executor = ScriptedProbeExecutor::new(TEST_LOCAL_VERSION, vec![false, false, true]);
        let spawner = ScriptedSpawner::new(vec![0]);
        let backoff = RecordingBackoff::new();

        let code = run_connect_no_nudge(&entry, &executor, &spawner, &backoff, &path)
            .expect("an initial probe failure must be retried, not fatal");

        assert_eq!(code, 0, "the third attempt connected and exited cleanly");
        assert_eq!(
            spawner.spawn_count(),
            1,
            "the terminal is handed over once, on the attempt whose probe succeeded"
        );
        assert_eq!(
            backoff.count(),
            2,
            "both unreachable initial attempts backed off before the next probe"
        );
        assert_eq!(
            executor.version_calls(),
            3,
            "the probe was actually re-run, not short-circuited"
        );
        let reloaded = RemotesFile::load(&path).expect("reload registry");
        assert!(
            reloaded.remotes[0].last_connected.is_some(),
            "a clean exit after a retried initial connect still records the session"
        );
    }

    #[test]
    fn initial_probe_retries_do_not_eat_the_reconnect_budget() {
        // Greptile P1 on PR #859, and a defect the first cut of issue #858
        // introduced: the probe retries that get the FIRST session up and the
        // post-drop reconnects PRD #148 promises are two separate budgets, and
        // folding the initial probe into the shared counter silently spent one
        // on the other. A connect whose probe finally succeeded on attempt 5
        // got ZERO reconnects — the session dropped and `on_transport_failure`
        // gave up immediately, which is precisely the "up to four automatic
        // reconnects after a transport drop" that documentation promises.
        //
        // Trace with probes [f, f, f, f, t] (then reachable forever) and
        // spawns [255, 255, 0] — the sharpest case, where the initial connect
        // consumes the entire budget before a session exists:
        //   attempts 1-4: --version → HostUnreachable → backoff x4
        //   attempt 5:    probe ok → spawn #1 → 255   → counter resets here
        //   then:         spawn #2 → 255 → backoff, spawn #3 → 0 → Ok(0)
        // So: 3 spawns, 6 backoffs, exit 0. Before the fix: 1 spawn, 4
        // backoffs, and Ok(255) from an immediate give-up.
        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        let executor =
            ScriptedProbeExecutor::new(TEST_LOCAL_VERSION, vec![false, false, false, false, true]);
        let spawner = ScriptedSpawner::new(vec![255, 255, 0]);
        let backoff = RecordingBackoff::new();

        let code = run_connect_no_nudge(&entry, &executor, &spawner, &backoff, &path)
            .expect("run_connect");

        assert_eq!(
            code, 0,
            "the reconnect after the drop must still happen and reach a clean exit"
        );
        assert_eq!(
            spawner.spawn_count(),
            3,
            "the session that came up on the last probe attempt still gets its reconnects"
        );
        assert_eq!(
            backoff.count(),
            6,
            "four probe backoffs plus two reconnect backoffs — the two budgets are separate"
        );
    }

    #[test]
    fn initial_probe_unreachable_exhausts_the_budget_with_the_actionable_error() {
        // The other half of issue #858: retrying the initial probe must stay
        // BOUNDED, and a host that is genuinely down must still produce the
        // actionable "Could not reach remote 'prod': …" error rather than the
        // reconnect path's generic "connection lost … giving up" line — no
        // session was ever established, so nothing was lost. The fix makes
        // first-attempt failures *retried*, not impossible: the network can
        // still be down, and this is what the user sees when it is.
        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        let executor = ScriptedProbeExecutor::new(TEST_LOCAL_VERSION, vec![false]);
        let spawner = ScriptedSpawner::new(vec![0]);
        let backoff = RecordingBackoff::new();

        let err = run_connect_no_nudge(&entry, &executor, &spawner, &backoff, &path)
            .expect_err("an unreachable host must still fail once the budget is spent");

        assert!(
            matches!(
                err,
                RemoteConnectError::HostUnreachable { ref name, .. } if name == "prod"
            ),
            "the give-up must keep the probe's own classification: {err:?}"
        );
        assert!(
            err.to_string().contains("Check your ssh config"),
            "the actionable recovery hint survives the retries: {err}"
        );
        assert_eq!(
            executor.version_calls(),
            MAX_CONNECT_ATTEMPTS,
            "every attempt in the budget probed, and no more"
        );
        assert_eq!(
            backoff.count(),
            MAX_CONNECT_ATTEMPTS - 1,
            "backoff between attempts only — the last failure gives up instead"
        );
        assert_eq!(
            spawner.spawn_count(),
            0,
            "the terminal is never handed to a host we could not reach"
        );
    }

    /// PRD #2662 M9b (recheck 7): what `connect` says about a deck after it
    /// was chosen shows the deck's name as the picker does: a name holding a
    /// token is hidden, and a control or bidi character is escaped. It asks
    /// the messages built below, which the deck writes; what the interactive
    /// ssh session prints is ssh's own and not filtered
    /// ([`SystemConnectSpawner`]).
    #[test]
    fn a_connect_message_never_prints_a_name_the_picker_hides() {
        let token = format!("ghp_{}", "F".repeat(36));
        for (name, shown) in [
            (format!("{token}.prod"), crate::deck_list::HIDDEN_CREDENTIAL),
            (
                "deck-\u{202e}evil\u{1b}[2J".to_string(),
                "deck-\\u{202e}evil",
            ),
        ] {
            let of = || name.clone();
            let detail = || "said by ssh".to_string();
            let errors = [
                RemoteConnectError::UnknownName { name: of() },
                RemoteConnectError::NotAnSshRow { name: of() },
                RemoteConnectError::HostUnreachable {
                    name: of(),
                    detail: detail(),
                },
                RemoteConnectError::ForwardFailed {
                    name: of(),
                    detail: detail(),
                },
                RemoteConnectError::RemoteBinaryMissing {
                    name: of(),
                    install_path: "/bin/deck".into(),
                },
                RemoteConnectError::SpawnFailed {
                    name: of(),
                    source: std::io::Error::other("no ssh"),
                },
                RemoteConnectError::RemoteHandshakeUnsupported { name: of() },
                RemoteConnectError::RemoteHandshakeError {
                    name: of(),
                    message: String::new(),
                },
                RemoteConnectError::ProbeOutputTruncated {
                    name: of(),
                    probe: "daemon hello",
                    cap: 1,
                },
            ];
            let mut said: Vec<String> = errors.iter().map(ToString::to_string).collect();
            said.push(retry_message(
                TransportFailureKind::SessionDropped,
                &name,
                1,
            ));
            said.push(retry_message(
                TransportFailureKind::StillUnreachable,
                &name,
                1,
            ));
            said.push(give_up_message(&name));
            for stage in [
                crate::daemon_upgrade::UpgradeStage::Installing,
                crate::daemon_upgrade::UpgradeStage::Restarting,
                crate::daemon_upgrade::UpgradeStage::Verifying,
            ] {
                let mut out = Vec::new();
                let progress = crate::daemon_upgrade::UpgradeProgress {
                    stage,
                    detail: None,
                };
                print_upgrade_progress(&name, &progress, &mut out);
                said.push(String::from_utf8(out).unwrap());
            }
            said.push(
                UpgradeOutcome::Restarted {
                    from_version: "1".into(),
                    to_version: "2".into(),
                    stopped: Default::default(),
                }
                .summary(&name),
            );
            said.push(progress_line(&name, ConnectPhase::BinaryProbe));
            said.push(progress_line(&name, ConnectPhase::Handshake));
            let raw: Vec<&String> = said
                .iter()
                .filter(|line| {
                    line.contains(&token)
                        || line.contains(['\u{202e}', '\u{1b}'])
                        || !line.contains(shown)
                })
                .collect();
            assert!(raw.is_empty(), "printed as written: {raw:#?}");
        }
    }

    #[test]
    fn retry_message_differentiates_drop_from_unreachable() {
        // Greptile PR #152 finding 1: the spawn-255 live-drop path and the
        // reconnect-time probe-unreachable path must read differently. Both
        // advertise the *next* attempt (attempt + 1) and share the em-dash +
        // ellipsis style; only the live-drop line says "connection … lost".
        let dropped = retry_message(TransportFailureKind::SessionDropped, "prod", 1);
        assert_eq!(
            dropped,
            format!("connection to 'prod' lost — reconnecting… (attempt 2/{MAX_CONNECT_ATTEMPTS})")
        );

        let unreachable = retry_message(TransportFailureKind::StillUnreachable, "prod", 2);
        assert_eq!(
            unreachable,
            format!("'prod' not reachable yet — retrying… (attempt 3/{MAX_CONNECT_ATTEMPTS})")
        );

        // The whole point of the fix: the two paths must NOT print the same
        // line, and the unreachable line must not claim a connection was lost.
        assert_ne!(
            retry_message(TransportFailureKind::SessionDropped, "prod", 1),
            retry_message(TransportFailureKind::StillUnreachable, "prod", 1),
        );
        assert!(
            !unreachable.contains("lost"),
            "the still-unreachable line must not say a connection was 'lost': {unreachable}"
        );
    }

    #[test]
    fn progress_indicator_draws_and_erases_only_on_a_tty() {
        // Issue #858 change 3, at the two altitudes that matter.
        //
        // The text: it says what it is waiting on, and the two phases read
        // differently — a user watching one of them stall is the person best
        // placed to say which.
        let probe = progress_line("prod", ConnectPhase::BinaryProbe);
        let handshake = progress_line("prod", ConnectPhase::Handshake);
        assert!(probe.starts_with("Connecting to 'prod'…"), "{probe}");
        assert!(
            handshake.starts_with("Connecting to 'prod'…"),
            "{handshake}"
        );
        assert_ne!(
            probe, handshake,
            "the phase must be named, not just 'Connecting'"
        );

        // On a TTY: drawn, then erased, leaving the line blank for whatever
        // writes next — the nudge prompt, an error, or the `ssh -t` handoff.
        let mut drawn: Vec<u8> = Vec::new();
        let mut progress = ConnectProgress::new(true);
        progress.show(&mut drawn, "prod", ConnectPhase::BinaryProbe);
        let mid = String::from_utf8(drawn.clone()).unwrap();
        assert!(
            mid.contains(&probe),
            "the indicator must reach the user: {mid:?}"
        );
        progress.clear(&mut drawn);
        let after = String::from_utf8(drawn).unwrap();
        assert!(
            after.ends_with('\r'),
            "clear must return the cursor to column 0: {after:?}"
        );
        assert!(
            after.trim_end_matches(['\r', ' ']).ends_with(&probe),
            "clear must blank the line it drew, not print over it: {after:?}"
        );

        // Not a TTY: not a byte. `connect` piped or redirected must produce
        // exactly what it produced before this existed.
        let mut piped: Vec<u8> = Vec::new();
        let mut off = ConnectProgress::new(false);
        off.show(&mut piped, "prod", ConnectPhase::BinaryProbe);
        off.show(&mut piped, "prod", ConnectPhase::Handshake);
        off.clear(&mut piped);
        assert!(
            piped.is_empty(),
            "no indicator off a TTY: {:?}",
            String::from_utf8_lossy(&piped)
        );
    }

    #[test]
    fn connect_shows_progress_on_a_tty_and_stays_silent_off_one() {
        // The same two cases end to end through `run_connect`, because the
        // indicator is only worth anything if the connect path actually draws
        // it — and only safe if the non-TTY path actually doesn't.
        let entry = test_entry("prod");

        let (_dir, path) = registry_with(&entry);
        let executor = ProbeOkExecutor::new(TEST_LOCAL_VERSION);
        let spawner = ScriptedSpawner::new(vec![0]);
        let backoff = RecordingBackoff::new();
        let upgrader = RecordingUpgrader::new();
        let mut input: &[u8] = b"";
        let mut output: Vec<u8> = Vec::new();
        let code = run_connect(
            &entry,
            &executor,
            &spawner,
            &backoff,
            &upgrader,
            &path,
            TEST_LOCAL_VERSION,
            REMOTE_INSTALL_PATH,
            &mut input,
            &mut output,
            true, // TTY
        )
        .expect("run_connect");
        assert_eq!(code, 0);
        let printed = String::from_utf8(output).unwrap();
        assert!(
            printed.contains(&progress_line("prod", ConnectPhase::BinaryProbe)),
            "the version probe is announced while it blocks: {printed:?}"
        );
        assert!(
            printed.contains(&progress_line("prod", ConnectPhase::Handshake)),
            "so is the handshake: {printed:?}"
        );
        // Torn down before the terminal was handed to `ssh -t`: the last thing
        // written is the erase, not the message.
        assert!(
            printed.ends_with('\r'),
            "the indicator must be erased before the handoff: {printed:?}"
        );

        let (_dir2, path2) = registry_with(&entry);
        let executor = ProbeOkExecutor::new(TEST_LOCAL_VERSION);
        let spawner = ScriptedSpawner::new(vec![0]);
        let backoff = RecordingBackoff::new();
        let mut piped: Vec<u8> = Vec::new();
        let mut input2: &[u8] = b"";
        run_connect(
            &entry,
            &executor,
            &spawner,
            &backoff,
            &RecordingUpgrader::new(),
            &path2,
            TEST_LOCAL_VERSION,
            REMOTE_INSTALL_PATH,
            &mut input2,
            &mut piped,
            false, // not a TTY
        )
        .expect("run_connect");
        assert!(
            piped.is_empty(),
            "a non-TTY connect writes nothing to stdout: {:?}",
            String::from_utf8_lossy(&piped)
        );
    }

    // ----- PRD #161 M4.3: connect version-comparison removal + upgrade nudge --

    #[test]
    fn unupgraded_older_remote_connects_normally() {
        // Success criterion (PRD #161): a laptop at 0.31.1 connecting to a
        // remote at 0.31.0 connects normally — no block, no error, no forced
        // upgrade. The deleted laptop↔remote comparison would have hard-failed
        // here; with it gone the older remote's matched TUI+daemon just connect.
        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        let executor = VersionExecutor::new("0.31.0");
        let spawner = ScriptedSpawner::new(vec![0]);
        let backoff = RecordingBackoff::new();
        let upgrader = RecordingUpgrader::new();
        let mut input: &[u8] = b"";
        let mut output: Vec<u8> = Vec::new();

        let code = run_connect(
            &entry,
            &executor,
            &spawner,
            &backoff,
            &upgrader,
            &path,
            "0.31.1", // laptop strictly newer than the 0.31.0 remote
            REMOTE_INSTALL_PATH,
            &mut input,
            &mut output,
            false, // non-TTY → nudge auto-skipped, connect as-is
        )
        .expect("un-upgraded older remote must connect without a block");

        assert_eq!(code, 0, "connects and exits cleanly");
        assert_eq!(spawner.spawn_count(), 1, "single spawn, no block before it");
        assert!(
            upgrader.calls().is_empty(),
            "no upgrade forced on a non-TTY connect to an older remote"
        );
    }

    // ----- issue #491: no laptop<->remote PROTOCOL_VERSION comparison --------

    /// A remote whose `daemon hello` reports a different `server_version`
    /// connects normally, and — the laptop being the newer of the two by
    /// `--version` — reaches the upgrade nudge instead of dying before it.
    ///
    /// This is the case issue #491 unblocks. The deleted comparison fired on
    /// the protocol digits and returned `Err` from stage 1b, three stages
    /// before `maybe_nudge_upgrade` could run, so the *soft* nudge that owns
    /// the "your remote is older" axis was unreachable for exactly the remotes
    /// it was written for. Both constants are real, but they never share a
    /// wire: `connect` ssh's in and runs the remote's own TUI against the
    /// remote's own daemon.
    #[test]
    fn differing_remote_protocol_connects_and_reaches_the_nudge() {
        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        // Older remote on an older protocol — the pairing the old check killed.
        let executor = VersionExecutor::new("0.31.0")
            .with_hello(hello_body(Some(PROTOCOL_VERSION.saturating_sub(1))));
        let spawner = ScriptedSpawner::new(vec![0]);
        let backoff = RecordingBackoff::new();
        let upgrader = RecordingUpgrader::new();
        // On a TTY, declining the nudge: proves the nudge was REACHED (it
        // wrote its prompt) and that declining still connects.
        let mut input: &[u8] = b"n\n";
        let mut output: Vec<u8> = Vec::new();

        let code = run_connect(
            &entry,
            &executor,
            &spawner,
            &backoff,
            &upgrader,
            &path,
            "0.31.1", // laptop strictly newer -> the nudge is offered
            REMOTE_INSTALL_PATH,
            &mut input,
            &mut output,
            true, // TTY
        )
        .expect("a differing protocol version must not block connect");

        assert_eq!(code, 0, "connects and exits cleanly");
        assert_eq!(spawner.spawn_count(), 1, "the terminal was handed over");
        let prompt = String::from_utf8(output).unwrap();
        assert!(
            prompt.contains("Upgrade and connect? [y/N]"),
            "the soft nudge must be reached, not pre-empted by a fatal: {prompt}"
        );
        assert!(
            upgrader.calls().is_empty(),
            "'n' declines -> no upgrade, and no forced one either"
        );
    }

    /// The reverse direction is spurious in the same way: a remote on a NEWER
    /// protocol than the laptop used to die with "Upgrade your laptop binary",
    /// which asked the user to change the one machine that is not part of the
    /// conversation. It connects normally now, and the nudge stays silent
    /// because it never suggests a downgrade.
    #[test]
    fn newer_remote_protocol_connects_without_touching_the_laptop() {
        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        let executor =
            VersionExecutor::new("0.32.0").with_hello(hello_body(Some(PROTOCOL_VERSION + 1)));
        let spawner = ScriptedSpawner::new(vec![0]);
        let backoff = RecordingBackoff::new();
        let upgrader = RecordingUpgrader::new();
        let mut input: &[u8] = b"";
        let mut output: Vec<u8> = Vec::new();

        let code = run_connect(
            &entry,
            &executor,
            &spawner,
            &backoff,
            &upgrader,
            &path,
            "0.31.1", // laptop OLDER than the remote
            REMOTE_INSTALL_PATH,
            &mut input,
            &mut output,
            true,
        )
        .expect("a newer remote protocol must not block connect");

        assert_eq!(code, 0);
        assert_eq!(spawner.spawn_count(), 1);
        // Asserted against the prompt rather than against an empty stdout: on
        // a TTY, stdout also carries the issue #858 progress indicator, which
        // is drawn around the probes and erased again. What must not appear is
        // the nudge.
        let printed = String::from_utf8(output).unwrap();
        assert!(
            !printed.contains("Upgrade and connect?"),
            "never nudge an older laptop toward the remote's version: {printed}"
        );
        assert!(upgrader.calls().is_empty());
    }

    /// The floor that issue #491 deliberately KEEPS: a reply with no
    /// `server_version` at all is not an older deck disagreeing about a
    /// number, it is something we cannot identify as a deck. `connect` is
    /// about to hand over the user's terminal, so that stays fatal — and the
    /// message names the install rather than quoting a version comparison the
    /// code no longer makes.
    #[test]
    fn unanswerable_handshake_stays_fatal_without_naming_versions() {
        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        let executor = VersionExecutor::new("0.31.0").with_hello(hello_body(None));
        let spawner = ScriptedSpawner::new(vec![0]);
        let backoff = RecordingBackoff::new();
        let upgrader = RecordingUpgrader::new();
        let mut input: &[u8] = b"";
        let mut output: Vec<u8> = Vec::new();

        let err = run_connect(
            &entry,
            &executor,
            &spawner,
            &backoff,
            &upgrader,
            &path,
            "0.31.1",
            REMOTE_INSTALL_PATH,
            &mut input,
            &mut output,
            false,
        )
        .expect_err("a reply we cannot identify as a deck must stay fatal");

        assert!(
            matches!(
                err,
                RemoteConnectError::RemoteHandshakeUnsupported { ref name } if name == "prod"
            ),
            "unexpected error: {err:?}"
        );
        assert_eq!(
            spawner.spawn_count(),
            0,
            "the terminal is never handed to an install we could not confirm"
        );
        // Issue #858 control: widening the retry budget to the initial connect
        // must not widen WHAT is retried. Only `is_reachability_error`
        // failures enter the budget; an unanswerable handshake is a fatal
        // classification, so it must still cost one attempt and no backoff —
        // otherwise one fast, actionable error becomes five slow ones.
        assert_eq!(
            backoff.count(),
            0,
            "a fatal classification is never folded into the reachability retry budget"
        );
        let msg = err.to_string();
        assert!(
            msg.contains("remote upgrade prod"),
            "the message must name the recovery: {msg}"
        );
        assert!(
            !msg.contains("laptop speaks"),
            "no laptop-side version may be quoted at the user (issue #491): {msg}"
        );
    }

    #[test]
    fn nudge_is_newer_only() {
        // The nudge is offered only when the laptop is strictly newer than the
        // remote; an equal or older laptop must NOT prompt (never suggest a
        // downgrade).
        assert!(client_is_newer("0.31.1", "0.31.0"), "newer laptop -> nudge");
        assert!(!client_is_newer("0.31.0", "0.31.0"), "equal -> no nudge");
        assert!(
            !client_is_newer("0.31.0", "0.31.1"),
            "older laptop -> no nudge (never downgrade)"
        );
        // `v` prefix tolerated on either side.
        assert!(client_is_newer("v0.32.0", "0.31.9"));
        // Unparseable version is conservative: no nudge.
        assert!(!client_is_newer("garbage", "0.31.0"));

        // End-to-end through the prompt: an equal-version laptop on a TTY with
        // 'y' queued still writes NO prompt and runs no upgrade.
        let upgrader = RecordingUpgrader::new();
        let mut input: &[u8] = b"y\n";
        let mut output: Vec<u8> = Vec::new();
        maybe_nudge_upgrade(
            &upgrader,
            "prod",
            "0.31.0",
            "0.31.0",
            None,
            true,
            &mut input,
            &mut output,
        )
        .expect("nudge");
        assert!(output.is_empty(), "equal version writes no prompt");
        assert!(
            upgrader.calls().is_empty(),
            "equal version runs no upgrade even with 'y' on stdin"
        );
    }

    #[test]
    fn nudge_reads_an_unknown_version_as_unknown_rather_than_ancient() {
        // Issue #326: a build that does not know its version reports
        // `0.1.0+unknown`. Ordered as a release that is the oldest one there
        // is, so a remote built that way was offered an upgrade on every
        // connect. With 'y' queued, no upgrade may run on either side.
        for (remote, local) in [("0.1.0+unknown", "0.49.3"), ("0.49.3", "0.1.0+unknown")] {
            let upgrader = RecordingUpgrader::new();
            let mut input: &[u8] = b"y\n";
            let mut output: Vec<u8> = Vec::new();
            let outcome = maybe_nudge_upgrade(
                &upgrader,
                "prod",
                remote,
                local,
                None,
                true,
                &mut input,
                &mut output,
            )
            .expect("nudge");
            let shown = String::from_utf8(output).unwrap();
            assert!(outcome.is_none(), "remote {remote}, laptop {local}");
            assert!(
                upgrader.calls().is_empty(),
                "remote {remote}, laptop {local}: no upgrade runs"
            );
            assert!(
                !shown.contains("[y/N]"),
                "remote {remote}, laptop {local}: no prompt: {shown}"
            );
        }

        // The remote's case says why nothing was offered, and how to fix it.
        let upgrader = RecordingUpgrader::new();
        let mut input: &[u8] = b"";
        let mut output: Vec<u8> = Vec::new();
        maybe_nudge_upgrade(
            &upgrader,
            "prod",
            "0.1.0+unknown",
            "0.49.3",
            None,
            true,
            &mut input,
            &mut output,
        )
        .expect("nudge");
        let shown = String::from_utf8(output).unwrap();
        assert!(
            shown.contains("does not know its own version (0.1.0+unknown)"),
            "{shown}"
        );
        assert!(
            shown.contains("`dot-agent-deck remote upgrade prod` installs 0.49.3 there."),
            "{shown}"
        );

        // A laptop version `remote upgrade` would refuse as its default
        // (build metadata) is not promised; the user is told to pick one.
        let upgrader = RecordingUpgrader::new();
        let mut input: &[u8] = b"";
        let mut output: Vec<u8> = Vec::new();
        maybe_nudge_upgrade(
            &upgrader,
            "prod",
            "0.1.0+unknown",
            "0.49.3+nix",
            None,
            true,
            &mut input,
            &mut output,
        )
        .expect("nudge");
        let shown = String::from_utf8(output).unwrap();
        assert!(
            shown.contains("`dot-agent-deck remote upgrade prod --version <x.y.z>`"),
            "{shown}"
        );
        assert!(!shown.contains("installs 0.49.3+nix"), "{shown}");

        // A genuine 0.1.0 (a real release) is still older, and still nudged.
        let upgrader = RecordingUpgrader::new();
        let mut input: &[u8] = b"\n";
        let mut output: Vec<u8> = Vec::new();
        maybe_nudge_upgrade(
            &upgrader,
            "prod",
            "0.1.0",
            "0.49.3",
            None,
            true,
            &mut input,
            &mut output,
        )
        .expect("nudge");
        let shown = String::from_utf8(output).unwrap();
        assert!(shown.contains("Upgrade and connect? [y/N]"), "{shown}");
    }

    #[test]
    fn nudge_default_n_connects_without_upgrade() {
        // Newer laptop on a TTY: bare Enter (empty answer) defaults to No, so
        // no upgrade runs and connect proceeds against the existing version.
        // The agent count from the probe is surfaced in the prompt.
        let upgrader = RecordingUpgrader::new();
        let mut input: &[u8] = b"\n";
        let mut output: Vec<u8> = Vec::new();
        maybe_nudge_upgrade(
            &upgrader,
            "prod",
            "0.31.0",
            "0.31.1",
            Some(2),
            true,
            &mut input,
            &mut output,
        )
        .expect("nudge");
        let prompt = String::from_utf8(output).unwrap();
        assert!(
            prompt.contains("Upgrade and connect? [y/N]"),
            "prompt shown: {prompt}"
        );
        assert!(
            prompt.contains("2 running agents"),
            "agent count surfaced in the prompt: {prompt}"
        );
        assert!(
            upgrader.calls().is_empty(),
            "Enter defaults to No -> no upgrade"
        );

        // An explicit 'n' behaves the same.
        let upgrader = RecordingUpgrader::new();
        let mut input: &[u8] = b"n\n";
        let mut output: Vec<u8> = Vec::new();
        maybe_nudge_upgrade(
            &upgrader,
            "prod",
            "0.31.0",
            "0.31.1",
            None,
            true,
            &mut input,
            &mut output,
        )
        .expect("nudge");
        assert!(upgrader.calls().is_empty(), "'n' -> no upgrade");
    }

    #[test]
    fn nudge_yes_runs_upgrade_then_connects() {
        // 'y' on a newer-laptop TTY runs `remote upgrade` to the laptop's
        // version, then returns Ok so connect proceeds against the upgraded
        // remote.
        let upgrader = RecordingUpgrader::new();
        let mut input: &[u8] = b"y\n";
        let mut output: Vec<u8> = Vec::new();
        maybe_nudge_upgrade(
            &upgrader,
            "prod",
            "0.31.0",
            "0.31.1",
            None,
            true,
            &mut input,
            &mut output,
        )
        .expect("nudge");
        assert_eq!(
            upgrader.calls(),
            vec![("prod".to_string(), "0.31.1".to_string())],
            "y upgrades the remote to the laptop's version before connecting"
        );
    }

    #[test]
    fn nudge_upgrade_failure_falls_back_to_existing_version() {
        // PRD #161 D4 (never strand): a failed `remote upgrade` must NOT
        // propagate as an error — the nudge prints a clear fallback line and
        // connect proceeds against the EXISTING version.
        let upgrader = RecordingUpgrader::failing();
        let mut input: &[u8] = b"y\n";
        let mut output: Vec<u8> = Vec::new();
        maybe_nudge_upgrade(
            &upgrader,
            "prod",
            "0.31.0",
            "0.31.1",
            None,
            true,
            &mut input,
            &mut output,
        )
        .expect("upgrade failure must fall back, not error out");
        assert_eq!(upgrader.calls().len(), 1, "the upgrade was attempted");
        let msg = String::from_utf8(output).unwrap();
        assert!(msg.contains("failed"), "clear failure message: {msg}");
        assert!(
            msg.contains("existing 0.31.0 install"),
            "falls back to the existing remote version: {msg}"
        );
    }

    #[test]
    fn nudge_non_tty_auto_skips() {
        // Even with the laptop strictly newer and a 'y' queued on stdin, a
        // non-TTY stdin skips the prompt entirely and connects as-is.
        let upgrader = RecordingUpgrader::new();
        let mut input: &[u8] = b"y\n";
        let mut output: Vec<u8> = Vec::new();
        maybe_nudge_upgrade(
            &upgrader,
            "prod",
            "0.31.0",
            "0.31.1",
            Some(3),
            false,
            &mut input,
            &mut output,
        )
        .expect("nudge");
        assert!(output.is_empty(), "non-TTY writes no prompt");
        assert!(upgrader.calls().is_empty(), "non-TTY runs no upgrade");
    }

    #[test]
    fn run_connect_nudge_y_upgrades_then_connects_end_to_end() {
        // Full path through run_connect: newer laptop, TTY, 'y' → the binary
        // swap runs, then ssh -t spawns and the session exits cleanly. Proves
        // the y-path orchestrates `remote upgrade` then connects.
        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        let executor = VersionExecutor::new("0.31.0");
        let spawner = ScriptedSpawner::new(vec![0]);
        let backoff = RecordingBackoff::new();
        let upgrader = RecordingUpgrader::new();
        let mut input: &[u8] = b"y\n";
        let mut output: Vec<u8> = Vec::new();

        let code = run_connect(
            &entry,
            &executor,
            &spawner,
            &backoff,
            &upgrader,
            &path,
            "0.31.1",
            REMOTE_INSTALL_PATH,
            &mut input,
            &mut output,
            true,
        )
        .expect("connect after the y-upgrade");

        assert_eq!(code, 0, "connected and exited cleanly after the upgrade");
        assert_eq!(spawner.spawn_count(), 1, "connected once after the upgrade");
        assert_eq!(
            upgrader.calls(),
            vec![("prod".to_string(), "0.31.1".to_string())],
            "y ran `remote upgrade` to the laptop version before connecting"
        );
    }

    /// Issue #1372: the nudge's upgrade can move an entry that recorded no
    /// install method onto the Homebrew binary it found. The session that
    /// follows must run that binary — the one just upgraded — rather than the
    /// `~/.local/bin` copy the connect started with, which on such a remote is
    /// the stale leftover the bug created.
    #[test]
    fn run_connect_after_a_nudge_upgrade_runs_the_binary_the_upgrade_recorded() {
        struct RecordingBrewUpgrader {
            registry: std::path::PathBuf,
        }
        impl RemoteUpgrader for RecordingBrewUpgrader {
            fn upgrade(
                &self,
                name: &str,
                _version: &str,
                _decider: &dyn RestartDecider,
            ) -> UpgradeOutcome {
                let mut file = RemotesFile::load(&self.registry).unwrap();
                let entry = file.remotes.iter_mut().find(|e| e.name == name).unwrap();
                entry.install = Some(crate::remote::INSTALL_HOMEBREW.to_string());
                entry.binary = Some(
                    crate::remote::RemoteBinaryPath::try_from(
                        "/opt/homebrew/bin/dot-agent-deck".to_string(),
                    )
                    .unwrap(),
                );
                file.save(&self.registry).unwrap();
                restarted()
            }
        }

        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        let executor = VersionExecutor::new("0.31.0");
        let spawner = ScriptedSpawner::new(vec![0]);
        let upgrader = RecordingBrewUpgrader {
            registry: path.clone(),
        };
        let mut input: &[u8] = b"y\n";
        let mut output: Vec<u8> = Vec::new();

        run_connect(
            &entry,
            &executor,
            &spawner,
            &RecordingBackoff::new(),
            &upgrader,
            &path,
            "0.31.1",
            entry.remote_binary(),
            &mut input,
            &mut output,
            true,
        )
        .expect("connect after the y-upgrade");

        assert_eq!(
            *spawner.install_paths.borrow(),
            vec!["/opt/homebrew/bin/dot-agent-deck".to_string()]
        );
    }

    /// Scenario: a remote has both a legacy `~/.local/bin` copy and a Homebrew
    /// install, and its deck-list row recorded neither. The user accepts
    /// connect's upgrade nudge; `brew upgrade` lands the new build, and then
    /// reinstalling the hooks fails, or recording the result in the deck list
    /// does. The session that follows runs the Homebrew binary just upgraded,
    /// not the old local copy the unrecorded row still names, and the nudge
    /// still says the install is incomplete (issue #1604).
    #[cfg(unix)]
    #[test]
    fn run_connect_after_a_partial_upgrade_runs_the_binary_the_install_chose() {
        use crate::daemon_client::{GatedQuery, RestartDaemonRequest};
        use crate::daemon_upgrade::{
            DaemonPort, PortError, SshInstaller, UpgradePlan, upgrade_daemon,
        };
        use crate::remote::homebrew_remote_tests::{BrewAt, Fixture, Remote, SandboxShell};

        #[derive(Clone, Copy, Debug)]
        enum Fails {
            Hooks,
            DeckList,
        }

        /// The sandboxed remote, with the step after the install failing.
        struct FailsAfterInstall {
            inner: SandboxShell,
            fails: Fails,
            registry: std::path::PathBuf,
        }
        impl SshExecutor for FailsAfterInstall {
            fn run(&self, target: &SshTarget, command: &str) -> Result<SshOutput, SshError> {
                if command.contains("hooks install") {
                    match self.fails {
                        Fails::Hooks => {
                            return Ok(SshOutput {
                                status: 3,
                                stdout: String::new(),
                                stderr: "settings.json is not writable".into(),
                            });
                        }
                        // Another client moves the row while the upgrade
                        // runs, so recording the result over it is refused.
                        Fails::DeckList => {
                            let mut file = RemotesFile::load(&self.registry).unwrap();
                            file.remotes[0].port = 2222;
                            file.save(&self.registry).unwrap();
                        }
                    }
                }
                self.inner.run(target, command)
            }
        }

        /// An install that fails never reaches the daemon.
        struct Unreached;
        impl DaemonPort for Unreached {
            fn probe(&self) -> Result<Option<AttachResponse>, PortError> {
                panic!("a failed install must not probe the daemon")
            }
            fn restart(
                &self,
                _req: &RestartDaemonRequest,
            ) -> Result<GatedQuery<crate::daemon_protocol::RestartDaemonReply>, PortError>
            {
                panic!("a failed install must not restart the daemon")
            }
        }

        struct SandboxUpgrader<'a> {
            remote: &'a Remote,
            fails: Fails,
        }
        impl RemoteUpgrader for SandboxUpgrader<'_> {
            fn upgrade(
                &self,
                name: &str,
                version: &str,
                decider: &dyn RestartDecider,
            ) -> UpgradeOutcome {
                let installer = SshInstaller {
                    entry: self.remote.entry(),
                    remotes_path: self.remote.registry.clone(),
                    executor: FailsAfterInstall {
                        inner: self.remote.shell(BrewAt::PrefixOnly),
                        fails: self.fails,
                        registry: self.remote.registry.clone(),
                    },
                    no_install: false,
                    release_base: "https://example.test/releases/download".into(),
                    out: std::cell::RefCell::new(Box::new(std::io::sink())),
                };
                let plan = UpgradePlan {
                    version: version.to_string(),
                    successor: crate::daemon_protocol::RestartSuccessor::Installed,
                };
                upgrade_daemon(name, &plan, &installer, &Unreached, decider, &mut |_| {})
            }
        }

        for fails in [Fails::Hooks, Fails::DeckList] {
            let remote = Remote::new(Fixture {
                brew: Some("0.40.0"),
                local_bin: Some("0.40.0"),
                tap: "0.43.0",
                brew_upgrade_fails: false,
            });
            remote.register_legacy_entry("0.40.0");
            let entry = remote.entry();
            let spawner = ScriptedSpawner::new(vec![0]);
            let mut input: &[u8] = b"y\n";
            let mut output: Vec<u8> = Vec::new();

            run_connect(
                &entry,
                &VersionExecutor::new("0.40.0"),
                &spawner,
                &RecordingBackoff::new(),
                &SandboxUpgrader {
                    remote: &remote,
                    fails,
                },
                &remote.registry,
                "0.43.0",
                entry.remote_binary(),
                &mut input,
                &mut output,
                true,
            )
            .unwrap_or_else(|e| panic!("{fails:?}: connect after the upgrade: {e}"));

            let brew = remote.brew_binary().display().to_string();
            assert_eq!(
                remote.version_of(&remote.brew_binary()),
                "dot-agent-deck 0.43.0",
                "{fails:?}: Homebrew upgraded its copy"
            );
            assert_eq!(
                remote.version_of(&remote.local_bin_copy()),
                "dot-agent-deck 0.40.0",
                "{fails:?}: the legacy copy is still there, still old"
            );
            assert_eq!(
                remote.entry().remote_binary(),
                REMOTE_INSTALL_PATH,
                "{fails:?}: the deck list never recorded the Homebrew binary"
            );
            assert_eq!(
                *spawner.install_paths.borrow(),
                vec![brew],
                "{fails:?}: the session must run the binary that was just upgraded"
            );
            let out = String::from_utf8(output).unwrap();
            assert!(
                out.contains(
                    "0.43.0 is installed, but the upgrade stopped before restarting the daemon"
                ) && out.contains("Run `dot-agent-deck remote upgrade mac` again to finish."),
                "{fails:?}: the incomplete install is still reported: {out}"
            );
        }
    }

    /// Issue #1604: a partial-failure outcome whose binary would not be safe
    /// to put on the remote command line is not run; connect falls back to
    /// the deck list's row, as it did before the outcome carried a binary.
    #[test]
    fn run_connect_after_a_partial_upgrade_ignores_an_unsafe_installed_binary() {
        struct UnsafeBinary;
        impl RemoteUpgrader for UnsafeBinary {
            fn upgrade(&self, _: &str, _: &str, _: &dyn RestartDecider) -> UpgradeOutcome {
                UpgradeOutcome::Failed {
                    stage: crate::daemon_upgrade::UpgradeStage::Installing,
                    reason: "hooks failed".into(),
                    installed_version: Some("0.31.1".into()),
                    old_daemon_gone: false,
                    installed_binary: Some("/opt/x; rm -rf ~".into()),
                }
            }
        }

        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        let spawner = ScriptedSpawner::new(vec![0]);
        let mut input: &[u8] = b"y\n";
        run_connect(
            &entry,
            &VersionExecutor::new("0.31.0"),
            &spawner,
            &RecordingBackoff::new(),
            &UnsafeBinary,
            &path,
            "0.31.1",
            entry.remote_binary(),
            &mut input,
            &mut Vec::new(),
            true,
        )
        .expect("connect after the partial upgrade");

        assert_eq!(
            *spawner.install_paths.borrow(),
            vec![REMOTE_INSTALL_PATH.to_string()]
        );
    }

    /// PRD #1487: the restart question is asked on the nudge's own terminal;
    /// Enter keeps the daemon, and the session that follows tells the remote
    /// TUI so it does not ask a second time. `r` restarts and passes nothing.
    #[test]
    fn run_connect_keep_answer_is_passed_to_the_remote_tui() {
        for (answer, keep) in [("y\n\n", true), ("y\nr\n", false)] {
            let entry = test_entry("prod");
            let (_dir, path) = registry_with(&entry);
            let executor = VersionExecutor::new("0.31.0");
            let spawner = ScriptedSpawner::new(vec![0]);
            let upgrader = RecordingUpgrader::asking();
            let mut input: &[u8] = answer.as_bytes();
            let mut output: Vec<u8> = Vec::new();
            run_connect(
                &entry,
                &executor,
                &spawner,
                &RecordingBackoff::new(),
                &upgrader,
                &path,
                "0.31.1",
                REMOTE_INSTALL_PATH,
                &mut input,
                &mut output,
                true,
            )
            .expect("connect whatever the outcome");
            let text = String::from_utf8(output).unwrap();
            assert_eq!(text.matches("Upgrade and connect? [y/N]").count(), 1);
            assert_eq!(text.matches("Restart now?").count(), 1, "{text}");
            assert!(text.contains("worker") && text.contains("p1"), "{text}");
            assert_eq!(*spawner.keep_daemon.borrow(), vec![keep], "{text}");
            if keep {
                assert!(text.contains("not restarted"), "{text}");
            } else {
                assert!(text.contains("Restarted"), "{text}");
            }
        }
    }

    /// PRD #1487: a failed install keeps the existing daemon without the keep
    /// flag — the remote binary was not replaced, so it may not know it.
    #[test]
    fn run_connect_after_a_failed_install_does_not_pass_keep() {
        let entry = test_entry("prod");
        let (_dir, path) = registry_with(&entry);
        let spawner = ScriptedSpawner::new(vec![0]);
        let mut input: &[u8] = b"y\n";
        let mut output: Vec<u8> = Vec::new();
        run_connect(
            &entry,
            &VersionExecutor::new("0.31.0"),
            &spawner,
            &RecordingBackoff::new(),
            &RecordingUpgrader::failing(),
            &path,
            "0.31.1",
            REMOTE_INSTALL_PATH,
            &mut input,
            &mut output,
            true,
        )
        .expect("connect after a failed upgrade");
        assert_eq!(*spawner.keep_daemon.borrow(), vec![false]);
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("existing 0.31.0 install")
        );
    }
}
