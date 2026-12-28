//! Issue #2663: `dot-agent-deck remote test <name>`, and the pieces of the
//! desktop's **Test connection** that both clients share.
//!
//! `remote test` runs the desktop's remote Test connection steps from a
//! terminal: it discovers the daemon's socket over ssh when the row has none
//! ([`discover_socket`]), opens the same tunnel the app opens
//! ([`crate::remote_tunnel::RemoteTunnel::open`], same forced options, same
//! generated `-F` config), sends the `Hello` the app sends
//! ([`crate::daemon_client::DaemonClient::hello_response`]) and classifies the
//! reply ([`state_from_hello`]). The compatibility verdict is this build's, so
//! it agrees with the app's whenever the app is connected to the local daemon
//! this binary belongs to; it does not reproduce an environment the app sees
//! and this shell does not (an `SSH_AUTH_SOCK` set only for a GUI, say).
//!
//! # The shared pieces
//!
//! [`EndpointTestState`], [`state_from_tunnel_error`], [`discover_socket`]
//! and [`message_for`] moved here from the desktop crate's `endpoint_test`,
//! which re-exports and calls them, so one copy classifies for both clients
//! (the `daemon_start` pattern). The serde names of [`EndpointTestState`] are
//! unchanged, so the webview's type is too.
//!
//! # Recording the socket
//!
//! `remote test` writes the discovered socket into the row through
//! [`crate::deck_list::update_if`], the deck list's locked editor, and only
//! when all of these hold: the row had no socket when the run started and
//! still has none, its route is unchanged ([`crate::remote::RemoteEntry::same_route`]),
//! and a daemon answered the handshake at the discovered path, whatever its
//! verdict ([`socket_to_record`]): discovery's fallback rungs print a computed
//! path even when no daemon runs there, and recording that would store a path
//! no daemon may ever bind. The desktop's Test connection reports a socket to
//! write back through the same function, so the two clients agree.

use std::path::Path;

use serde::Serialize;

use crate::daemon_protocol::{
    AttachResponse, ContractComparison, PROTOCOL_VERSION, compare_contract_breaks,
};
use crate::deck_list::shown_text;
use crate::remote::RemoteEntry;

/// What a `Test connection` found, as one named state.
///
/// Ordered as the probe reaches them: the things that stop it before it leaves
/// this machine, then the ssh hop, then the deck at the other end.
///
/// Every outcome is a distinct named state, and not one of them is "failed":
/// "your ssh config has never seen this host's key", "the deck over there is
/// not running" and "this build and that daemon disagree about the wire" are
/// three different things for a user to do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointTestState {
    /// The selection names a deck this document no longer holds — a row the
    /// user removed, or a token a newer build wrote. `SelectionFallback::UnknownDeck`.
    UnknownDeck,
    /// No `ssh` program was found at any of the standard absolute locations.
    /// Nothing about the endpoint is wrong; this machine has no client.
    SshUnavailable,
    /// The row has no remote socket path and discovery could not produce one.
    /// `SelectionFallback::NoRemoteSocket`, and the state the panel turns into
    /// "not configured yet — press Test connection".
    NoRemoteSocket,
    /// ssh could not reach the host at all: refused, unresolvable, no route, or
    /// timed out.
    HostUnreachable,
    /// The host's key is not in this machine's `known_hosts`, or has changed.
    /// Carries the run-`ssh`-once remedy, built from the endpoint the tunnel
    /// actually uses — bastion and port included.
    HostKeyUnverified,
    /// ssh reached the host and was refused: no usable key, wrong user.
    AuthFailed,
    /// ssh authenticated and something else about the transport failed — a
    /// forward that would not bind, a config that would not write, a child that
    /// died saying something this build cannot name.
    TransportFailed,
    /// The ssh connection is up and nothing is listening on the remote socket
    /// path: the tunnel came up but no forwarded socket appeared, or the far
    /// end closed it. Usually "the deck is not running over there".
    DeckNotAnswering,
    /// A daemon answered and refused the `Hello` itself.
    HandshakeRefused,
    /// A daemon answered and the wire versions disagree. The two numbers are in
    /// the report; this is the one state no override can reach.
    ProtocolRefused,
    /// The wire agreed and the two builds' DECLARED CONTRACT BREAKS did not, so
    /// a compatibility break somebody wrote down sits between them (issue #801).
    ///
    /// Not a stamp comparison, which is what this state used to be: the stamps
    /// are reported beside it and are not what was measured.
    ContractDiffers,
    /// The deck answered and this build can talk to it.
    Reachable,
}

impl EndpointTestState {
    /// Whether this verdict says a daemon answered the handshake — usable or
    /// not. `HandshakeRefused`, `ProtocolRefused`, `ContractDiffers` and
    /// `Reachable` are each classified from a daemon's `Hello` reply; every
    /// other state is reached before or without one.
    pub fn daemon_answered(self) -> bool {
        matches!(
            self,
            Self::HandshakeRefused
                | Self::ProtocolRefused
                | Self::ContractDiffers
                | Self::Reachable
        )
    }

    /// Whether this state means the deck can be used right now.
    ///
    /// `ContractDiffers` is deliberately **not** ok, for either deck kind. The
    /// protocol agreed, so it is overridable on the desktop's connection
    /// screen — but an override is a judgement the user makes there, and not
    /// something a green tick here should pre-empt. Issue #801 removed the
    /// build stamp from the classification, so what is left is a declared
    /// break, which is not noise for a deck of either kind.
    pub fn is_ok(self) -> bool {
        matches!(self, Self::Reachable)
    }
}

/// Which client a [`message_for`] sentence is written for: the desktop app
/// calls itself "this app", the CLI "this deck".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    App,
    Cli,
}

impl Speaker {
    fn this(self) -> &'static str {
        match self {
            Self::App => "this app",
            Self::Cli => "this deck",
        }
    }
}

/// One sentence per state, in the user's terms and naming the deck.
///
/// `handshake_error` is the sentence the desktop's handshake classifier wrote
/// for a refused handshake; when given, the three handshake-refusal states use
/// it instead of their own. Written beside the classification because a state
/// whose sentence lives with it cannot drift from it.
pub fn message_for(
    state: EndpointTestState,
    deck: &str,
    handshake_error: Option<&str>,
    speaker: Speaker,
) -> String {
    let this = speaker.this();
    let refused = |fallback: String| handshake_error.map(str::to_string).unwrap_or(fallback);
    match state {
        EndpointTestState::Reachable => format!("{deck} answered and is compatible with {this}."),
        EndpointTestState::ContractDiffers => refused(match speaker {
            Speaker::App => format!(
                "{deck} answered, but it is a different version from this app, so the app has not connected: it could misread some of what that daemon reports."
            ),
            Speaker::Cli => format!(
                "{deck} answered, but it is a different version from this deck, so the desktop app will not connect to it: it could misread some of what that daemon reports."
            ),
        }),
        EndpointTestState::ProtocolRefused => refused(format!(
            "{deck} answered, but it is a different version from {this} and the two cannot work together."
        )),
        EndpointTestState::HandshakeRefused => refused(format!("{deck} turned {this} away.")),
        EndpointTestState::DeckNotAnswering => format!(
            "The ssh connection to {deck} works, but nothing is listening on its daemon socket over there. Start DOT Deck on that machine, then test again."
        ),
        EndpointTestState::HostUnreachable => format!("ssh could not reach {deck}."),
        EndpointTestState::HostKeyUnverified => format!(
            "This machine has not verified {deck}'s host key. Run the command below once in a terminal, then test again."
        ),
        EndpointTestState::AuthFailed => {
            format!("ssh reached {deck} and the login was refused. Check the user and the key.")
        }
        EndpointTestState::TransportFailed => {
            format!("The ssh tunnel to {deck} could not be established.")
        }
        EndpointTestState::SshUnavailable => {
            "No ssh program was found on this machine, so no remote daemon can be reached. Install an OpenSSH client.".to_string()
        }
        EndpointTestState::NoRemoteSocket => format!(
            "{deck} has no daemon socket path yet, and this test could not discover one."
        ),
        EndpointTestState::UnknownDeck => {
            "That daemon is no longer in this settings document.".to_string()
        }
    }
}

/// [`message_for`]'s sentence for [`EndpointTestState::DeckNotAnswering`] when
/// the connection was made and the wait for an answer ran out: something is
/// listening there, so "nothing is listening" would send the user to start a
/// daemon that is already running and stuck.
pub fn unanswered_message(deck: &str, waited: std::time::Duration) -> String {
    format!(
        "ssh reached {deck}, but the daemon there did not answer within {} seconds. It may be stuck. Restart it on that machine, then test again.",
        waited.as_secs()
    )
}

/// Classify a `Hello` reply the way the desktop's handshake classifier
/// (`classify_handshake` and `contract_refusal`) does, minus its
/// build-mismatch override, which a CLI has no use for: a refused `Hello` is
/// [`EndpointTestState::HandshakeRefused`], another wire version
/// [`EndpointTestState::ProtocolRefused`], a diverged set of declared
/// contract breaks [`EndpointTestState::ContractDiffers`], and anything else
/// [`EndpointTestState::Reachable`]. An undeclared set is not a refusal, as in
/// the app.
pub fn state_from_hello(resp: &AttachResponse) -> EndpointTestState {
    if !resp.ok {
        return EndpointTestState::HandshakeRefused;
    }
    if resp.server_version != Some(PROTOCOL_VERSION) {
        return EndpointTestState::ProtocolRefused;
    }
    match compare_contract_breaks(resp.contract_breaks.as_deref()) {
        ContractComparison::Diverged { .. } => EndpointTestState::ContractDiffers,
        ContractComparison::Undeclared | ContractComparison::Agreed => EndpointTestState::Reachable,
    }
}

/// The technical facts behind a handshake verdict, for the line a user reads
/// only when they want to know more: the daemon's own reason for a refusal,
/// both protocol numbers, the declared breaks that differ, and both build
/// stamps. Every byte the daemon sent is scrubbed of control and bidi
/// characters.
fn hello_detail(resp: &AttachResponse) -> String {
    let scrub = |text: &str| shown_text(text, false);
    let mut parts = Vec::new();
    if !resp.ok {
        parts.push(format!(
            "The daemon's reply: {}.",
            resp.error
                .as_deref()
                .map(scrub)
                .unwrap_or_else(|| "it rejected Hello without a reason".to_string())
        ));
    } else if resp.server_version != Some(PROTOCOL_VERSION) {
        parts.push(format!(
            "This deck speaks protocol {PROTOCOL_VERSION}; the daemon reports {}.",
            resp.server_version
                .map(|version| format!("protocol {version}"))
                .unwrap_or_else(|| "no protocol version".to_string())
        ));
    } else if let ContractComparison::Diverged {
        peer_lacks,
        this_build_lacks,
    } = compare_contract_breaks(resp.contract_breaks.as_deref())
    {
        if !peer_lacks.is_empty() {
            parts.push(format!(
                "The daemon lacks these declared compatibility breaks: {}.",
                scrub(&peer_lacks.join(", "))
            ));
        }
        if !this_build_lacks.is_empty() {
            parts.push(format!(
                "This deck lacks these declared compatibility breaks: {}.",
                scrub(&this_build_lacks.join(", "))
            ));
        }
    }
    parts.push(format!(
        "Builds: this deck {}, daemon {}.",
        crate::build_id::local_build_id(),
        resp.build_version
            .as_deref()
            .map(scrub)
            .unwrap_or_else(|| "unreported".to_string())
    ));
    parts.join(" ")
}

/// Classify a transport failure into one of the named states, with the remedy
/// where there is one (PRD #741 M10).
///
/// Pure over the TYPED error, so every arm is reachable from a test without an
/// ssh binary, and so a verdict is never re-derived from the flattened,
/// scrubbed string (PRD #741 final audit **F3**).
pub fn state_from_tunnel_error(
    error: &crate::remote_tunnel::TunnelError,
) -> (EndpointTestState, Option<String>) {
    use crate::remote::SshError;
    use crate::remote_tunnel::TunnelError;
    match error {
        TunnelError::SshNotFound { .. } | TunnelError::SshPathNotAbsolute { .. } => {
            (EndpointTestState::SshUnavailable, None)
        }
        // The ssh connection came up and the forward did not. Either nothing is
        // listening on the remote socket path, or the path is wrong — both of
        // which are things about the deck over there rather than about ssh.
        TunnelError::ForwardTimeout { .. } | TunnelError::ForwardFailed { .. } => {
            (EndpointTestState::DeckNotAnswering, None)
        }
        TunnelError::Ssh { source, .. } => match source {
            SshError::HostKeyVerificationFailed { remedy, .. } => (
                EndpointTestState::HostKeyUnverified,
                Some(crate::deck_list::hide_credentials(remedy)),
            ),
            SshError::ConnectionRefused { .. } => (EndpointTestState::HostUnreachable, None),
            SshError::AuthFailed { .. } => (EndpointTestState::AuthFailed, None),
            SshError::Io { .. } | SshError::Other { .. } => {
                (EndpointTestState::TransportFailed, None)
            }
        },
        // Everything else is this machine failing to prepare a tunnel: a socket
        // path the OS or ssh could not use, a config that would not write, a
        // spawn that failed. None of it says anything about the far host.
        _ => (EndpointTestState::TransportFailed, None),
    }
}

/// Why [`discover_socket`] could not produce a socket path. `detail` is ssh's
/// own words, scrubbed of control and bidi characters.
#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryFailure {
    pub state: EndpointTestState,
    pub remedy: Option<String>,
    pub detail: Option<String>,
}

/// The socket path a discovery probe printed: the LAST non-empty line of its
/// stdout, validated as a [`crate::remote_tunnel::RemoteSocketPath`]. The probe
/// prints exactly one line; anything before it (a login banner, a shell that
/// echoes) is ignored, and a last line that is not a valid path is no path.
pub fn socket_from_probe_stdout(stdout: &str) -> Option<crate::remote_tunnel::RemoteSocketPath> {
    let line = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    crate::remote_tunnel::RemoteSocketPath::parse(line).ok()
}

/// Ask the far host where its deck listens: one bounded ssh exec of
/// [`crate::remote_tunnel::REMOTE_SOCKET_PROBE`], through the same generated
/// config and forced options as the tunnel. Blocking; the desktop runs it on a
/// blocking worker.
///
/// A non-zero exit or unusable output is not folded into a generic failure:
/// ssh's own stderr is classified exactly as the tunnel's is, so a host-key
/// problem discovered here reads the same as one discovered a step later.
#[cfg(unix)]
pub fn discover_socket(
    ssh: &crate::remote_tunnel::SshProgram,
    destination: &crate::remote_tunnel::SshDestination,
) -> Result<crate::remote_tunnel::RemoteSocketPath, DiscoveryFailure> {
    use crate::remote_tunnel::{
        ProbeConfig, REMOTE_SOCKET_PROBE, TunnelError, remote_command_args, run_probe,
    };

    let probe = ProbeConfig::create().and_then(|config| {
        let args = remote_command_args(destination, config.path(), REMOTE_SOCKET_PROBE);
        run_probe(ssh, &args)
    });
    let output = match probe {
        Ok(output) => output,
        Err(error) => {
            let (state, remedy) = state_from_tunnel_error(&error);
            return Err(DiscoveryFailure {
                state,
                remedy,
                detail: Some(shown_text(&error.to_string(), false)),
            });
        }
    };

    if output.status == Some(0)
        && !output.truncated
        && let Some(socket) = socket_from_probe_stdout(&output.stdout)
    {
        return Ok(socket);
    }

    // Nothing usable came back. Classify what ssh said rather than reporting
    // "discovery failed", because the reason is almost always the connection.
    let target = destination.ssh_target();
    let classified = crate::remote::classify_ssh_error_with_remedy(
        &target,
        &output.stderr,
        &destination.host_key_remedy(),
    );
    let detail = output.stderr_text();
    let detail = (!detail.is_empty()).then(|| shown_text(&detail, false));
    let (state, remedy) = state_from_tunnel_error(&TunnelError::Ssh {
        deck: destination.describe(),
        source: classified,
    });
    // `classify_ssh_error` folds anything it cannot name into `Other`, which
    // lands on `TransportFailed`. For a probe that connected and simply printed
    // nothing useful, the honest state is that the row has no socket path and
    // this run could not learn one.
    let state = if state == EndpointTestState::TransportFailed && output.stderr.trim().is_empty() {
        EndpointTestState::NoRemoteSocket
    } else {
        state
    };
    Err(DiscoveryFailure {
        state,
        remedy,
        detail,
    })
}

/// Issue #2663: the socket a Test connection records — the one discovery
/// learned this run, and only when a daemon then answered the handshake at it
/// ([`EndpointTestState::daemon_answered`]), whatever its verdict. Discovery's
/// fallback rungs print a computed path even when nothing listens there, and
/// recording that would store a path no daemon may ever bind. `remote test`
/// and the desktop's Test connection both decide through this, so the two
/// clients record the same paths.
pub fn socket_to_record<T>(discovered: Option<T>, state: EndpointTestState) -> Option<T> {
    discovered.filter(|_| state.daemon_answered())
}

/// What [`record_discovered_socket`] did with a socket `remote test`
/// discovered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocketRecord {
    /// The row now carries the socket.
    Recorded,
    /// The row's route or socket changed while the test ran, so the result
    /// was about another route; nothing was written.
    RouteChanged,
    /// The row is no longer in the deck list; nothing was written.
    Gone,
}

/// Why the deck list refused a socket write: the row moved, or the file
/// could not be read or written.
enum RecordRefusal {
    RouteChanged,
    Config(crate::remote::RemoteConfigError),
}

impl From<crate::remote::RemoteConfigError> for RecordRefusal {
    fn from(error: crate::remote::RemoteConfigError) -> Self {
        Self::Config(error)
    }
}

/// Write `socket` into the row `started` names, as the deck list holds it now:
/// only when the row still has the route `started` had (which includes having
/// no socket), and only into a row that has none, so a probe never overwrites
/// a path the user typed. Run only after a daemon answered the handshake at
/// `socket`.
pub fn record_discovered_socket(
    remotes_path: &Path,
    started: &RemoteEntry,
    socket: &crate::remote_tunnel::RemoteSocketPath,
) -> Result<SocketRecord, crate::remote::RemoteConfigError> {
    let written = crate::deck_list::update_if(
        remotes_path,
        crate::deck_list::DeckRef::Name(&started.name),
        |entry| {
            if entry.same_route(started) && entry.socket.is_none() {
                Ok(())
            } else {
                Err(RecordRefusal::RouteChanged)
            }
        },
        |entry| {
            if entry.socket.is_none() {
                entry.socket = Some(socket.as_str().to_string());
            }
        },
    );
    match written {
        Ok(Some(_)) => Ok(SocketRecord::Recorded),
        Ok(None) => Ok(SocketRecord::Gone),
        Err(RecordRefusal::RouteChanged) => Ok(SocketRecord::RouteChanged),
        Err(RecordRefusal::Config(error)) => Err(error),
    }
}

/// `remote test` could not run at all: the exit-2 cases.
#[derive(Debug, thiserror::Error)]
pub enum RemoteTestError {
    #[error(transparent)]
    Lookup(#[from] crate::connect::RemoteConnectError),
    #[error(
        "Remote '{shown_name}' cannot be tested: {reason}. Fix it in Settings → Daemons or remove it with `dot-agent-deck remote remove {shown_name}`.",
        shown_name = crate::deck_list::shown_field(name)
    )]
    UnusableRow { name: String, reason: String },
}

/// What one `remote test` run found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTestOutcome {
    pub state: EndpointTestState,
    /// Whether the run recorded the daemon's socket in the row.
    pub recorded: bool,
    /// A socket answered but could not be recorded, so the desktop app still
    /// cannot connect to the deck.
    pub record_failed: bool,
}

impl RemoteTestOutcome {
    /// 0 only for a `Reachable` deck whose socket, when one was discovered,
    /// is recorded; 1 for every other state.
    pub fn exit_code(&self) -> u8 {
        if self.state.is_ok() && !self.record_failed {
            0
        } else {
            1
        }
    }
}

/// How long `remote test` waits for the daemon's `Hello` reply, the desktop's
/// own bound for a deck's reply.
const HELLO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// The `ssh` program `remote test` runs: the app's fixed-path resolution
/// ([`crate::remote_tunnel::SshProgram::resolve`]). An `e2e` build also
/// takes an absolute stand-in from `DOT_AGENT_DECK_E2E_SSH_PROGRAM`, so a
/// lane-1 test can play the remote without a real sshd; a release build has
/// no such override.
fn resolve_ssh() -> Result<crate::remote_tunnel::SshProgram, crate::remote_tunnel::TunnelError> {
    #[cfg(feature = "e2e")]
    if let Some(path) = std::env::var_os("DOT_AGENT_DECK_E2E_SSH_PROGRAM") {
        return crate::remote_tunnel::SshProgram::at(std::path::PathBuf::from(path));
    }
    crate::remote_tunnel::SshProgram::resolve()
}

/// What one probe of a remote produced, before it is printed.
#[derive(Debug, Default)]
struct Probe {
    state: Option<EndpointTestState>,
    remedy: Option<String>,
    detail: Option<String>,
    /// How long the run waited for the daemon's answer, when it connected and
    /// that wait ran out ([`unanswered_message`]).
    unanswered: Option<std::time::Duration>,
    /// The socket discovery learned this run, when the row had none.
    discovered: Option<crate::remote_tunnel::RemoteSocketPath>,
    /// The deck was reached, or tried, as a Windows host.
    windows_host: bool,
    /// The deck was reached, or tried, through `daemon proxy-stdio` over
    /// ssh's own stdio rather than a forwarded socket.
    proxied: bool,
    /// A platform tag this run's probe of the host learned, when the row
    /// recorded none (a Windows host only) or one whose shell the host does
    /// not run ([`relearn`]).
    learned_platform: Option<&'static str>,
    /// The deck `where dot-agent-deck.exe` found on a Windows host whose row
    /// records none, and that the proxy ran (PRD #164 review R5). Recorded as
    /// `remote add` records it: beside [`Self::learned_platform`] when the
    /// platform was learned too, and otherwise only when a daemon answered.
    learned_binary: Option<crate::remote::WindowsBinaryPath>,
}

/// Run `remote test <name>` against the deck list at `remotes_path`, printing
/// what it found to `out`.
pub fn run(
    name: &str,
    remotes_path: &Path,
    out: &mut dyn std::io::Write,
) -> Result<RemoteTestOutcome, RemoteTestError> {
    let entry = crate::connect::lookup_remote(name, remotes_path)?;
    let unusable = |reason: String| RemoteTestError::UnusableRow {
        name: name.to_string(),
        reason,
    };
    let destination = crate::deck_list::ssh_destination(&entry).map_err(unusable)?;
    let stored =
        stored_socket(&entry).map_err(|error| unusable(format!("its socket is {error}")))?;
    let deck = destination.describe();
    let probe = probe(name, &entry, &destination, stored);
    Ok(report(name, &entry, &deck, remotes_path, probe, out))
}

/// The row's `socket`, checked for the host it names (PRD #164 review R4).
///
/// A Unix host's is the remote socket path the tunnel forwards, returned for
/// it. A Windows host's is the named pipe its daemon attaches on, which
/// `daemon proxy-stdio` is pointed at through `DOT_AGENT_DECK_ATTACH_SOCKET`
/// on a `cmd.exe` line ([`proxy_stdio_command`]), so it is checked as that
/// line needs, by [`windows_attach_pipe`], and `None` is returned: no tunnel
/// forwards it.
fn stored_socket(
    entry: &RemoteEntry,
) -> Result<Option<crate::remote_tunnel::RemoteSocketPath>, String> {
    let Some(socket) = entry.socket.as_deref() else {
        return Ok(None);
    };
    if entry.host_platform() == crate::remote::HostPlatform::Windows {
        return windows_attach_pipe(socket).map(|_| None);
    }
    crate::remote_tunnel::RemoteSocketPath::parse(socket)
        .map(Some)
        .map_err(|error| error.to_string())
}

/// A Windows row's `socket` as the named pipe `daemon proxy-stdio` is pointed
/// at: `\\.\pipe\` and a name, holding nothing [`crate::remote::cmd_value_is_safe`]
/// refuses (a `"` that would end the quoted value, a `%` or `!` that `cmd.exe`
/// expands there, a control character). The refusal does not repeat the value.
fn windows_attach_pipe(socket: &str) -> Result<&str, String> {
    const PIPE_PREFIX: &str = r"\\.\pipe\";
    let named = socket
        .get(..PIPE_PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(PIPE_PREFIX))
        && socket.len() > PIPE_PREFIX.len();
    if !named {
        return Err(format!(
            "not a named pipe: a Windows host's daemon socket starts with {PIPE_PREFIX}"
        ));
    }
    if !crate::remote::cmd_value_is_safe(socket) {
        return Err(
            "a named pipe holding a `\"`, `%`, `!` or control character, which cmd.exe does not pass on as written"
                .to_string(),
        );
    }
    Ok(socket)
}

/// Point `row` at the platform `tag` a probe of its host learned (PRD #164).
///
/// A row that changes between Windows and Unix loses its `socket`, which
/// names an endpoint of the other kind (a Unix socket path, or a named pipe)
/// that the host does not serve (review R6). A Unix platform drops
/// `windows_binary`, which only a Windows host runs; a Windows one records
/// `binary` when the host's `where dot-agent-deck.exe` found one (review R5)
/// and otherwise keeps what the row had.
fn apply_relearned(
    row: &mut RemoteEntry,
    tag: &str,
    binary: Option<&crate::remote::WindowsBinaryPath>,
) {
    use crate::remote::HostPlatform;
    let was_windows = row.host_platform() == HostPlatform::Windows;
    row.platform = Some(tag.to_string());
    let windows = row.host_platform() == HostPlatform::Windows;
    if windows != was_windows {
        row.socket = None;
    }
    if !windows {
        row.windows_binary = None;
    } else if let Some(binary) = binary {
        row.windows_binary = Some(binary.clone());
    }
}

/// PRD #2662 M9c: `remote test` for a deck in a cluster: read the link's key,
/// start the forward and ask the daemon its `Hello`, as `connect` does, and
/// say how far that got. Exits as [`RemoteTestOutcome::exit_code`].
pub async fn run_cluster(
    deck: &crate::cluster_link::registry::ClusterDeckEntry,
    out: &mut dyn std::io::Write,
) -> u8 {
    // Printed as a deck list shows it (M9b recheck 7).
    let name = &crate::deck_list::shown_field(&deck.name);
    let (state, message, detail) = test_cluster(deck).await;
    let _ = writeln!(out, "remote test {name}: {state:?}");
    let _ = writeln!(out, "{message}");
    if let Some(detail) = detail.filter(|detail| !detail.is_empty()) {
        let _ = writeln!(out, "Details: {detail}");
    }
    if !state.is_ok() {
        return 1;
    }
    let _ = writeln!(
        out,
        "`dot-agent-deck connect {name}` opens it from a terminal."
    );
    0
}

async fn test_cluster(
    deck: &crate::cluster_link::registry::ClusterDeckEntry,
) -> (EndpointTestState, String, Option<String>) {
    let connection = match crate::cluster_link::connection::ClusterConnection::open(deck).await {
        Ok(connection) => connection,
        Err(e) => return (EndpointTestState::TransportFailed, e.to_string(), None),
    };
    let hello = crate::daemon_protocol::AttachRequest::Hello {
        client_version: PROTOCOL_VERSION,
        client_build_version: Some(crate::build_id::local_build_id()),
        follow_on: false,
    };
    let exchange = async {
        let stream = crate::platform::ipc::IpcStream::connect(connection.address()).await?;
        let (mut rd, mut wr) = stream.into_split();
        crate::daemon_client::issue_command(&mut rd, &mut wr, &hello).await
    };
    let silent = |why: String| {
        let target = crate::cluster_deck_cli::Target {
            kubeconfig: deck.kubeconfig.clone(),
            context: deck.context.clone(),
            namespace: deck.namespace.clone(),
            name: deck.name.clone(),
        };
        let shown = target.shown();
        use crate::cluster_deck_cli::shell_quote;
        (
            EndpointTestState::DeckNotAnswering,
            format!(
                "kubectl reaches {}'s pod, but its daemon did not answer. See what its pod says with `dot-agent-deck cluster-deck verify {} --namespace {} --name {}`.{}",
                crate::deck_list::shown_field(&deck.name),
                target.cluster_flags(),
                shell_quote(&shown.namespace),
                shell_quote(&shown.name),
                target
                    .hidden_note()
                    .map(|note| format!(" {note}"))
                    .unwrap_or_default()
            ),
            Some(shown_text(&why, false)),
        )
    };
    match tokio::time::timeout(HELLO_TIMEOUT, exchange).await {
        Ok(Ok(reply)) => {
            let is_cluster = reply.capabilities.as_ref().is_some_and(|caps| {
                caps.iter()
                    .any(|cap| cap == crate::daemon_protocol::CAP_CLUSTER_DECK)
            });
            let state = state_from_hello(&reply);
            if state.is_ok() && !is_cluster {
                return (
                    EndpointTestState::HandshakeRefused,
                    format!(
                        "{} answered, but not as a deck in a cluster.",
                        crate::deck_list::shown_field(&deck.name)
                    ),
                    None,
                );
            }
            (
                state,
                message_for(
                    state,
                    &crate::deck_list::shown_field(&deck.name),
                    None,
                    Speaker::Cli,
                ),
                Some(hello_detail(&reply)),
            )
        }
        Ok(Err(e)) => silent(connection.problem().unwrap_or_else(|| e.to_string())),
        Err(_) => silent(
            connection
                .problem()
                .unwrap_or_else(|| format!("no reply within {} seconds", HELLO_TIMEOUT.as_secs())),
        ),
    }
}

/// Print what `probe` found and record its discovered socket when a daemon
/// answered: the half of [`run`] after the network.
fn report(
    name: &str,
    entry: &RemoteEntry,
    deck: &str,
    remotes_path: &Path,
    probe: Probe,
    out: &mut dyn std::io::Write,
) -> RemoteTestOutcome {
    let state = probe.state.unwrap_or(EndpointTestState::TransportFailed);
    // PRD #2662 M9b (recheck 7): printed as a deck list shows it.
    let name = &crate::deck_list::shown_field(name);

    let _ = writeln!(out, "remote test {name}: {state:?}");
    // `message_for`'s TransportFailed sentence names the tunnel the desktop
    // and a Unix↔Unix test open; a proxied run opens none.
    let message = if probe.proxied && state == EndpointTestState::TransportFailed {
        format!(
            "The deck's daemon on {deck} could not be reached through `dot-agent-deck daemon proxy-stdio` over ssh."
        )
    } else if let Some(waited) = probe.unanswered {
        unanswered_message(deck, waited)
    } else {
        message_for(state, deck, None, Speaker::Cli)
    };
    let _ = writeln!(out, "{message}");
    if let Some(remedy) = &probe.remedy {
        let _ = writeln!(out, "Run: {}", shown_text(remedy, false));
    }
    if let Some(detail) = &probe.detail {
        let _ = writeln!(out, "Details: {}", shown_text(detail, true));
    }

    let mut outcome = RemoteTestOutcome {
        state,
        recorded: false,
        record_failed: false,
    };
    // Before the socket: `record_platform` refuses a row whose route moved,
    // and the route includes the socket this run is about to record. The
    // socket is then recorded into the row as the platform left it, which
    // may have dropped a socket of the other kind.
    let mut started = entry.clone();
    if let Some(platform) = probe.learned_platform {
        let what = match crate::remote::HostPlatform::from_tag(Some(platform)) {
            crate::remote::HostPlatform::Windows => "a Windows host".to_string(),
            _ => format!("a Unix host ({platform})"),
        };
        // Re-check C2: `connect` reads the platform from the row, so a run
        // that could not record it fails, as one whose socket could not be
        // recorded does.
        let what_failed = format!("that {name} is {what}");
        match record_platform(remotes_path, entry, platform, probe.learned_binary.as_ref()) {
            Ok(SocketRecord::Recorded) => {
                apply_relearned(&mut started, platform, probe.learned_binary.as_ref());
                let _ = writeln!(out, "Recorded that {name} is {what}.");
            }
            other => {
                outcome.record_failed = true;
                say_unrecorded(out, name, &what_failed, other);
            }
        }
    } else if let Some(binary) = probe
        .learned_binary
        .as_ref()
        .filter(|_| daemon_answered(state))
    {
        // Review R5, a row already tagged Windows: a test that receives no
        // daemon reply records no binary, so one is recorded only once a
        // daemon answered through it. Re-check C2: `connect` runs the binary
        // the row records, so a run that could not record it fails.
        match record_windows_binary(remotes_path, entry, binary) {
            Ok(SocketRecord::Recorded) => {
                started.windows_binary = Some(binary.clone());
                let _ = writeln!(out, "Recorded the deck at {} for {name}.", binary.as_str());
            }
            other => {
                outcome.record_failed = true;
                let what_failed = format!("the deck at {} for {name}", binary.as_str());
                say_unrecorded(out, name, &what_failed, other);
            }
        }
    }
    if let Some(socket) = socket_to_record(probe.discovered, state) {
        match record_discovered_socket(remotes_path, &started, &socket) {
            Ok(SocketRecord::Recorded) => {
                outcome.recorded = true;
                let _ = writeln!(
                    out,
                    "Recorded the daemon's socket {} for {name}.",
                    socket.as_str()
                );
            }
            Ok(SocketRecord::RouteChanged) => {
                outcome.record_failed = true;
                let _ = writeln!(
                    out,
                    "Did not record the daemon's socket: {name} was changed while the test ran. Run `remote test {name}` again."
                );
            }
            Ok(SocketRecord::Gone) => {
                outcome.record_failed = true;
                let _ = writeln!(
                    out,
                    "Did not record the daemon's socket: {name} was removed while the test ran."
                );
            }
            Err(error) => {
                outcome.record_failed = true;
                let _ = writeln!(
                    out,
                    "Could not record the daemon's socket for {name}: {error}"
                );
            }
        }
    }
    if outcome.exit_code() == 0 {
        if probe.windows_host {
            let _ = writeln!(
                out,
                "`dot-agent-deck connect {name}` reaches it from a terminal; the desktop app cannot reach a Windows deck yet (#2829)."
            );
        } else if cfg!(windows) {
            let _ = writeln!(
                out,
                "`dot-agent-deck connect {name}` reaches it from a terminal."
            );
        } else {
            let _ = writeln!(
                out,
                "{name} is on the desktop app's Dashboard and in Settings → Daemons, and `dot-agent-deck connect {name}` reaches it from a terminal."
            );
        }
    }
    outcome
}

/// Say why `what` (a platform or a deck binary the run learned, naming the
/// row) was not recorded in the row `name`: it moved or went while the test
/// ran, or the deck list could not be read or written.
fn say_unrecorded(
    out: &mut dyn std::io::Write,
    name: &str,
    what: &str,
    result: Result<SocketRecord, crate::remote::RemoteConfigError>,
) {
    let _ = match result {
        Ok(SocketRecord::Recorded) => Ok(()),
        Ok(SocketRecord::RouteChanged) => writeln!(
            out,
            "Did not record {what}: {name} was changed while the test ran. Run `remote test {name}` again."
        ),
        Ok(SocketRecord::Gone) => writeln!(
            out,
            "Did not record {what}: {name} was removed while the test ran."
        ),
        Err(error) => writeln!(out, "Could not record {what}: {error}"),
    };
}

/// Whether a daemon answered the `Hello`, whatever it then said.
fn daemon_answered(state: EndpointTestState) -> bool {
    matches!(
        state,
        EndpointTestState::Reachable
            | EndpointTestState::HandshakeRefused
            | EndpointTestState::ProtocolRefused
            | EndpointTestState::ContractDiffers
    )
}

/// Write the deck a Windows host's `where dot-agent-deck.exe` found into the
/// row `started` names, through the same locked editor as the socket, and
/// only while the row still has the route and platform `started` had and
/// records no binary (review R5). Every other key and comment is kept.
fn record_windows_binary(
    remotes_path: &Path,
    started: &RemoteEntry,
    binary: &crate::remote::WindowsBinaryPath,
) -> Result<SocketRecord, crate::remote::RemoteConfigError> {
    let written = crate::deck_list::update_if(
        remotes_path,
        crate::deck_list::DeckRef::Name(&started.name),
        |entry| {
            if entry.same_route(started)
                && entry.platform == started.platform
                && entry.windows_binary.is_none()
            {
                Ok(())
            } else {
                Err(RecordRefusal::RouteChanged)
            }
        },
        |entry| entry.windows_binary = Some(binary.clone()),
    );
    match written {
        Ok(Some(_)) => Ok(SocketRecord::Recorded),
        Ok(None) => Ok(SocketRecord::Gone),
        Err(RecordRefusal::RouteChanged) => Ok(SocketRecord::RouteChanged),
        Err(RecordRefusal::Config(error)) => Err(error),
    }
}

/// Write the host platform a probe learned into the row `started` names,
/// through the same locked editor as the socket, and only while the row still
/// has the route and the platform `started` had, as [`apply_relearned`]
/// changes it: a socket of the other kind and a Unix host's `windows_binary`
/// go, a Windows host's found `binary` is recorded, and every other key and
/// comment is kept.
fn record_platform(
    remotes_path: &Path,
    started: &RemoteEntry,
    platform: &str,
    binary: Option<&crate::remote::WindowsBinaryPath>,
) -> Result<SocketRecord, crate::remote::RemoteConfigError> {
    let written = crate::deck_list::update_if(
        remotes_path,
        crate::deck_list::DeckRef::Name(&started.name),
        |entry| {
            if entry.same_route(started) && entry.platform == started.platform {
                Ok(())
            } else {
                Err(RecordRefusal::RouteChanged)
            }
        },
        |entry| apply_relearned(entry, platform, binary),
    );
    match written {
        Ok(Some(_)) => Ok(SocketRecord::Recorded),
        Ok(None) => Ok(SocketRecord::Gone),
        Err(RecordRefusal::RouteChanged) => Ok(SocketRecord::RouteChanged),
        Err(RecordRefusal::Config(error)) => Err(error),
    }
}

/// Discover (when `stored` is `None`), tunnel and handshake, as the desktop's
/// remote Test connection does.
#[cfg(unix)]
fn tunnel_probe(
    destination: &crate::remote_tunnel::SshDestination,
    stored: Option<crate::remote_tunnel::RemoteSocketPath>,
    ssh: Result<crate::remote_tunnel::SshProgram, crate::remote_tunnel::TunnelError>,
    hello_timeout: std::time::Duration,
) -> Probe {
    use crate::daemon_client::{DaemonClient, RemoteEndpoint};
    use crate::remote_tunnel::{EndpointConnection, RemoteTunnel};

    let mut probe = Probe::default();
    let ssh = match ssh {
        Ok(ssh) => ssh,
        Err(error) => {
            probe.state = Some(EndpointTestState::SshUnavailable);
            probe.detail = Some(shown_text(&error.to_string(), false));
            return probe;
        }
    };
    let socket = match stored {
        Some(socket) => socket,
        None => match discover_socket(&ssh, destination) {
            Ok(socket) => {
                probe.discovered = Some(socket.clone());
                socket
            }
            Err(failure) => {
                probe.state = Some(failure.state);
                probe.remedy = failure.remedy;
                probe.detail = failure.detail;
                return probe;
            }
        },
    };

    let mut endpoint =
        RemoteEndpoint::new(destination.host().clone(), socket).with_port(destination.port());
    if let Some(user) = destination.user() {
        endpoint = endpoint.with_user(user.clone());
    }
    if let Some(key) = destination.key() {
        endpoint = endpoint.with_key(key.clone());
    }
    if let Some(jump) = destination.jump() {
        endpoint = endpoint.with_jump(jump.clone());
    }
    let tunnel = match RemoteTunnel::open(&ssh, &endpoint) {
        Ok(tunnel) => tunnel,
        Err(error) => {
            let (state, remedy) = state_from_tunnel_error(&error);
            probe.state = Some(state);
            probe.remedy = remedy;
            probe.detail = Some(shown_text(&error.to_string(), false));
            return probe;
        }
    };
    let connection = EndpointConnection::Remote(Box::new(tunnel));
    let client = DaemonClient::for_connection(&connection);
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            probe.state = Some(EndpointTestState::TransportFailed);
            probe.detail = Some(format!("could not start the client runtime: {error}"));
            return probe;
        }
    };
    let reply = runtime
        .block_on(async { tokio::time::timeout(hello_timeout, client.hello_response()).await });
    match reply {
        Ok(Ok(resp)) => {
            probe.state = Some(state_from_hello(&resp));
            probe.detail = Some(hello_detail(&resp));
        }
        Ok(Err(error)) => {
            probe.state = Some(EndpointTestState::DeckNotAnswering);
            probe.detail = Some(shown_text(&error.to_string(), false));
        }
        Err(_) => {
            probe.state = Some(EndpointTestState::DeckNotAnswering);
            probe.unanswered = Some(hello_timeout);
            probe.detail = Some(format!(
                "the daemon did not answer within {} seconds",
                hello_timeout.as_secs()
            ));
        }
    }
    drop(connection);
    probe
}

// ---------------------------------------------------------------------------
// Which transport, and `daemon proxy-stdio` (PRD #164)
// ---------------------------------------------------------------------------

/// How `remote test` reaches a deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// The desktop's own `ssh -N -L` tunnel to the remote socket, so the
    /// verdict is the one the desktop's Test connection reaches.
    Tunnel,
    /// `ssh <host> dot-agent-deck daemon proxy-stdio`: the ssh child's stdin
    /// and stdout carry the attach connection, and nothing is forwarded.
    ProxyStdio,
}

/// The transport for a client on Windows (`client_windows`) or not, and a
/// host of `host`'s platform: `daemon proxy-stdio` when either end is Windows,
/// because a Windows end has no Unix socket to forward; the tunnel between two
/// Unix machines, so `remote test` still agrees with the desktop there.
pub fn transport_for(client_windows: bool, host: crate::remote::HostPlatform) -> Transport {
    if client_windows || host == crate::remote::HostPlatform::Windows {
        Transport::ProxyStdio
    } else {
        Transport::Tunnel
    }
}

/// What a `daemon proxy-stdio` run that sent no reply back exited with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyExit {
    /// Exit 3, nothing listening at the host's attach endpoint, or exit 0, a
    /// daemon that closed the connection without answering.
    NotAnswering,
    /// Exit 1: something the host's deck does not trust is at its endpoint.
    Untrusted,
    /// Exit 2 with clap's `unrecognized subcommand`: the host's deck predates
    /// `daemon proxy-stdio`.
    TooOld,
    /// The host's shell could not start the deck: `cmd.exe`'s "is not
    /// recognized" or its missing-path answer, a POSIX shell's 127.
    NoDeck,
    /// Exit 4: the host's deck connected and the relay failed.
    RelayFailed,
    /// Exit 255: ssh itself failed, classified from its stderr.
    Ssh,
    /// Anything else.
    Other,
}

/// Classify a `daemon proxy-stdio` exit status and its stderr.
pub fn classify_proxy_exit(code: Option<i32>, stderr: &str) -> ProxyExit {
    // `cmd.exe /c` exits 1 with each of its two answers for a program it
    // could not start, as the proxy does for an endpoint it does not trust,
    // so the text tells them apart: a path whose folder is missing prints the
    // missing-path line alone, which the proxy's own messages, each prefixed
    // `daemon proxy-stdio:`, never are.
    let cmd_path_missing = stderr
        .lines()
        .any(|line| line.trim() == "The system cannot find the path specified.");
    if stderr.contains("is not recognized as an internal or external command")
        || cmd_path_missing
        || matches!(code, Some(127 | 9009))
    {
        return ProxyExit::NoDeck;
    }
    match code {
        Some(255) => ProxyExit::Ssh,
        Some(0 | 3) => ProxyExit::NotAnswering,
        Some(1) => ProxyExit::Untrusted,
        Some(2) if stderr.contains("unrecognized subcommand") => ProxyExit::TooOld,
        Some(4) => ProxyExit::RelayFailed,
        _ => ProxyExit::Other,
    }
}

/// The state, the remedy and a short note for a [`ProxyExit`] other than
/// [`ProxyExit::Ssh`], which is ssh's own failure and classified as the
/// tunnel's is. `name` is the deck-list name a remedy names.
pub fn state_from_proxy_exit(
    exit: ProxyExit,
    name: &str,
) -> (EndpointTestState, Option<String>, Option<&'static str>) {
    match exit {
        ProxyExit::NotAnswering => (EndpointTestState::DeckNotAnswering, None, None),
        ProxyExit::Untrusted => (
            EndpointTestState::TransportFailed,
            None,
            Some("the remote deck refused its own attach endpoint"),
        ),
        ProxyExit::TooOld => (
            EndpointTestState::TransportFailed,
            Some(format!(
                "dot-agent-deck remote upgrade {}",
                crate::deck_list::shown_field(name)
            )),
            Some("the remote deck is older than `daemon proxy-stdio`"),
        ),
        ProxyExit::NoDeck => (
            EndpointTestState::TransportFailed,
            None,
            Some("no dot-agent-deck was found on the remote host"),
        ),
        ProxyExit::RelayFailed => (
            EndpointTestState::TransportFailed,
            None,
            Some("the remote deck could not relay its daemon's connection"),
        ),
        ProxyExit::Ssh | ProxyExit::Other => (EndpointTestState::TransportFailed, None, None),
    }
}

/// The remote command `remote test` runs for `daemon proxy-stdio` on a host
/// of `host`'s platform.
fn proxy_stdio_command(host: crate::remote::HostPlatform, entry: &RemoteEntry) -> String {
    match host {
        // The binary `remote add` (or a `remote test` that learned the host
        // is Windows) recorded, in `cmd.exe` form, pointed at the row's named
        // pipe when it records one (review R4). A row with no binary runs the
        // one `connect` runs for it, `WINDOWS_DEFAULT_BINARY` (re-check C1).
        // `run` refused a pipe `windows_attach_pipe` does not take, so one that
        // reaches here goes inside the quotes `cmd_line` writes as it is.
        crate::remote::HostPlatform::Windows => {
            let pipe = entry
                .socket
                .as_deref()
                .and_then(|socket| windows_attach_pipe(socket).ok());
            let env: Vec<(&str, &str)> = pipe
                .map(|pipe| ("DOT_AGENT_DECK_ATTACH_SOCKET", pipe))
                .into_iter()
                .collect();
            let binary = entry
                .windows_binary
                .as_ref()
                .map_or(crate::remote::WINDOWS_DEFAULT_BINARY, |binary| {
                    binary.as_str()
                });
            crate::remote::cmd_line(&env, binary, "daemon proxy-stdio")
        }
        crate::remote::HostPlatform::Unix | crate::remote::HostPlatform::Unknown => {
            let env = entry
                .socket
                .as_deref()
                .map(|socket| {
                    format!(
                        "env DOT_AGENT_DECK_ATTACH_SOCKET={} ",
                        crate::remote::shell_word(socket)
                    )
                })
                .unwrap_or_default();
            format!(
                "{env}{} daemon proxy-stdio",
                entry.deck_binary().as_shell_word()
            )
        }
    }
}

/// How long a `daemon proxy-stdio` child may take to exit once its stdin is
/// closed, before it is killed.
const PROXY_EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// The most of a `daemon proxy-stdio` child's stderr kept.
const PROXY_STDERR_CAP: u64 = 64 * 1024;

/// What one `daemon proxy-stdio` exchange produced.
#[derive(Debug, Default)]
struct ProxyRun {
    /// The daemon's reply to the `Hello`, when one came back.
    reply: Option<AttachResponse>,
    /// Why no reply came back, when the exchange failed rather than timed out.
    error: Option<String>,
    /// No reply within the exchange's deadline ([`HELLO_TIMEOUT`] in `remote test`).
    timed_out: bool,
    /// The child's exit status; `None` when it had to be killed.
    status: Option<i32>,
    /// The child's stderr, raw and lossily decoded, capped.
    stderr: String,
}

/// Run `ssh <args>` (the last of `args` being the remote `daemon proxy-stdio`
/// command), send a `Hello` down its stdin and read the reply from its stdout:
/// the client half of the proxy-stdio transport.
///
/// The child is waited on, and killed when it outlives the exchange by more
/// than [`PROXY_EXIT_WAIT`], so no ssh outlives `remote test`. No
/// `HalfCloseOnDrop` is claimed for the child's stdin
/// ([`crate::platform::transport`] says why): closing it is a half-close of the
/// ssh hop, and what the daemon sees depends on the far host's platform.
fn run_proxy_hello(
    ssh: &std::path::Path,
    args: &[String],
    hello_timeout: std::time::Duration,
) -> std::io::Result<ProxyRun> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        use tokio::io::AsyncReadExt as _;
        let mut child = tokio::process::Command::new(ssh)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let (Some(mut stdin), Some(mut stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(std::io::Error::other("the ssh child has no piped stdio"));
        };
        let stderr = tokio::spawn(async move {
            let mut captured = Vec::new();
            let _ = stderr
                .take(PROXY_STDERR_CAP)
                .read_to_end(&mut captured)
                .await;
            if captured.len() as u64 >= PROXY_STDERR_CAP {
                crate::deck_list::drop_cut_word(&mut captured);
            }
            captured
        });
        let hello = crate::daemon_protocol::AttachRequest::Hello {
            client_version: PROTOCOL_VERSION,
            client_build_version: Some(crate::build_id::local_build_id()),
            follow_on: false,
        };
        let exchange = tokio::time::timeout(
            hello_timeout,
            crate::daemon_client::issue_command(&mut stdout, &mut stdin, &hello),
        )
        .await;
        drop(stdin);
        let mut run = ProxyRun::default();
        // Whether this run killed the child. A killed child reports no status:
        // on Windows a process ended by `TerminateProcess` exits 1, which would
        // otherwise read as the deck's own exit 1 (PRD #164).
        let mut killed = false;
        match exchange {
            Ok(Ok(reply)) => run.reply = Some(reply),
            Ok(Err(error)) => run.error = Some(error.to_string()),
            Err(_) => {
                run.timed_out = true;
                if !matches!(child.try_wait(), Ok(Some(_))) {
                    killed = true;
                    let _ = child.start_kill();
                }
            }
        }
        run.status = match tokio::time::timeout(PROXY_EXIT_WAIT, child.wait()).await {
            Ok(Ok(status)) if !killed => status.code(),
            Ok(Ok(_)) => None,
            _ => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                None
            }
        };
        drop(stdout);
        if let Ok(Ok(captured)) = tokio::time::timeout(PROXY_EXIT_WAIT, stderr).await {
            run.stderr = String::from_utf8_lossy(&captured).into_owned();
        }
        Ok(run)
    })
}

/// How long the jump-route check's `ssh -G` may run. It opens no ssh
/// connection, so this bounds the whole configuration-resolution command: reading the config
/// files, canonicalising the host name and any `Match exec` included.
#[cfg_attr(unix, allow(dead_code))]
const JUMP_CHECK_SECS: u64 = 20;

/// Bytes of `ssh -G` output the jump-route check reads; a dump is a few KiB.
#[cfg_attr(unix, allow(dead_code))]
const JUMP_CHECK_CAP: usize = 256 * 1024;

/// Run `ssh -G` with the proxy probe's options, destination and the remote
/// command `remote` the exec it guards runs, and return its dump, or why it
/// could not be read.
#[cfg(not(unix))]
fn proxy_jump_dump(
    ssh: &std::path::Path,
    destination: &crate::remote_tunnel::SshDestination,
    remote: &str,
) -> Result<String, String> {
    let mut command = std::process::Command::new(ssh);
    command.args(crate::remote_tunnel::proxy_jump_check_args(
        destination,
        remote,
    ));
    let capture = crate::remote::run_local_bounded(&mut command, JUMP_CHECK_SECS, JUMP_CHECK_CAP)
        .map_err(|error| format!("`ssh -G` could not be started ({error})"))?;
    if capture.timed_out {
        return Err(format!(
            "`ssh -G` did not finish within {JUMP_CHECK_SECS}s and was stopped"
        ));
    }
    if capture.truncated {
        return Err("`ssh -G` printed more than this check reads".to_string());
    }
    match capture.status.and_then(|status| status.code()) {
        Some(0) => Ok(String::from_utf8_lossy(&capture.stdout).into_owned()),
        Some(code) => Err(format!("`ssh -G` exited with status {code}")),
        None => Err("`ssh -G` ended without an exit status".to_string()),
    }
}

/// Why a proxy probe from a client with no generated ssh config is refused,
/// or `None` when it may run (SEC-1).
///
/// The probe's `-o` options do not reach a `ProxyJump` hop's `ssh`, so a
/// probe through a jump host would hand that host whatever the user's config
/// delegates to it, agent forwarding included. `row_jump` is the jump host
/// the deck's row names; `dump` is the `ssh -G` output for the exec about to
/// run, its remote command included, which shows a jump route the user's own
/// config adds for that exec. A dump that could not be
/// read refuses too: the check failing closed is the point of it.
#[cfg_attr(unix, allow(dead_code))]
fn jump_refusal(row_jump: Option<&str>, dump: Result<String, String>) -> Option<String> {
    let jump = match (row_jump, dump) {
        (Some(jump), _) => jump.to_string(),
        (None, Ok(dump)) => crate::remote_tunnel::resolved_proxy_jump(&dump)?,
        (None, Err(error)) => {
            return Some(format!(
                "could not check whether ssh would go through a jump host, so the test did not run: {error}"
            ));
        }
    };
    Some(format!(
        "this ssh route goes through the jump host {jump}, and from Windows the test does not \
         run through a jump host yet: ssh would not pass the deck's safety options (no agent \
         forwarding, no shared connections) to the jump host's own ssh. Test this deck from \
         Linux or macOS, or reach it without a jump host."
    ))
}

/// The argv for one exec of the remote `command` from a client with no
/// generated ssh config, or why it may not run: SEC-1's jump-route check,
/// resolved with that exec's own remote command, which a user's
/// `Match command` or `Match sessiontype` reads, right before it runs.
#[cfg(not(unix))]
fn checked_exec_args(
    ssh: &std::path::Path,
    destination: &crate::remote_tunnel::SshDestination,
    command: &str,
) -> Result<Vec<String>, String> {
    let row_jump = destination.jump().map(|jump| jump.as_str());
    let dump = match row_jump {
        Some(_) => Err(String::new()),
        None => proxy_jump_dump(ssh, destination, command),
    };
    match jump_refusal(row_jump, dump) {
        Some(refusal) => Err(refusal),
        None => Ok(crate::remote_tunnel::proxy_command_args(
            destination,
            command,
        )),
    }
}

/// Reach the deck over `daemon proxy-stdio` with the `ssh` and the `Hello`
/// deadline given, and classify what came back. A test can stand in for ssh
/// on every platform, Windows included.
fn proxy_probe_with(
    name: &str,
    entry: &RemoteEntry,
    destination: &crate::remote_tunnel::SshDestination,
    host: crate::remote::HostPlatform,
    ssh: Result<crate::remote_tunnel::SshProgram, crate::remote_tunnel::TunnelError>,
    hello_timeout: std::time::Duration,
) -> Probe {
    let mut probe = Probe {
        windows_host: host == crate::remote::HostPlatform::Windows,
        proxied: true,
        ..Probe::default()
    };
    let ssh = match ssh {
        Ok(ssh) => ssh,
        Err(error) => {
            probe.state = Some(EndpointTestState::SshUnavailable);
            probe.detail = Some(shown_text(&error.to_string(), false));
            return probe;
        }
    };
    #[cfg(unix)]
    let config = match crate::remote_tunnel::ProbeConfig::create() {
        Ok(config) => config,
        Err(error) => {
            let (state, remedy) = state_from_tunnel_error(&error);
            probe.state = Some(state);
            probe.remedy = remedy;
            probe.detail = Some(shown_text(&error.to_string(), false));
            return probe;
        }
    };
    // The argv for one exec of `command`, or why it may not run.
    #[cfg(unix)]
    let args_for = |command: &str| -> Result<Vec<String>, String> {
        Ok(crate::remote_tunnel::proxy_command_args(
            destination,
            config.path(),
            command,
        ))
    };
    // SEC-1: each exec is checked for a jump route with its own remote
    // command right before it runs.
    #[cfg(not(unix))]
    let args_for = |command: &str| -> Result<Vec<String>, String> {
        checked_exec_args(ssh.path(), destination, command)
    };
    let refused = |mut probe: Probe, refusal: &str| {
        probe.state = Some(EndpointTestState::TransportFailed);
        probe.detail = Some(shown_text(refusal, false));
        probe
    };

    // Review R5 and re-check C1: a Windows row that records no deck asks the
    // host for one, as `remote add` does, and runs the proxy through what it
    // finds, which `report` records. A path `remote add` would refuse fails
    // the test with its refusal; no deck found, or no answer the test can
    // read, runs the deck `connect` runs for the row, Scoop's default, and
    // records nothing.
    let mut found = entry.clone();
    if host == crate::remote::HostPlatform::Windows && entry.windows_binary.is_none() {
        let args = match args_for(crate::remote::WHERE_DECK) {
            Ok(args) => args,
            Err(refusal) => return refused(probe, &refusal),
        };
        match locate_windows_deck(ssh.path(), &args) {
            DeckLookup::Found(binary) => {
                found.windows_binary = Some(binary.clone());
                probe.learned_binary = Some(binary);
            }
            DeckLookup::Unusable(refusal) => return refused(probe, &refusal),
            DeckLookup::Nothing => {}
        }
    }
    let args = match args_for(&proxy_stdio_command(host, &found)) {
        Ok(args) => args,
        Err(refusal) => return refused(probe, &refusal),
    };

    let run = match run_proxy_hello(ssh.path(), &args, hello_timeout) {
        Ok(run) => run,
        Err(source) => {
            let error = crate::remote_tunnel::TunnelError::Spawn {
                program: ssh.path().to_string_lossy().into_owned(),
                source,
            };
            let (state, remedy) = state_from_tunnel_error(&error);
            probe.state = Some(state);
            probe.remedy = remedy;
            probe.detail = Some(shown_text(&error.to_string(), false));
            return probe;
        }
    };
    #[cfg(unix)]
    drop(config);

    if let Some(reply) = run.reply {
        probe.state = Some(state_from_hello(&reply));
        probe.detail = Some(hello_detail(&reply));
        return probe;
    }
    let stderr = crate::remote::scrub_remote_text(&run.stderr);
    let exit = classify_proxy_exit(run.status, &run.stderr);
    if exit == ProxyExit::Ssh {
        let source = crate::remote::classify_ssh_error_with_remedy(
            &destination.ssh_target(),
            &run.stderr,
            &destination.host_key_remedy(),
        );
        let (state, remedy) = state_from_tunnel_error(&crate::remote_tunnel::TunnelError::Ssh {
            deck: destination.describe(),
            source,
        });
        probe.state = Some(state);
        probe.remedy = remedy;
        probe.detail = (!stderr.is_empty()).then_some(stderr);
        return probe;
    }
    if run.timed_out && run.status.is_none() {
        probe.state = Some(EndpointTestState::DeckNotAnswering);
        probe.unanswered = Some(hello_timeout);
        probe.detail = Some(format!(
            "the daemon did not answer within {} seconds",
            hello_timeout.as_secs()
        ));
        return probe;
    }
    let (state, remedy, note) = state_from_proxy_exit(exit, name);
    probe.state = Some(state);
    probe.remedy = remedy;
    let said = if stderr.is_empty() {
        run.error
            .map(|error| shown_text(&error, false))
            .unwrap_or_default()
    } else {
        stderr
    };
    probe.detail = match (note, said.is_empty()) {
        // PRD #164 re-check 2: cmd.exe could not start the deck, so name the
        // binary it was given and how to get one there.
        _ if exit == ProxyExit::NoDeck && host == crate::remote::HostPlatform::Windows => {
            let tried = found
                .windows_binary
                .as_ref()
                .map_or(crate::remote::WINDOWS_DEFAULT_BINARY, |binary| {
                    binary.as_str()
                });
            let said = if said.is_empty() {
                String::new()
            } else {
                format!(" ({said})")
            };
            Some(format!(
                "the remote host could not start the deck at {tried}{said}. Install the deck on \
                 the host with Scoop, or run `dot-agent-deck remote add` again so it records \
                 where the deck is."
            ))
        }
        (Some(note), true) => Some(note.to_string()),
        (Some(note), false) => Some(format!("{note}: {said}")),
        (None, false) => Some(said),
        (None, true) => None,
    };
    probe
}

/// What [`probe_host_platform`] learned about a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostProbe {
    /// `uname -s -m` named a platform the deck runs on as Unix, with its tag.
    Unix(&'static str),
    /// A Windows host whose ssh shell is `cmd.exe`, with its platform tag.
    Windows(&'static str),
    /// A Windows host whose ssh shell is PowerShell.
    PowerShell,
    /// Neither probe said.
    Unknown,
}

/// What one of [`probe_host_platform`]'s execs on the host produced.
#[derive(Debug)]
struct HostExec {
    /// `None` when the deadline killed it.
    status: Option<i32>,
    /// Captured stdout, lossily decoded. Remote-controlled.
    stdout: String,
    /// The deadline fired.
    timed_out: bool,
}

/// Ask the host what it is: `uname -s -m` first, so a Unix host costs one
/// round trip as it always has, then, when that names no Unix platform,
/// [`crate::remote::WINDOWS_PLATFORM_PROBE`]. Each is one bounded ssh exec,
/// [`host_exec`]: `run` is that exec, and answers `Ok(None)` for one that
/// could not run and `Err` with the refusal for one that may not (a Windows
/// client's jump check, SEC-1), which ends the probe there.
fn probe_host_platform(
    mut run: impl FnMut(&str) -> Result<Option<HostExec>, String>,
) -> Result<HostProbe, String> {
    match run("uname -s -m")? {
        Some(output)
            if output.status == Some(0) && !crate::remote::uname_names_windows(&output.stdout) =>
        {
            return Ok(match crate::remote::detect_platform(&output.stdout) {
                Some(tag) => HostProbe::Unix(tag),
                None => HostProbe::Unknown,
            });
        }
        // ssh itself failed: the second probe would fail the same way.
        Some(output) if output.status == Some(255) || output.timed_out => {
            return Ok(HostProbe::Unknown);
        }
        Some(_) => {}
        None => return Ok(HostProbe::Unknown),
    }
    Ok(match run(crate::remote::WINDOWS_PLATFORM_PROBE)? {
        Some(output) if output.status == Some(0) => {
            match crate::remote::detect_windows_platform(&output.stdout) {
                crate::remote::WindowsProbe::Cmd(tag) => HostProbe::Windows(tag),
                crate::remote::WindowsProbe::PowerShell => HostProbe::PowerShell,
                crate::remote::WindowsProbe::Other => HostProbe::Unknown,
            }
        }
        _ => HostProbe::Unknown,
    })
}

/// One bounded exec of the remote `command` for [`probe_host_platform`],
/// through the same generated config as discovery.
#[cfg(unix)]
fn host_exec(
    ssh: &crate::remote_tunnel::SshProgram,
    destination: &crate::remote_tunnel::SshDestination,
    command: &str,
) -> Result<Option<HostExec>, String> {
    use crate::remote_tunnel::{ProbeConfig, remote_command_args, run_probe};
    let output = ProbeConfig::create().and_then(|config| {
        run_probe(
            ssh,
            &remote_command_args(destination, config.path(), command),
        )
    });
    Ok(output.ok().map(|output| HostExec {
        status: output.status,
        stdout: output.stdout,
        timed_out: output.timed_out,
    }))
}

/// One bounded exec of the remote `command` for [`probe_host_platform`], from
/// a client with no generated ssh config: over the proxy probe's options,
/// after SEC-1's jump check for this exec ([`checked_exec_args`]), and bounded
/// as [`locate_windows_deck`]'s exec is.
#[cfg(not(unix))]
fn host_exec(
    ssh: &crate::remote_tunnel::SshProgram,
    destination: &crate::remote_tunnel::SshDestination,
    command: &str,
) -> Result<Option<HostExec>, String> {
    let args = checked_exec_args(ssh.path(), destination, command)?;
    let mut exec = std::process::Command::new(ssh.path());
    exec.args(&args);
    let Ok(capture) = crate::remote::run_local_bounded(&mut exec, WHERE_DECK_SECS, WHERE_DECK_CAP)
    else {
        return Ok(None);
    };
    Ok(Some(HostExec {
        status: capture.status.and_then(|status| status.code()),
        stdout: String::from_utf8_lossy(&capture.stdout).into_owned(),
        timed_out: capture.timed_out,
    }))
}

/// What [`locate_windows_deck`] found.
#[derive(Debug)]
enum DeckLookup {
    /// The deck's path, as `remote add` records it.
    Found(crate::remote::WindowsBinaryPath),
    /// A path `remote add` refuses, with its refusal.
    Unusable(String),
    /// Nothing usable: the exec could not start, timed out, printed more than
    /// [`WHERE_DECK_CAP`] or exited non-zero, or found no deck.
    Nothing,
}

/// The deck on a Windows host, as `remote add` finds it: `ssh <args>`
/// running [`crate::remote::WHERE_DECK`], over the same options as the proxy
/// probe, read by [`crate::remote::windows_binary_from_where`] (review R5,
/// re-check C1).
fn locate_windows_deck(ssh: &std::path::Path, args: &[String]) -> DeckLookup {
    let mut command = std::process::Command::new(ssh);
    command.args(args);
    let Ok(capture) =
        crate::remote::run_local_bounded(&mut command, WHERE_DECK_SECS, WHERE_DECK_CAP)
    else {
        return DeckLookup::Nothing;
    };
    if capture.timed_out || capture.truncated || capture.status.and_then(|s| s.code()) != Some(0) {
        return DeckLookup::Nothing;
    }
    match crate::remote::windows_binary_from_where(&String::from_utf8_lossy(&capture.stdout)) {
        Ok(binary) => DeckLookup::Found(binary),
        Err(error @ crate::remote::RemoteAddError::UnusableWindowsBinary { .. }) => {
            DeckLookup::Unusable(error.to_string())
        }
        Err(_) => DeckLookup::Nothing,
    }
}

/// How long [`locate_windows_deck`]'s exec, and a Windows client's
/// [`host_exec`], may run.
const WHERE_DECK_SECS: u64 = 20;
/// The most of its output [`locate_windows_deck`], and a Windows client's
/// [`host_exec`], reads.
const WHERE_DECK_CAP: usize = 64 * 1024;

/// What `remote test` says about a Windows host whose ssh shell is PowerShell.
pub const POWERSHELL_HOST_NOTE: &str = "the host is Windows with PowerShell as its ssh shell, and DOT Deck needs cmd.exe there: remove the DefaultShell value under HKLM\\SOFTWARE\\OpenSSH on the host, or set it to C:\\Windows\\System32\\cmd.exe";

/// What a probe of the host says to do about the platform its row records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Relearned {
    /// The host is what the row says, or the probe could not tell: the
    /// failure stands and nothing is written.
    Nothing,
    /// A Windows host whose ssh shell is PowerShell: the failure stands, with
    /// a note saying how to switch it to `cmd.exe`.
    PowerShell,
    /// The host runs another shell than the row's platform implies: record
    /// this platform and tag, and try again over the transport it picks.
    Platform(crate::remote::HostPlatform, &'static str),
}

/// Compare the platform a row records with what a probe of its host found
/// (PRD #164). Only a change of shell counts: a Windows host recorded as
/// Unix or recording nothing, or a Unix host recorded as Windows. A Unix host
/// whose row records no platform is not written, and a different Unix tag
/// (another chip) changes no command line `remote test` sends, so neither is
/// relearned here.
fn relearn(recorded: crate::remote::HostPlatform, probed: HostProbe) -> Relearned {
    use crate::remote::HostPlatform;
    match (recorded, probed) {
        (_, HostProbe::PowerShell) => Relearned::PowerShell,
        (HostPlatform::Windows, HostProbe::Unix(tag)) => {
            Relearned::Platform(HostPlatform::Unix, tag)
        }
        (HostPlatform::Unix | HostPlatform::Unknown, HostProbe::Windows(tag)) => {
            Relearned::Platform(HostPlatform::Windows, tag)
        }
        _ => Relearned::Nothing,
    }
}

/// Reach the deck the way its row and this client call for
/// ([`transport_for`]). When that fails at the transport, or a tunnel to the
/// socket the row recorded finds no daemon answering (review R6), the client
/// probes the host ([`probe_host_platform`]); a host whose shell is not the
/// one the row's platform implies ([`relearn`]) is tried once more over the
/// transport its real platform picks, as [`apply_relearned`] changes the row
/// (a Windows host's proxy probe asks it for its deck,
/// [`locate_windows_deck`]), and that platform is recorded. A row recording no
/// platform is tried as a Unix host first. A Windows client does the same,
/// with each exec, the host probe's included, jump-checked first (SEC-1).
fn probe(
    name: &str,
    entry: &RemoteEntry,
    destination: &crate::remote_tunnel::SshDestination,
    stored: Option<crate::remote_tunnel::RemoteSocketPath>,
) -> Probe {
    probe_with(
        name,
        entry,
        destination,
        stored,
        resolve_ssh(),
        HELLO_TIMEOUT,
    )
}

/// [`probe`] with the `ssh` it runs and the `Hello` deadline given, as
/// [`proxy_probe_with`] is for one proxy probe, so a test can stand in for
/// ssh on every platform, Windows included.
fn probe_with(
    name: &str,
    entry: &RemoteEntry,
    destination: &crate::remote_tunnel::SshDestination,
    stored: Option<crate::remote_tunnel::RemoteSocketPath>,
    ssh: Result<crate::remote_tunnel::SshProgram, crate::remote_tunnel::TunnelError>,
    hello_timeout: std::time::Duration,
) -> Probe {
    let host = entry.host_platform();
    let attempt =
        |row: &RemoteEntry,
         stored: Option<crate::remote_tunnel::RemoteSocketPath>,
         ssh: Result<crate::remote_tunnel::SshProgram, crate::remote_tunnel::TunnelError>| {
            let host = row.host_platform();
            #[cfg(unix)]
            if transport_for(cfg!(windows), host) == Transport::Tunnel {
                return tunnel_probe(destination, stored, ssh, hello_timeout);
            }
            let _ = stored;
            proxy_probe_with(name, row, destination, host, ssh, hello_timeout)
        };
    let ssh = match ssh {
        Ok(ssh) => ssh,
        // No ssh to run: the attempt says so, and there is nothing to probe
        // the host with.
        Err(error) => return attempt(entry, stored, Err(error)),
    };
    // Review R6: a local forward can come up before the remote socket has
    // been checked, because ssh binds the local end before the host is asked
    // for the channel; a Windows host refuses that channel only when the
    // Hello uses it, which reads as a deck not answering.
    let tunnel_to_recorded_socket =
        cfg!(unix) && transport_for(cfg!(windows), host) == Transport::Tunnel && stored.is_some();
    let mut first = attempt(entry, stored.clone(), Ok(ssh.clone()));
    let relearnable = match first.state {
        Some(EndpointTestState::TransportFailed | EndpointTestState::NoRemoteSocket) => true,
        Some(EndpointTestState::DeckNotAnswering) => tunnel_to_recorded_socket,
        _ => false,
    };
    if !relearnable {
        return first;
    }
    let probed = match probe_host_platform(|command| host_exec(&ssh, destination, command)) {
        Ok(probed) => probed,
        // SEC-1: an exec of the host probe the jump check refused never ran,
        // and the test fails with why.
        Err(refusal) => {
            first.state = Some(EndpointTestState::TransportFailed);
            first.remedy = None;
            first.detail = Some(shown_text(&refusal, false));
            return first;
        }
    };
    match relearn(host, probed) {
        Relearned::Nothing => first,
        Relearned::PowerShell => {
            first.detail = Some(match first.detail.take() {
                Some(detail) => format!("{POWERSHELL_HOST_NOTE} ({detail})"),
                None => POWERSHELL_HOST_NOTE.to_string(),
            });
            first
        }
        Relearned::Platform(_, tag) => {
            let mut relearned = entry.clone();
            apply_relearned(&mut relearned, tag, None);
            // A socket the row recorded names an endpoint of the platform it
            // no longer has.
            let stored = stored.filter(|_| relearned.socket.is_some());
            let mut retried = attempt(&relearned, stored, Ok(ssh));
            retried.learned_platform = Some(tag);
            retried
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon_protocol::{CONTRACT_BREAKS, RunningAgentsSummary};

    fn hello() -> AttachResponse {
        let mut reply = AttachResponse::hello(PROTOCOL_VERSION)
            .with_running_agents(RunningAgentsSummary::default());
        reply.contract_breaks = Some(CONTRACT_BREAKS.iter().map(|s| s.to_string()).collect());
        reply
    }

    /// Issue #2663: the CLI's handshake ladder, over the replies the desktop's
    /// classifier distinguishes: an accepted `Hello` of this protocol with the
    /// same declared breaks is Reachable, a refused one HandshakeRefused,
    /// another protocol ProtocolRefused, a diverged set of declared breaks
    /// ContractDiffers, and a daemon that declares none is not refused.
    #[test]
    fn state_from_hello_follows_the_desktops_ladder() {
        assert_eq!(state_from_hello(&hello()), EndpointTestState::Reachable);

        let mut refused = hello();
        refused.ok = false;
        refused.error = Some("busy".into());
        assert_eq!(
            state_from_hello(&refused),
            EndpointTestState::HandshakeRefused
        );

        let mut other_protocol = hello();
        other_protocol.server_version = Some(PROTOCOL_VERSION + 1);
        assert_eq!(
            state_from_hello(&other_protocol),
            EndpointTestState::ProtocolRefused
        );
        let mut no_protocol = hello();
        no_protocol.server_version = None;
        assert_eq!(
            state_from_hello(&no_protocol),
            EndpointTestState::ProtocolRefused
        );

        let mut diverged = hello();
        diverged
            .contract_breaks
            .as_mut()
            .unwrap()
            .push("9999-a-break-from-the-future".into());
        assert_eq!(
            state_from_hello(&diverged),
            EndpointTestState::ContractDiffers
        );
        let detail = hello_detail(&diverged);
        assert!(
            detail.contains(
                "This deck lacks these declared compatibility breaks: 9999-a-break-from-the-future."
            ),
            "{detail}"
        );

        let mut undeclared = hello();
        undeclared.contract_breaks = None;
        assert_eq!(state_from_hello(&undeclared), EndpointTestState::Reachable);
    }

    /// The detail line scrubs every byte the daemon sent of control and bidi
    /// characters, and names both protocol numbers.
    #[test]
    fn hello_detail_names_the_protocols_and_scrubs_the_daemons_bytes() {
        let mut other = hello();
        other.server_version = Some(PROTOCOL_VERSION + 1);
        other.build_version = Some("0.1\x1b[31m\u{202e}".into());
        let detail = hello_detail(&other);
        assert!(
            detail.contains(&format!(
                "This deck speaks protocol {PROTOCOL_VERSION}; the daemon reports protocol {}.",
                PROTOCOL_VERSION + 1
            )),
            "{detail}"
        );
        assert!(
            !detail.contains('\x1b') && !detail.contains('\u{202e}'),
            "{detail:?}"
        );
    }

    /// The CLI's sentences call it "this deck", the app's "this app", and a
    /// handshake sentence the app's classifier wrote replaces the default.
    #[test]
    fn message_for_speaks_for_the_client_that_asks() {
        assert_eq!(
            message_for(EndpointTestState::Reachable, "dev@box", None, Speaker::App),
            "dev@box answered and is compatible with this app."
        );
        assert_eq!(
            message_for(EndpointTestState::Reachable, "dev@box", None, Speaker::Cli),
            "dev@box answered and is compatible with this deck."
        );
        assert_eq!(
            message_for(
                EndpointTestState::ProtocolRefused,
                "dev@box",
                Some("The daemon is older."),
                Speaker::App
            ),
            "The daemon is older."
        );
    }

    /// The discovery probe's socket is its last non-empty line, validated: a
    /// banner before it is ignored, and a last line that is not a path is no
    /// path.
    #[test]
    fn the_discovered_socket_is_the_last_line_validated() {
        assert_eq!(
            socket_from_probe_stdout("Welcome!\n/run/user/1000/dot-agent-deck-attach.sock\n\n")
                .map(|s| s.as_str().to_string()),
            Some("/run/user/1000/dot-agent-deck-attach.sock".to_string())
        );
        assert_eq!(socket_from_probe_stdout(""), None);
        assert_eq!(
            socket_from_probe_stdout("/ok.sock\nnot a path; rm -rf ~\n"),
            None
        );
    }

    /// A scrubbed detail cannot promote a failure into a host-key verdict: the
    /// classification follows the typed `SshError`, never the flattened text
    /// (PRD #741 final audit F3; moved with the function from the desktop).
    #[cfg(unix)]
    #[test]
    fn a_scrubbed_detail_cannot_promote_a_failure_into_a_host_key_verdict() {
        use crate::remote::SshError;
        use crate::remote_tunnel::TunnelError;

        let error = TunnelError::Ssh {
            deck: "deploy@build-box".into(),
            source: SshError::Other {
                target: "build-box".into(),
                detail: "Host key verification failed.".into(),
            },
        };
        let (state, remedy) = state_from_tunnel_error(&error);
        assert_eq!(state, EndpointTestState::TransportFailed);
        assert!(remedy.is_none());
        assert!(
            error.to_string().contains("Host key verification failed."),
            "the flattened string is exactly what a substring classifier would have matched"
        );
    }

    /// PRD #2662 M9b recheck 2, finding A2: `remote test` on a deck whose host
    /// and jump host hold a token, or a token split by a bidi override in what
    /// ssh said, prints it in no line: not in the reason, not in the command
    /// that accepts the host key, through a tunnel or `daemon proxy-stdio`,
    /// nor when the capture's cap cuts it short. ssh itself is given the host
    /// as written.
    #[cfg(unix)]
    #[test]
    fn a_remote_test_never_prints_a_token_ssh_repeats() {
        use std::os::unix::fs::PermissionsExt as _;
        let token = format!("ghp_{}", "F".repeat(36));
        let mut row = entry("box", None);
        row.host = format!("dev@{token}");
        row.jump_host = Some(token.clone());
        let destination = crate::deck_list::ssh_destination(&row).unwrap();
        let (_dir, registry) = registry_with(vec![row.clone()]);
        // The probes write ssh's generated config under `$XDG_RUNTIME_DIR`,
        // which the test harness points at a path that cannot exist.
        let _g = crate::config::STATE_DIR_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let runtime = crate::test_temp::tempdir().unwrap();
        let before = std::env::var_os("XDG_RUNTIME_DIR");
        // SAFETY: a stated residual, not a proof, as in `config`'s
        // `attach_socket_fallback_is_per_user`: under nextest this process
        // runs one test, and no other thread of it is running here.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", runtime.path()) };
        let split = token.replace("FFFF", "FF\u{202e}FF");
        let capped = |cap: usize| format!("{} {}", "x".repeat(cap - 13), token.repeat(2));
        // The cap falls eight letters after `gap`, which follows the token's
        // first twenty characters.
        let cut_after = |gap: &str| {
            let (first, rest) = token.split_at(20);
            let before = "x".repeat(PROXY_STDERR_CAP as usize - 30);
            format!("{before} {first}{gap}{rest}")
        };
        for said in [
            format!("ssh: Could not resolve hostname\n{token}\nno such host"),
            format!("ssh: Could not resolve hostname {split}: no such host"),
            format!("{token}: Host key verification failed."),
            // `remote_tunnel`'s probe and the proxy's child keep as much.
            capped(PROXY_STDERR_CAP as usize),
            // M9b recheck 3, finding B1: a tab or a carriage return inside
            // the token ends no word.
            cut_after("\t"),
            cut_after("\r"),
        ] {
            let dir = crate::test_temp::tempdir().unwrap();
            let (words, args) = (dir.path().join("said"), dir.path().join("args"));
            std::fs::write(&words, &said).unwrap();
            let program = dir.path().join("ssh");
            crate::test_isolation::write_script(
                &program,
                format!(
                    "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat '{}' >&2\nexit 255\n",
                    args.display(),
                    words.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            let ssh = crate::remote_tunnel::SshProgram::at(&program).unwrap();
            let Err(found) = discover_socket(&ssh, &destination) else {
                panic!("nothing is discovered");
            };
            let tunnelled = Probe {
                state: Some(found.state),
                remedy: found.remedy,
                detail: found.detail,
                ..Probe::default()
            };
            let proxied = proxy_probe_with(
                "box",
                &row,
                &destination,
                crate::remote::HostPlatform::Unix,
                Ok(ssh),
                HELLO_TIMEOUT,
            );
            assert!(args.exists(), "ssh was run: {tunnelled:?} {proxied:?}");
            for probe in [tunnelled, proxied] {
                let kept = format!("{probe:?}");
                assert!(!kept.contains("FFFF"), "kept as written: {kept}");
                let mut out = Vec::new();
                report(
                    "box",
                    &row,
                    &destination.describe(),
                    &registry,
                    probe,
                    &mut out,
                );
                let shown = String::from_utf8(out).unwrap();
                assert!(!shown.contains("FFFF"), "printed: {shown}");
                assert!(
                    !said.contains("Host key") || shown.contains("Run: ssh -J "),
                    "the command that accepts the key is still named: {shown}"
                );
            }
            let given = std::fs::read_to_string(&args).unwrap();
            assert!(
                given.lines().any(|arg| arg.ends_with(&token)),
                "ssh is given the host as written: {given}"
            );
        }
        // SAFETY: as above; the probes' runtimes are gone.
        unsafe {
            match before {
                Some(before) => std::env::set_var("XDG_RUNTIME_DIR", before),
                None => std::env::remove_var("XDG_RUNTIME_DIR"),
            }
        }
    }

    /// Every transport failure this build can meet maps to a distinct state,
    /// and the host-key one keeps its remedy (moved with the function from the
    /// desktop).
    #[cfg(unix)]
    #[test]
    fn each_transport_failure_is_a_distinct_named_state() {
        use crate::remote::SshError;
        use crate::remote_tunnel::TunnelError;

        let deck = "deploy@build-box".to_string();
        let ssh = |source| TunnelError::Ssh {
            deck: deck.clone(),
            source,
        };

        let (state, remedy) = state_from_tunnel_error(&ssh(SshError::HostKeyVerificationFailed {
            target: deck.clone(),
            remedy: "ssh -J bastion -p 2222 deploy@build-box".into(),
        }));
        assert_eq!(state, EndpointTestState::HostKeyUnverified);
        assert_eq!(
            remedy.as_deref(),
            Some("ssh -J bastion -p 2222 deploy@build-box"),
            "the remedy must name the endpoint the tunnel uses — bastion and port included"
        );
        assert_eq!(
            state_from_tunnel_error(&ssh(SshError::ConnectionRefused {
                host: "build-box".into(),
                port: 22,
                detail: String::new(),
            }))
            .0,
            EndpointTestState::HostUnreachable
        );
        assert_eq!(
            state_from_tunnel_error(&ssh(SshError::AuthFailed {
                target: deck.clone(),
                detail: String::new(),
            }))
            .0,
            EndpointTestState::AuthFailed
        );
        assert_eq!(
            state_from_tunnel_error(&ssh(SshError::Other {
                target: deck.clone(),
                detail: String::new(),
            }))
            .0,
            EndpointTestState::TransportFailed
        );
        assert_eq!(
            state_from_tunnel_error(&TunnelError::ForwardTimeout {
                deck: deck.clone(),
                secs: 10,
                remote: "/run/user/1000/dot-agent-deck-attach.sock".into(),
            })
            .0,
            EndpointTestState::DeckNotAnswering
        );
        assert_eq!(
            state_from_tunnel_error(&TunnelError::SshNotFound {
                searched: "/usr/bin/ssh".into(),
            })
            .0,
            EndpointTestState::SshUnavailable
        );
        assert_eq!(
            state_from_tunnel_error(&TunnelError::SocketPathHasColon {
                path: "/tmp/a:b.sock".into(),
            })
            .0,
            EndpointTestState::TransportFailed
        );
    }

    /// PRD #164: `daemon proxy-stdio` when either end is Windows, the tunnel
    /// between two Unix machines, and a row recording no platform tried as Unix.
    #[test]
    fn transport_for_picks_proxy_stdio_when_either_end_is_windows() {
        use crate::remote::HostPlatform::{Unix, Unknown, Windows};
        assert_eq!(transport_for(false, Unix), Transport::Tunnel);
        assert_eq!(transport_for(false, Unknown), Transport::Tunnel);
        assert_eq!(transport_for(false, Windows), Transport::ProxyStdio);
        for host in [Unix, Unknown, Windows] {
            assert_eq!(transport_for(true, host), Transport::ProxyStdio, "{host:?}");
        }
    }

    /// PRD #164: what a `daemon proxy-stdio` exit says when no reply came.
    #[test]
    fn a_proxy_stdio_exit_maps_onto_the_shared_states() {
        let unrecognized = "error: unrecognized subcommand 'proxy-stdio'\n\nUsage: dot-agent-deck daemon <COMMAND>\n";
        let cmd_missing = "'dot-agent-deck' is not recognized as an internal or external command,\r\noperable program or batch file.\r\n";
        let cases = [
            (
                Some(3),
                "daemon proxy-stdio: no daemon",
                ProxyExit::NotAnswering,
            ),
            (Some(0), "", ProxyExit::NotAnswering),
            (Some(1), "untrusted", ProxyExit::Untrusted),
            (Some(2), unrecognized, ProxyExit::TooOld),
            (Some(2), "error: unexpected argument", ProxyExit::Other),
            (Some(4), "", ProxyExit::RelayFailed),
            (Some(255), "Permission denied (publickey).", ProxyExit::Ssh),
            (Some(1), cmd_missing, ProxyExit::NoDeck),
            (Some(9009), "", ProxyExit::NoDeck),
            (
                Some(127),
                "sh: dot-agent-deck: not found",
                ProxyExit::NoDeck,
            ),
            (None, "", ProxyExit::Other),
        ];
        for (code, stderr, expected) in cases {
            assert_eq!(
                classify_proxy_exit(code, stderr),
                expected,
                "{code:?} {stderr:?}"
            );
        }

        let (state, remedy, _) = state_from_proxy_exit(ProxyExit::TooOld, "sandbox");
        assert_eq!(state, EndpointTestState::TransportFailed);
        assert_eq!(
            remedy.as_deref(),
            Some("dot-agent-deck remote upgrade sandbox")
        );
        assert_eq!(
            state_from_proxy_exit(ProxyExit::NotAnswering, "sandbox").0,
            EndpointTestState::DeckNotAnswering
        );
        for exit in [
            ProxyExit::Untrusted,
            ProxyExit::NoDeck,
            ProxyExit::RelayFailed,
            ProxyExit::Other,
        ] {
            let (state, remedy, _) = state_from_proxy_exit(exit, "sandbox");
            assert_eq!(state, EndpointTestState::TransportFailed, "{exit:?}");
            assert_eq!(remedy, None, "{exit:?}");
        }
    }

    /// cmd.exe's two answers for a deck it could not start: a path whose
    /// folder is missing, and a program it cannot find.
    const CMD_PATH_MISSING: &str = "The system cannot find the path specified.\r\n";
    const CMD_NOT_RECOGNIZED: &str = "'\"C:\\Users\\deck\\scoop\\shims\\dot-agent-deck.exe\"' is not recognized as an internal or external command,\r\noperable program or batch file.\r\n";

    /// PRD #164, re-check 2: cmd.exe's missing-path answer is a deck that
    /// never started, as its "is not recognized" answer is, and not a deck
    /// that refused its own attach endpoint. `cmd.exe /c` exits 1 with each
    /// (measured on Windows CI, below), as the proxy's own refusal does.
    #[test]
    fn a_deck_cmd_could_not_start_is_not_read_as_a_refused_endpoint() {
        let missing = classify_proxy_exit(Some(1), CMD_PATH_MISSING);
        let not_recognized = classify_proxy_exit(Some(1), CMD_NOT_RECOGNIZED);
        assert_ne!(
            missing,
            ProxyExit::Untrusted,
            "cmd.exe's missing-path answer read as the deck refusing its endpoint"
        );
        assert_eq!(
            missing, not_recognized,
            "cmd.exe's two answers for a deck it could not start classify apart"
        );
        let (state, _, note) = state_from_proxy_exit(missing, "sandbox");
        assert_eq!(state, EndpointTestState::TransportFailed);
        assert!(
            !note
                .unwrap_or_default()
                .contains("refused its own attach endpoint"),
            "{note:?}"
        );
    }

    /// PRD #164, re-check 2, the control: `daemon proxy-stdio`'s own exit 1,
    /// with the message it writes for an endpoint it does not trust on Unix
    /// and on Windows, still reads as the deck refusing its endpoint.
    #[test]
    fn the_proxys_own_untrusted_exit_still_reads_as_a_refused_endpoint() {
        for stderr in [
            "daemon proxy-stdio: /home/deck/.local/state/dot-agent-deck/attach.sock is not a trusted daemon endpoint: not a socket\n",
            "daemon proxy-stdio: \\\\.\\pipe\\dot-agent-deck-attach is not a trusted daemon endpoint: Access is denied. (os error 5)\r\n",
        ] {
            let exit = classify_proxy_exit(Some(1), stderr);
            assert_eq!(exit, ProxyExit::Untrusted, "{stderr:?}");
            let (state, _, note) = state_from_proxy_exit(exit, "sandbox");
            assert_eq!(state, EndpointTestState::TransportFailed);
            assert_eq!(
                note,
                Some("the remote deck refused its own attach endpoint")
            );
        }
    }

    /// PRD #164, re-check 2, on real cmd.exe: the proxy line for a row with
    /// no binary, run as an OpenSSH server runs a command (`cmd.exe /c
    /// "<line>"`), with `USERPROFILE` pointing at a folder with no Scoop and
    /// then at one whose `scoop\shims` holds no deck. This pins the answers
    /// the lane-1 Windows-host stand-in gives, exit 1 with each (run
    /// 50396065261 measured 1, not 9009, for "is not recognized" too), and
    /// that both classify alike.
    #[cfg(windows)]
    #[test]
    fn real_cmd_answers_a_missing_deck_as_the_stand_in_does() {
        let line = proxy_stdio_command(crate::remote::HostPlatform::Windows, &entry("box", None));
        let dir = crate::test_temp::tempdir().unwrap();
        let run = |profile: &std::path::Path| {
            let output = crate::remote::as_windows_sshd_runs(&line)
                .env("USERPROFILE", profile)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            eprintln!(
                "USERPROFILE={} line={line:?} exit={:?} stdout={:?} stderr={stderr:?}",
                profile.display(),
                output.status.code(),
                String::from_utf8_lossy(&output.stdout)
            );
            (output.status.code(), stderr)
        };
        let no_scoop = run(&dir.path().join("absent"));
        let shims = dir.path().join("profile");
        std::fs::create_dir_all(shims.join(r"scoop\shims")).unwrap();
        let no_deck = run(&shims);

        assert_eq!(no_scoop.0, Some(1), "{no_scoop:?}");
        assert!(
            no_scoop
                .1
                .contains("The system cannot find the path specified."),
            "{no_scoop:?}"
        );
        assert_eq!(no_deck.0, Some(1), "{no_deck:?}");
        assert!(
            no_deck
                .1
                .contains("is not recognized as an internal or external command"),
            "{no_deck:?}"
        );

        let missing = classify_proxy_exit(no_scoop.0, &no_scoop.1);
        assert_ne!(missing, ProxyExit::Untrusted, "{no_scoop:?}");
        assert_eq!(
            missing,
            classify_proxy_exit(no_deck.0, &no_deck.1),
            "{no_scoop:?} {no_deck:?}"
        );
    }

    /// The remote command: on a Windows host the binary `connect` runs, in
    /// `cmd.exe` form, Scoop's default when the row records none (re-check
    /// C1), and on a Unix host the recorded binary with the recorded socket,
    /// as `connect` and the daemon verbs run it.
    #[test]
    fn the_proxy_stdio_command_is_spelled_for_the_hosts_shell() {
        use crate::remote::HostPlatform;
        let plain = entry("box", None);
        assert_eq!(
            proxy_stdio_command(HostPlatform::Windows, &plain),
            r#""%USERPROFILE%\scoop\shims\dot-agent-deck.exe" daemon proxy-stdio"#
        );
        // A row `remote add` registered runs its recorded binary, in
        // `cmd.exe` form.
        let mut registered = entry("box", None);
        registered.windows_binary = Some(
            crate::remote::WindowsBinaryPath::try_from(
                r"C:\Users\deck\scoop\shims\dot-agent-deck.exe".to_string(),
            )
            .unwrap(),
        );
        assert_eq!(
            proxy_stdio_command(HostPlatform::Windows, &registered),
            r#""C:\Users\deck\scoop\shims\dot-agent-deck.exe" daemon proxy-stdio"#
        );
        assert_eq!(
            proxy_stdio_command(HostPlatform::Unix, &plain),
            "~/.local/bin/dot-agent-deck daemon proxy-stdio"
        );
        let mut recorded = entry("box", Some("/run/user/1000/dot-agent-deck/attach.sock"));
        recorded.binary = Some(
            crate::remote::RemoteBinaryPath::try_from(
                "/opt/homebrew/bin/dot-agent-deck".to_string(),
            )
            .unwrap(),
        );
        assert_eq!(
            proxy_stdio_command(HostPlatform::Unknown, &recorded),
            "env DOT_AGENT_DECK_ATTACH_SOCKET=/run/user/1000/dot-agent-deck/attach.sock /opt/homebrew/bin/dot-agent-deck daemon proxy-stdio"
        );
    }

    /// PRD #164 review R4: a Windows row whose daemon attaches on a named pipe
    /// other than the default records it in `socket`, and the proxy it runs
    /// must reach that daemon: `DOT_AGENT_DECK_ATTACH_SOCKET` set to the pipe,
    /// in `cmd.exe` form, as the Unix arm passes a recorded socket.
    #[test]
    fn a_windows_rows_attach_pipe_reaches_its_proxy_stdio_command() {
        use crate::remote::HostPlatform;
        let pipe = r"\\.\pipe\dot-agent-deck-attach-custom";
        let mut registered = entry("box", Some(pipe));
        let binary = r"C:\Users\deck\scoop\shims\dot-agent-deck.exe";
        registered.windows_binary =
            Some(crate::remote::WindowsBinaryPath::try_from(binary.to_string()).unwrap());
        assert_eq!(
            proxy_stdio_command(HostPlatform::Windows, &registered),
            crate::remote::cmd_line(
                &[("DOT_AGENT_DECK_ATTACH_SOCKET", pipe)],
                binary,
                "daemon proxy-stdio"
            )
        );
        // A row that records no binary runs the one `connect` runs for it,
        // Scoop's default, not `dot-agent-deck` by name (re-check C1).
        assert_eq!(
            proxy_stdio_command(HostPlatform::Windows, &entry("box", Some(pipe))),
            crate::remote::cmd_line(
                &[("DOT_AGENT_DECK_ATTACH_SOCKET", pipe)],
                crate::remote::WINDOWS_DEFAULT_BINARY,
                "daemon proxy-stdio"
            )
        );
        assert_eq!(
            proxy_stdio_command(HostPlatform::Windows, &entry("box", None)),
            crate::remote::cmd_line(
                &[],
                crate::remote::WINDOWS_DEFAULT_BINARY,
                "daemon proxy-stdio"
            )
        );
    }

    /// PRD #164 re-check C2: a probe that reached the deck still fails the
    /// test when the deck list could not take the platform or the binary the
    /// run learned and `connect` needs: the row was removed, re-routed, or
    /// the deck list could not be read back for the write. Each is exit 1,
    /// with no sentence saying `connect` reaches the deck.
    #[test]
    fn a_platform_or_binary_the_test_could_not_record_fails_it() {
        let binary = crate::remote::WindowsBinaryPath::try_from(
            r"C:\Tools\dot-agent-deck\dot-agent-deck.exe".to_string(),
        )
        .unwrap();
        let untagged = entry("box", None);
        let mut tagged = entry("box", None);
        tagged.platform = Some("windows-amd64".to_string());
        let learned_platform = || Probe {
            state: Some(EndpointTestState::Reachable),
            windows_host: true,
            learned_platform: Some("windows-amd64"),
            ..Probe::default()
        };
        let learned_binary = || Probe {
            state: Some(EndpointTestState::Reachable),
            windows_host: true,
            learned_binary: Some(binary.clone()),
            ..Probe::default()
        };
        let rerouted = |row: &RemoteEntry| RemoteEntry {
            host: "dev@elsewhere".to_string(),
            ..row.clone()
        };
        for (what, started, probe) in [
            (
                "the platform",
                &untagged,
                &learned_platform as &dyn Fn() -> Probe,
            ),
            ("the binary", &tagged, &learned_binary),
        ] {
            let gone = registry_with(vec![entry("other", None)]);
            let moved = registry_with(vec![rerouted(started)]);
            let unreadable = crate::test_temp::tempdir().unwrap();
            let directory = unreadable.path().join("remotes.toml");
            std::fs::create_dir(&directory).unwrap();
            for (how, path) in [
                ("the row was removed", gone.1.as_path()),
                ("the row was re-routed", moved.1.as_path()),
                ("the deck list could not be read", directory.as_path()),
            ] {
                let mut out = Vec::new();
                let outcome = report("box", started, "dev@box", path, probe(), &mut out);
                let text = String::from_utf8(out).unwrap();
                assert_eq!(
                    outcome.exit_code(),
                    1,
                    "{what} was not recorded ({how}), yet the test passed:\n{text}"
                );
                assert!(
                    !text.contains("reaches it from a terminal"),
                    "{what} was not recorded ({how}), yet `connect` was promised:\n{text}"
                );
            }
        }
    }

    /// A shell standing in for the ssh child, and the arguments that make it
    /// run `script`: `/bin/sh -c` on Unix, `cmd.exe /c` on Windows.
    fn shell(script: &str) -> (std::path::PathBuf, Vec<String>) {
        #[cfg(windows)]
        {
            let system = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
            (
                std::path::Path::new(&system)
                    .join("System32")
                    .join("cmd.exe"),
                vec!["/c".to_string(), script.to_string()],
            )
        }
        #[cfg(not(windows))]
        {
            ("/bin/sh".into(), vec!["-c".to_string(), script.to_string()])
        }
    }

    /// The client half against a child that is not a deck at all: it exits
    /// without answering, and the run reports its status and stderr, with the
    /// child reaped, on both platforms (`cmd.exe` on Windows).
    #[test]
    fn a_proxy_child_that_exits_without_answering_is_reaped_and_classified() {
        let (program, args) = shell("exit 3");
        let run = run_proxy_hello(&program, &args, HELLO_TIMEOUT).unwrap();
        assert!(run.reply.is_none());
        assert!(!run.timed_out);
        assert_eq!(run.status, Some(3));
        assert_eq!(
            classify_proxy_exit(run.status, &run.stderr),
            ProxyExit::NotAnswering
        );

        #[cfg(windows)]
        let script = "echo error: unrecognized subcommand 'proxy-stdio' 1>&2 & exit 2";
        #[cfg(not(windows))]
        let script = "echo \"error: unrecognized subcommand 'proxy-stdio'\" >&2; exit 2";
        let (program, args) = shell(script);
        let run = run_proxy_hello(&program, &args, HELLO_TIMEOUT).unwrap();
        assert_eq!(run.status, Some(2), "{run:?}");
        assert!(run.stderr.contains("unrecognized subcommand"), "{run:?}");
        assert_eq!(
            classify_proxy_exit(run.status, &run.stderr),
            ProxyExit::TooOld
        );
    }

    /// A child that never answers and never exits is killed once the `Hello`
    /// deadline passes, so no ssh outlives `remote test`.
    #[cfg(unix)]
    #[test]
    fn a_proxy_child_that_never_answers_is_killed() {
        let (program, args) = shell("exec sleep 600");
        let deadline = std::time::Duration::from_millis(300);
        let started = std::time::Instant::now();
        let run = run_proxy_hello(&program, &args, deadline).unwrap();
        assert!(run.timed_out, "{run:?}");
        assert_eq!(run.status, None, "killed, not exited: {run:?}");
        assert!(started.elapsed() < deadline + PROXY_EXIT_WAIT + PROXY_EXIT_WAIT);
    }

    /// PRD #164 item 5 (gap 3): on Windows too, a child that never answers
    /// is killed once the `Hello` deadline passes, and a killed child reports
    /// no status. `TerminateProcess` leaves exit code 1, which read as the
    /// deck's own exit 1 (Untrusted) before the run dropped it. PowerShell is
    /// the child itself, so nothing it started outlives it.
    #[cfg(windows)]
    #[test]
    fn a_proxy_child_that_never_answers_is_killed_on_windows() {
        let system = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let program = std::path::Path::new(&system)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        let args = [
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 600",
        ]
        .map(str::to_string);
        let deadline = std::time::Duration::from_millis(300);
        let started = std::time::Instant::now();
        let run = run_proxy_hello(&program, &args, deadline).unwrap();
        assert!(run.timed_out, "{run:?}");
        assert_eq!(run.status, None, "killed, not exited: {run:?}");
        assert!(started.elapsed() < deadline + PROXY_EXIT_WAIT + PROXY_EXIT_WAIT);
    }

    /// A batch file standing in for a Windows client's `ssh`: it ignores its
    /// arguments, prints `stderr` on its stderr and exits `code`, or never
    /// exits when `code` is `None`. It runs in `cmd.exe` itself with no child
    /// of its own, so a kill leaves nothing holding its pipes.
    #[cfg(windows)]
    fn ssh_stand_in(
        dir: &std::path::Path,
        stderr: &str,
        code: Option<i32>,
    ) -> crate::remote_tunnel::SshProgram {
        let tail = match code {
            Some(code) => format!("@exit /b {code}\r\n"),
            None => ":spin\r\n@goto spin\r\n".to_string(),
        };
        let echo = if stderr.is_empty() {
            String::new()
        } else {
            format!("@echo {stderr} 1>&2\r\n")
        };
        let path = dir.join("ssh.cmd");
        // The jump-route check's `ssh -G` resolves no jump host (SEC-1).
        std::fs::write(
            &path,
            format!("@if \"%~1\"==\"-G\" exit /b 0\r\n{echo}{tail}"),
        )
        .unwrap();
        crate::remote_tunnel::SshProgram::at(path).unwrap()
    }

    /// SEC-1: a proxy probe from a client with no generated ssh config is
    /// refused when the row names a jump host, when the user's config adds
    /// one, and when that could not be checked; it runs otherwise.
    #[test]
    fn a_proxy_probe_through_a_jump_host_is_refused_where_options_cannot_reach_it() {
        let row = jump_refusal(Some("bastion"), Err(String::new())).unwrap();
        assert!(row.contains("jump host bastion"), "{row}");
        assert!(row.contains("agent forwarding"), "{row}");

        let config =
            jump_refusal(None, Ok("user dev\nproxyjump ops@gate:2222\n".to_string())).unwrap();
        assert!(config.contains("jump host ops@gate:2222"), "{config}");

        let unchecked =
            jump_refusal(None, Err("`ssh -G` exited with status 255".to_string())).unwrap();
        assert!(
            unchecked.contains("could not check") && unchecked.contains("status 255"),
            "{unchecked}"
        );

        assert_eq!(
            jump_refusal(None, Ok("user dev\nport 22\n".to_string())),
            None
        );
        assert_eq!(jump_refusal(None, Ok("proxyjump none\n".to_string())), None);
    }

    /// SEC-1: on Windows a proxy probe whose ssh route goes through a jump
    /// host, named by the row or added by the user's ssh config (a stand-in
    /// `ssh -G` reports `proxyjump bastion`), is refused as TransportFailed
    /// naming the jump host, and the probe itself never runs: the stand-in's
    /// log holds the `-G` call alone, or nothing for the row's jump.
    #[cfg(windows)]
    #[test]
    fn a_windows_clients_proxy_probe_through_a_jump_host_never_runs() {
        use crate::remote::HostPlatform;
        let row = entry("prod", None);
        let dir = crate::test_temp::tempdir().unwrap();
        let log = dir.path().join("calls.log");
        let path = dir.path().join("ssh.cmd");
        std::fs::write(
            &path,
            format!(
                "@>>\"{log}\" echo %1\r\n\
                 @if \"%~1\"==\"-G\" (echo user dev& echo proxyjump bastion& exit /b 0)\r\n\
                 @exit /b 0\r\n",
                log = log.display()
            ),
        )
        .unwrap();
        let ssh = || crate::remote_tunnel::SshProgram::at(path.clone()).unwrap();

        let plain = crate::deck_list::ssh_destination(&row).unwrap();
        let from_config = proxy_probe_with(
            "prod",
            &row,
            &plain,
            HostPlatform::Unix,
            Ok(ssh()),
            HELLO_TIMEOUT,
        );
        assert_eq!(
            from_config.state,
            Some(EndpointTestState::TransportFailed),
            "{from_config:?}"
        );
        assert!(
            from_config
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("jump host bastion")),
            "{from_config:?}"
        );
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().collect::<Vec<_>>(), ["-G"], "{calls:?}");

        std::fs::remove_file(&log).unwrap();
        let jumped = crate::remote_tunnel::SshDestination::with_parts(
            crate::remote_tunnel::Hostname::parse("box").unwrap(),
            None,
            22,
            None,
            Some(crate::remote_tunnel::HostAlias::parse("gate").unwrap()),
        );
        let from_row = proxy_probe_with(
            "prod",
            &row,
            &jumped,
            HostPlatform::Unix,
            Ok(ssh()),
            HELLO_TIMEOUT,
        );
        assert_eq!(
            from_row.state,
            Some(EndpointTestState::TransportFailed),
            "{from_row:?}"
        );
        assert!(
            from_row
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("jump host gate")),
            "{from_row:?}"
        );
        assert!(!log.exists(), "ssh ran for a row naming a jump host");
    }

    /// A batch file standing in for a Windows client's `ssh` that appends
    /// each call's whole argument line to `calls.log` and exits 0 printing
    /// nothing, except that an `ssh -G` whose arguments contain
    /// `jump_when` reports `proxyjump bastion`, as a user's
    /// `Match command` or `Match sessiontype exec` block resolves only for
    /// that remote command. Returns the program and the log's path.
    #[cfg(windows)]
    fn command_matching_ssh(
        dir: &std::path::Path,
        jump_when: Option<&str>,
    ) -> (crate::remote_tunnel::SshProgram, std::path::PathBuf) {
        let log = dir.join("calls.log");
        let path = dir.join("ssh.cmd");
        let jump = jump_when
            .map(|text| {
                format!("@if not \"!ARGS:{text}=!\"==\"!ARGS!\" (echo proxyjump bastion)\r\n")
            })
            .unwrap_or_default();
        std::fs::write(
            &path,
            format!(
                "@setlocal EnableDelayedExpansion\r\n\
                 @set \"ARGS=%*\"\r\n\
                 @>>\"{log}\" echo(!ARGS!\r\n\
                 @if not \"%~1\"==\"-G\" exit /b 0\r\n\
                 {jump}@exit /b 0\r\n",
                log = log.display()
            ),
        )
        .unwrap();
        (crate::remote_tunnel::SshProgram::at(path).unwrap(), log)
    }

    /// PRD #164 SEC-1 residual: a Windows client's jump-route check resolves
    /// each exec it guards with that exec's own options, destination and
    /// remote command, so a user's config that adds a jump only for a remote
    /// command (`Match command`, `Match sessiontype exec`) is seen. With no
    /// jump anywhere, each exec (the `where dot-agent-deck.exe` lookup, then
    /// `daemon proxy-stdio`) comes right after an `ssh -G` whose arguments
    /// are the exec's own plus `-G`. A jump that resolves only for the
    /// lookup's command, or only for the proxy's, is refused as
    /// TransportFailed naming the jump host before that exec runs.
    #[cfg(windows)]
    #[test]
    fn a_windows_clients_jump_check_resolves_each_exec_with_its_remote_command() {
        use crate::remote::HostPlatform;
        let is_check = |line: &str| line.split(' ').any(|word| word == "-G");
        let without_g = |line: &str| {
            line.split(' ')
                .filter(|word| *word != "-G")
                .collect::<Vec<_>>()
                .join(" ")
        };
        let execs = |log: &std::path::Path| -> Vec<String> {
            std::fs::read_to_string(log)
                .unwrap_or_default()
                .lines()
                .filter(|line| !is_check(line))
                .map(str::to_string)
                .collect()
        };
        let no_binary = entry("prod", None);
        let destination = crate::deck_list::ssh_destination(&no_binary).unwrap();

        let dir = crate::test_temp::tempdir().unwrap();
        let (ssh, log) = command_matching_ssh(dir.path(), None);
        proxy_probe_with(
            "prod",
            &no_binary,
            &destination,
            HostPlatform::Windows,
            Ok(ssh),
            HELLO_TIMEOUT,
        );
        let calls: Vec<String> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        let ran = execs(&log);
        assert_eq!(
            ran.len(),
            2,
            "expected the lookup and the proxy: {calls:#?}"
        );
        assert!(ran[0].contains("where dot-agent-deck.exe"), "{calls:#?}");
        assert!(ran[1].contains("daemon proxy-stdio"), "{calls:#?}");
        for exec in &ran {
            let at = calls.iter().position(|call| call == exec).unwrap();
            let check = at.checked_sub(1).map(|before| calls[before].as_str());
            assert_eq!(
                check.filter(|check| is_check(check)).map(without_g),
                Some(exec.clone()),
                "the exec {exec:?} was not checked with its own arguments and remote command: {calls:#?}"
            );
        }

        for (guarded, row) in [
            ("where dot-agent-deck.exe", no_binary.clone()),
            ("proxy-stdio", {
                let mut recorded = no_binary.clone();
                recorded.windows_binary = Some(
                    crate::remote::WindowsBinaryPath::try_from(
                        r"C:\Users\deck\scoop\shims\dot-agent-deck.exe".to_string(),
                    )
                    .unwrap(),
                );
                recorded
            }),
        ] {
            let dir = crate::test_temp::tempdir().unwrap();
            let (ssh, log) = command_matching_ssh(dir.path(), Some(guarded));
            let probe = proxy_probe_with(
                "prod",
                &row,
                &destination,
                HostPlatform::Windows,
                Ok(ssh),
                HELLO_TIMEOUT,
            );
            let calls = std::fs::read_to_string(&log).unwrap_or_default();
            assert!(
                probe
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("jump host bastion")),
                "a jump only `{guarded}` resolves to was not refused: {probe:?}\n{calls}"
            );
            assert_eq!(
                probe.state,
                Some(EndpointTestState::TransportFailed),
                "{probe:?}"
            );
            assert!(
                !execs(&log).iter().any(|exec| exec.contains(guarded)),
                "`{guarded}` ran through the jump the check refused: {calls}"
            );
        }
    }

    /// PRD #164 SEC-1 residual, against this machine's real OpenSSH: a user
    /// config (given to every call by a `-F` wrapper) whose
    /// `Match sessiontype exec` block adds `ProxyJump bastion.invalid` routes
    /// only command-bearing sessions through it, which a commandless
    /// `ssh -G` does not see. `remote test`'s probe of a Windows row must be
    /// refused naming that jump host. An OpenSSH too old for
    /// `Match sessiontype` cannot read the config at all; the check must
    /// then refuse because it could not check, and the test says which
    /// branch ran.
    #[cfg(windows)]
    #[test]
    fn a_windows_clients_jump_check_sees_a_jump_real_openssh_adds_only_for_commands() {
        use crate::remote::HostPlatform;
        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let real = std::path::Path::new(&system_root).join(r"System32\OpenSSH\ssh.exe");
        assert!(real.is_file(), "no OpenSSH client at {}", real.display());
        let dir = crate::test_temp::tempdir().unwrap();
        let config = dir.path().join("ssh_config");
        std::fs::write(
            &config,
            "Match sessiontype exec\r\n    ProxyJump bastion.invalid\r\n",
        )
        .unwrap();
        let wrapper = dir.path().join("ssh.cmd");
        std::fs::write(
            &wrapper,
            format!("@\"{}\" -F \"{}\" %*\r\n", real.display(), config.display()),
        )
        .unwrap();

        let version = std::process::Command::new(&real)
            .arg("-V")
            .output()
            .unwrap();
        let resolved = std::process::Command::new(&real)
            .args(["-F"])
            .arg(&config)
            .args(["-G", "deck.invalid", "where dot-agent-deck.exe"])
            .output()
            .unwrap();
        let resolved_out = String::from_utf8_lossy(&resolved.stdout).to_lowercase();
        let resolved_err = String::from_utf8_lossy(&resolved.stderr);
        let supported = resolved.status.success();
        eprintln!(
            "{} — Match sessiontype {}",
            String::from_utf8_lossy(&version.stderr).trim(),
            if supported {
                "supported"
            } else {
                "unsupported"
            }
        );
        if supported {
            assert!(
                resolved_out.contains("proxyjump bastion.invalid"),
                "the config did not add the jump for a command: {resolved_out}"
            );
        } else {
            assert!(
                resolved_err.to_lowercase().contains("sessiontype"),
                "`ssh -G` failed for another reason: {resolved_err}"
            );
        }

        let mut row = entry("prod", None);
        row.host = "dev@deck.invalid".to_string();
        let destination = crate::deck_list::ssh_destination(&row).unwrap();
        let probe = proxy_probe_with(
            "prod",
            &row,
            &destination,
            HostPlatform::Windows,
            Ok(crate::remote_tunnel::SshProgram::at(wrapper).unwrap()),
            HELLO_TIMEOUT,
        );
        let refusal = if supported {
            "jump host bastion.invalid"
        } else {
            "could not check"
        };
        assert!(
            probe
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains(refusal)),
            "the probe was not refused with `{refusal}`: {probe:?}"
        );
        assert_eq!(
            probe.state,
            Some(EndpointTestState::TransportFailed),
            "{probe:?}"
        );
    }

    /// PRD #164 item 5 (gap 2): the `daemon proxy-stdio` probe, the only one
    /// a Windows client runs, against a stand-in `ssh`: a deck too old for
    /// the command is told to upgrade, ssh's own refusal is ssh's state, a
    /// deck that never answers is reported as not answering once the deadline
    /// passes, and no `ssh` at all is SshUnavailable. A batch file stands in
    /// for ssh.
    #[cfg(windows)]
    #[test]
    fn a_windows_clients_proxy_stdio_probe_classifies_what_its_ssh_did() {
        use crate::remote::HostPlatform;
        let row = entry("prod", None);
        let destination = crate::deck_list::ssh_destination(&row).unwrap();
        let run = |ssh, timeout| {
            proxy_probe_with("prod", &row, &destination, HostPlatform::Unix, ssh, timeout)
        };

        let dir = crate::test_temp::tempdir().unwrap();
        let too_old = run(
            Ok(ssh_stand_in(
                dir.path(),
                "error: unrecognized subcommand 'proxy-stdio'",
                Some(2),
            )),
            HELLO_TIMEOUT,
        );
        assert_eq!(
            too_old.state,
            Some(EndpointTestState::TransportFailed),
            "{too_old:?}"
        );
        assert_eq!(
            too_old.remedy.as_deref(),
            Some("dot-agent-deck remote upgrade prod"),
            "{too_old:?}"
        );

        let dir = crate::test_temp::tempdir().unwrap();
        let refused = run(
            Ok(ssh_stand_in(
                dir.path(),
                "dev@box: Permission denied (publickey).",
                Some(255),
            )),
            HELLO_TIMEOUT,
        );
        assert_eq!(
            refused.state,
            Some(EndpointTestState::AuthFailed),
            "{refused:?}"
        );

        let dir = crate::test_temp::tempdir().unwrap();
        let silent = run(
            Ok(ssh_stand_in(dir.path(), "", None)),
            std::time::Duration::from_millis(500),
        );
        assert_eq!(
            silent.state,
            Some(EndpointTestState::DeckNotAnswering),
            "{silent:?}"
        );

        let missing = run(
            Err(crate::remote_tunnel::TunnelError::SshNotFound {
                searched: "nowhere".to_string(),
            }),
            HELLO_TIMEOUT,
        );
        assert_eq!(
            missing.state,
            Some(EndpointTestState::SshUnavailable),
            "{missing:?}"
        );
    }

    /// A batch file standing in for a Windows client's `ssh` that appends
    /// each call's whole argument line to `calls.log`. An `ssh -G` exits 0,
    /// reporting `proxyjump bastion` when its arguments contain `jump_when`.
    /// Any other call runs the batch body of the first of `answers` whose
    /// text its arguments contain, or `otherwise`. Returns the program and the
    /// log's path.
    #[cfg(windows)]
    fn scripted_ssh(
        dir: &std::path::Path,
        jump_when: Option<&str>,
        answers: &[(&str, &str)],
        otherwise: &str,
    ) -> (crate::remote_tunnel::SshProgram, std::path::PathBuf) {
        let log = dir.join("calls.log");
        let path = dir.join("ssh.cmd");
        let jump = jump_when
            .map(|text| {
                format!("@if not \"!ARGS:{text}=!\"==\"!ARGS!\" (echo proxyjump bastion)\r\n")
            })
            .unwrap_or_default();
        let answers: String = answers
            .iter()
            .map(|(text, body)| format!("@if not \"!ARGS:{text}=!\"==\"!ARGS!\" ({body})\r\n"))
            .collect();
        std::fs::write(
            &path,
            format!(
                "@setlocal EnableDelayedExpansion\r\n\
                 @set \"ARGS=%*\"\r\n\
                 @>>\"{log}\" echo(!ARGS!\r\n\
                 @if not \"%~1\"==\"-G\" goto exec\r\n\
                 {jump}@exit /b 0\r\n\
                 :exec\r\n\
                 {answers}@{otherwise}\r\n",
                log = log.display()
            ),
        )
        .unwrap();
        (crate::remote_tunnel::SshProgram::at(path).unwrap(), log)
    }

    /// The lines of a [`scripted_ssh`] log, and a check that each exec in it
    /// came right after an `ssh -G` whose arguments are the exec's own plus
    /// `-G` (SEC-1): the jump check ran for that exec, with its own remote
    /// command. Returns the execs, in order.
    #[cfg(windows)]
    fn execs_each_jump_checked(log: &std::path::Path) -> Vec<String> {
        let is_check = |line: &str| line.split(' ').any(|word| word == "-G");
        let without_g = |line: &str| {
            line.split(' ')
                .filter(|word| *word != "-G")
                .collect::<Vec<_>>()
                .join(" ")
        };
        let calls: Vec<String> = std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect();
        let mut execs = Vec::new();
        for (at, call) in calls.iter().enumerate() {
            if is_check(call) {
                continue;
            }
            let check = at.checked_sub(1).map(|before| calls[before].as_str());
            assert_eq!(
                check.filter(|check| is_check(check)).map(without_g),
                Some(call.clone()),
                "the exec {call:?} was not checked with its own arguments and remote command: {calls:#?}"
            );
            execs.push(call.clone());
        }
        execs
    }

    /// PRD #164 (PR #2908 review): a Windows client testing a row that
    /// records no platform, whose host is Windows with `cmd.exe` as its ssh
    /// shell, first gets cmd.exe's "is not recognized" for the POSIX proxy
    /// line, then asks the host what it is. `uname` is not recognized either,
    /// and `%OS%:%PROCESSOR_ARCHITECTURE%` answers `Windows_NT:AMD64`, so the
    /// row is relearned as `windows-amd64` and the proxy is tried again with
    /// the `cmd.exe` line. Every exec, the host probe's included, came right
    /// after its own jump check.
    #[cfg(windows)]
    #[test]
    fn a_windows_clients_probe_relearns_an_untagged_windows_host() {
        let row = entry("prod", None);
        assert_eq!(row.platform, None);
        let destination = crate::deck_list::ssh_destination(&row).unwrap();
        let dir = crate::test_temp::tempdir().unwrap();
        let (ssh, log) = scripted_ssh(
            dir.path(),
            None,
            &[
                (
                    "PROCESSOR_ARCHITECTURE",
                    "echo Windows_NT:AMD64:$PSEdition:& exit /b 0",
                ),
                (
                    "uname",
                    "echo 'uname' is not recognized as an internal or external command, 1>&2& exit /b 1",
                ),
            ],
            "echo 'dot-agent-deck' is not recognized as an internal or external command, 1>&2& exit /b 1",
        );

        let probe = probe_with("prod", &row, &destination, None, Ok(ssh), HELLO_TIMEOUT);
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(
            probe.learned_platform,
            Some("windows-amd64"),
            "{probe:?}\n{calls}"
        );
        let execs = execs_each_jump_checked(&log);
        assert!(
            execs
                .iter()
                .any(|exec| exec.contains("PROCESSOR_ARCHITECTURE")),
            "the host was not asked what it is: {calls}"
        );
        let last_proxy = execs
            .iter()
            .rfind(|exec| exec.contains("daemon proxy-stdio"))
            .unwrap_or_else(|| panic!("no proxy ran: {calls}"));
        assert!(
            last_proxy.contains("dot-agent-deck.exe")
                && !last_proxy.contains("dot-agent-deck daemon proxy-stdio"),
            "the retry was not the cmd.exe line: {last_proxy:?}\n{calls}"
        );
    }

    /// PRD #164 (PR #2908 review): a Windows client testing a row tagged
    /// `windows-amd64`, with a recorded `windows_binary`, whose host is
    /// really Unix: the `cmd.exe` proxy line gets `sh`'s "not found" (127),
    /// `uname` answers `Linux x86_64`, so the row is relearned as
    /// `linux-amd64` and the proxy is tried again with the POSIX line, which
    /// finds nothing listening. Every exec, the host probe's included, came
    /// right after its own jump check.
    #[cfg(windows)]
    #[test]
    fn a_windows_clients_probe_relearns_a_stale_windows_tag_on_a_unix_host() {
        let mut row = entry("prod", None);
        row.platform = Some("windows-amd64".to_string());
        row.windows_binary = Some(
            crate::remote::WindowsBinaryPath::try_from(
                r"C:\Users\deck\scoop\shims\dot-agent-deck.exe".to_string(),
            )
            .unwrap(),
        );
        let destination = crate::deck_list::ssh_destination(&row).unwrap();
        let dir = crate::test_temp::tempdir().unwrap();
        let (ssh, log) = scripted_ssh(
            dir.path(),
            None,
            &[
                ("uname", "echo Linux x86_64& exit /b 0"),
                (
                    ".exe",
                    "echo sh: 1: C:\\Users\\deck\\scoop\\shims\\dot-agent-deck.exe: not found 1>&2& exit /b 127",
                ),
            ],
            "exit /b 3",
        );

        let probe = probe_with("prod", &row, &destination, None, Ok(ssh), HELLO_TIMEOUT);
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(
            probe.learned_platform,
            Some("linux-amd64"),
            "{probe:?}\n{calls}"
        );
        let execs = execs_each_jump_checked(&log);
        assert!(
            execs.iter().any(|exec| exec.contains("uname")),
            "the host was not asked what it is: {calls}"
        );
        let last_proxy = execs
            .iter()
            .rfind(|exec| exec.contains("daemon proxy-stdio"))
            .unwrap_or_else(|| panic!("no proxy ran: {calls}"));
        assert!(
            !last_proxy.contains(".exe"),
            "the retry was not the POSIX line: {last_proxy:?}\n{calls}"
        );
        assert_eq!(
            probe.state,
            Some(EndpointTestState::DeckNotAnswering),
            "{probe:?}"
        );
    }

    /// PRD #164 SEC-1, for the host probe: a user's ssh config that adds a
    /// jump host only for the `%OS%:%PROCESSOR_ARCHITECTURE%` command is seen
    /// by that exec's own jump check. A Windows client testing an untagged
    /// row on a cmd.exe host is refused as TransportFailed naming the jump
    /// host, and the host probe's command never runs.
    #[cfg(windows)]
    #[test]
    fn a_windows_clients_host_probe_through_a_jump_host_never_runs() {
        let row = entry("prod", None);
        let destination = crate::deck_list::ssh_destination(&row).unwrap();
        let dir = crate::test_temp::tempdir().unwrap();
        let (ssh, log) = scripted_ssh(
            dir.path(),
            Some("PROCESSOR_ARCHITECTURE"),
            &[
                (
                    "PROCESSOR_ARCHITECTURE",
                    "echo Windows_NT:AMD64:$PSEdition:& exit /b 0",
                ),
                (
                    "uname",
                    "echo 'uname' is not recognized as an internal or external command, 1>&2& exit /b 1",
                ),
            ],
            "echo 'dot-agent-deck' is not recognized as an internal or external command, 1>&2& exit /b 1",
        );

        let probe = probe_with("prod", &row, &destination, None, Ok(ssh), HELLO_TIMEOUT);
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(
            probe.state,
            Some(EndpointTestState::TransportFailed),
            "{probe:?}\n{calls}"
        );
        assert!(
            probe
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("jump host bastion")),
            "{probe:?}\n{calls}"
        );
        assert_eq!(probe.learned_platform, None, "{probe:?}");
        assert!(
            calls
                .lines()
                .any(|call| call.contains("-G") && call.contains("PROCESSOR_ARCHITECTURE")),
            "the host probe's jump check never ran: {calls}"
        );
        assert!(
            !execs_each_jump_checked(&log)
                .iter()
                .any(|exec| exec.contains("PROCESSOR_ARCHITECTURE")),
            "the host probe ran through the jump the check refused: {calls}"
        );
    }

    fn entry(name: &str, socket: Option<&str>) -> RemoteEntry {
        RemoteEntry {
            name: name.to_string(),
            kind: "ssh".to_string(),
            host: "dev@box".to_string(),
            port: 22,
            key: None,
            version: "0.50.0".to_string(),
            added_at: "2026-12-05T00:00:00Z".to_string(),
            upgraded_at: None,
            last_connected: None,
            install: Some("local-bin".to_string()),
            binary: None,
            id: None,
            user: None,
            jump_host: None,
            socket: socket.map(str::to_string),
            platform: None,
            windows_binary: None,
        }
    }

    fn registry_with(rows: Vec<RemoteEntry>) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("remotes.toml");
        crate::remote::RemotesFile { remotes: rows }
            .save(&path)
            .expect("save registry");
        (dir, path)
    }

    fn socket(path: &str) -> crate::remote_tunnel::RemoteSocketPath {
        crate::remote_tunnel::RemoteSocketPath::parse(path).unwrap()
    }

    fn stored_socket(path: &Path, name: &str) -> Option<String> {
        crate::remote::RemotesFile::load(path)
            .unwrap()
            .remotes
            .into_iter()
            .find(|row| row.name == name)
            .unwrap()
            .socket
    }

    /// PRD #164: a probe of the host is acted on only when it names another
    /// shell than the row's platform implies. A stale tag in either direction
    /// and a Windows host recording nothing are relearned; a probe that agrees,
    /// a Unix host recording nothing, a different Unix chip and a probe that
    /// could not tell change nothing; PowerShell is a note.
    #[test]
    fn relearn_acts_only_on_a_change_of_shell() {
        use crate::remote::HostPlatform::{Unix, Unknown, Windows};
        let cases = [
            (
                Windows,
                HostProbe::Unix("linux-arm64"),
                Relearned::Platform(Unix, "linux-arm64"),
            ),
            (
                Unix,
                HostProbe::Windows("windows-amd64"),
                Relearned::Platform(Windows, "windows-amd64"),
            ),
            (
                Unknown,
                HostProbe::Windows("windows-arm64"),
                Relearned::Platform(Windows, "windows-arm64"),
            ),
            (
                Windows,
                HostProbe::Windows("windows-amd64"),
                Relearned::Nothing,
            ),
            (Unix, HostProbe::Unix("darwin-arm64"), Relearned::Nothing),
            (Unknown, HostProbe::Unix("linux-amd64"), Relearned::Nothing),
            (Windows, HostProbe::Unknown, Relearned::Nothing),
            (Unix, HostProbe::Unknown, Relearned::Nothing),
            (Windows, HostProbe::PowerShell, Relearned::PowerShell),
            (Unknown, HostProbe::PowerShell, Relearned::PowerShell),
        ];
        for (recorded, probed, expected) in cases {
            assert_eq!(
                relearn(recorded, probed),
                expected,
                "{recorded:?} {probed:?}"
            );
        }
    }

    /// PRD #164: a relearned platform is written over the stale one. A Unix
    /// platform drops the row's `windows_binary` and keeps every other key
    /// and comment; a Windows one keeps it. A row whose platform changed while
    /// the test ran is not written.
    #[test]
    fn a_relearned_platform_replaces_a_stale_one_and_drops_windows_binary() {
        let mut stale = entry("box", None);
        stale.platform = Some("windows-amd64".to_string());
        stale.windows_binary = Some(
            crate::remote::WindowsBinaryPath::try_from(
                r"C:\Users\deck\scoop\shims\dot-agent-deck.exe".to_string(),
            )
            .unwrap(),
        );
        let (_dir, path) = registry_with(vec![stale.clone()]);
        let commented = format!(
            "# Decks this machine reaches.\n{}",
            std::fs::read_to_string(&path).unwrap()
        );
        std::fs::write(&path, &commented).unwrap();

        assert!(matches!(
            record_platform(&path, &stale, "linux-arm64", None),
            Ok(SocketRecord::Recorded)
        ));
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.starts_with("# Decks this machine reaches.\n"),
            "{written}"
        );
        let row = crate::remote::RemotesFile::load(&path)
            .unwrap()
            .remotes
            .remove(0);
        assert_eq!(row.platform.as_deref(), Some("linux-arm64"));
        assert_eq!(row.windows_binary, None);
        assert_eq!(row.install.as_deref(), Some("local-bin"));

        // `stale` still names the Windows tag, which the row no longer has.
        assert!(matches!(
            record_platform(&path, &stale, "windows-arm64", None),
            Ok(SocketRecord::RouteChanged)
        ));

        let mut windows = row.clone();
        windows.windows_binary = stale.windows_binary.clone();
        windows.platform = Some("linux-amd64".to_string());
        let (_dir, path) = registry_with(vec![windows.clone()]);
        assert!(matches!(
            record_platform(&path, &windows, "windows-amd64", None),
            Ok(SocketRecord::Recorded)
        ));
        let row = crate::remote::RemotesFile::load(&path)
            .unwrap()
            .remotes
            .remove(0);
        assert_eq!(row.platform.as_deref(), Some("windows-amd64"));
        assert_eq!(row.windows_binary, stale.windows_binary);
    }

    /// PRD #164: `report` records and names what was relearned, a Unix host
    /// with its tag, beside the socket the same run discovered; a run whose
    /// probe learned nothing writes nothing and says nothing about the
    /// platform.
    #[test]
    fn report_records_a_relearned_platform_beside_the_socket_and_nothing_otherwise() {
        let mut stale = entry("box", None);
        stale.platform = Some("windows-amd64".to_string());
        let (_dir, path) = registry_with(vec![stale.clone()]);
        let before = std::fs::read_to_string(&path).unwrap();

        let mut out = Vec::new();
        report(
            "box",
            &stale,
            "dev@box",
            &path,
            Probe {
                state: Some(EndpointTestState::TransportFailed),
                ..Probe::default()
            },
            &mut out,
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        assert!(!String::from_utf8(out).unwrap().contains("Recorded that"));

        let mut out = Vec::new();
        report(
            "box",
            &stale,
            "dev@box",
            &path,
            Probe {
                state: Some(EndpointTestState::Reachable),
                learned_platform: Some("linux-arm64"),
                discovered: Some(socket("/run/user/1000/live.sock")),
                ..Probe::default()
            },
            &mut out,
        );
        let out = String::from_utf8(out).unwrap();
        // Both are written: the socket this run discovered changes the route
        // `record_platform` compares, so the platform has to go first.
        assert!(
            out.contains("Recorded that box is a Unix host (linux-arm64)."),
            "{out}"
        );
        assert!(
            out.contains("Recorded the daemon's socket /run/user/1000/live.sock"),
            "{out}"
        );
        let row = crate::remote::RemotesFile::load(&path)
            .unwrap()
            .remotes
            .remove(0);
        assert_eq!(row.platform.as_deref(), Some("linux-arm64"));
        assert_eq!(row.socket.as_deref(), Some("/run/user/1000/live.sock"));
    }

    /// Issue #2663: a discovered socket is written into a row that has none,
    /// keeps the row's install, and never replaces a path a row already has.
    #[test]
    fn records_the_socket_only_when_the_row_has_none() {
        let started = entry("box", None);
        let (_dir, path) = registry_with(vec![started.clone()]);
        assert_eq!(
            record_discovered_socket(&path, &started, &socket("/run/user/1000/d.sock")).unwrap(),
            SocketRecord::Recorded
        );
        assert_eq!(
            stored_socket(&path, "box").as_deref(),
            Some("/run/user/1000/d.sock")
        );
        let row = crate::remote::RemotesFile::load(&path).unwrap().remotes[0].clone();
        assert_eq!(
            row.install.as_deref(),
            Some("local-bin"),
            "the install is kept"
        );

        // A row whose socket was typed in is never overwritten, even by a run
        // that started from it.
        let typed = entry("typed", Some("/srv/typed.sock"));
        let (_dir, path) = registry_with(vec![typed.clone()]);
        assert_eq!(
            record_discovered_socket(&path, &typed, &socket("/run/user/1000/d.sock")).unwrap(),
            SocketRecord::RouteChanged
        );
        assert_eq!(
            stored_socket(&path, "typed").as_deref(),
            Some("/srv/typed.sock")
        );
    }

    /// Issue #2663: a row that was moved to another route, or given a socket,
    /// while the test ran is not written; a removed row is reported as gone.
    #[test]
    fn refuses_to_record_onto_a_row_whose_route_changed() {
        let started = entry("box", None);
        let mut moved = started.clone();
        moved.host = "dev@elsewhere".to_string();
        let (_dir, path) = registry_with(vec![moved]);
        assert_eq!(
            record_discovered_socket(&path, &started, &socket("/run/d.sock")).unwrap(),
            SocketRecord::RouteChanged
        );
        assert_eq!(stored_socket(&path, "box"), None);

        let mut given = started.clone();
        given.socket = Some("/srv/typed-meanwhile.sock".to_string());
        let (_dir, path) = registry_with(vec![given]);
        assert_eq!(
            record_discovered_socket(&path, &started, &socket("/run/d.sock")).unwrap(),
            SocketRecord::RouteChanged
        );
        assert_eq!(
            stored_socket(&path, "box").as_deref(),
            Some("/srv/typed-meanwhile.sock")
        );

        let (_dir, path) = registry_with(vec![entry("other", None)]);
        assert_eq!(
            record_discovered_socket(&path, &started, &socket("/run/d.sock")).unwrap(),
            SocketRecord::Gone
        );
    }

    /// Issue #2663: the record rule both clients share — a discovered socket
    /// is recorded after any verdict a daemon's `Hello` produced, and after
    /// no other.
    #[test]
    fn a_socket_is_recorded_only_after_a_daemon_answered() {
        use EndpointTestState::*;
        for state in [
            HandshakeRefused,
            ProtocolRefused,
            ContractDiffers,
            Reachable,
        ] {
            assert_eq!(
                socket_to_record(Some("/run/d.sock"), state),
                Some("/run/d.sock"),
                "{state:?}"
            );
        }
        for state in [
            UnknownDeck,
            SshUnavailable,
            NoRemoteSocket,
            HostUnreachable,
            HostKeyUnverified,
            AuthFailed,
            TransportFailed,
            DeckNotAnswering,
        ] {
            assert_eq!(
                socket_to_record(Some("/run/d.sock"), state),
                None,
                "{state:?}"
            );
        }
        assert_eq!(socket_to_record::<&str>(None, Reachable), None);
    }

    /// Issue #2663: a run in which no daemon answered records nothing, so a
    /// path discovery merely computed never reaches the deck list; one in
    /// which a daemon answered records it and says so.
    #[test]
    fn records_nothing_when_no_daemon_answered() {
        let started = entry("box", None);
        let (_dir, path) = registry_with(vec![started.clone()]);
        let mut out = Vec::new();
        let outcome = report(
            "box",
            &started,
            "dev@box",
            &path,
            Probe {
                state: Some(EndpointTestState::DeckNotAnswering),
                discovered: Some(socket("/run/user/1000/computed.sock")),
                ..Probe::default()
            },
            &mut out,
        );
        assert_eq!(outcome.exit_code(), 1);
        assert!(!outcome.recorded);
        assert_eq!(stored_socket(&path, "box"), None);
        let out = String::from_utf8(out).unwrap();
        assert!(
            out.starts_with("remote test box: DeckNotAnswering\n"),
            "{out}"
        );
        assert!(!out.contains("Recorded"), "{out}");

        let mut out = Vec::new();
        let outcome = report(
            "box",
            &started,
            "dev@box",
            &path,
            Probe {
                state: Some(EndpointTestState::Reachable),
                discovered: Some(socket("/run/user/1000/live.sock")),
                ..Probe::default()
            },
            &mut out,
        );
        assert_eq!(outcome.exit_code(), 0);
        assert!(outcome.recorded);
        assert_eq!(
            stored_socket(&path, "box").as_deref(),
            Some("/run/user/1000/live.sock")
        );
        let out = String::from_utf8(out).unwrap();
        assert!(
            out.contains("Recorded the daemon's socket /run/user/1000/live.sock for box."),
            "{out}"
        );
        // PRD #164: on Windows there is no desktop app to promise (#2829), so
        // the success line names `connect` alone there.
        if cfg!(windows) {
            assert!(!out.contains("Dashboard"), "{out}");
            assert!(
                out.contains("`dot-agent-deck connect box` reaches it"),
                "{out}"
            );
        } else {
            assert!(out.contains("Dashboard"), "{out}");
        }
    }

    /// Issue #2663: an unknown name and a row the app cannot represent are
    /// refused before any ssh, as exit-2 errors.
    #[test]
    fn an_unknown_name_or_an_unusable_row_is_refused_before_any_ssh() {
        let mut kube = entry("kube", None);
        kube.kind = "kubernetes".to_string();
        let mut relative_key = entry("relkey", None);
        relative_key.key = Some("keys/id".to_string());
        let (_dir, path) = registry_with(vec![kube, relative_key]);
        let mut out = Vec::new();
        assert!(matches!(
            run("missing", &path, &mut out),
            Err(RemoteTestError::Lookup(
                crate::connect::RemoteConnectError::UnknownName { .. }
            ))
        ));
        assert!(matches!(
            run("kube", &path, &mut out),
            Err(RemoteTestError::Lookup(_))
        ));
        match run("relkey", &path, &mut out) {
            Err(RemoteTestError::UnusableRow { reason, .. }) => {
                assert!(reason.starts_with("its key is"), "{reason}")
            }
            other => panic!("expected UnusableRow, got {other:?}"),
        }
        assert!(
            out.is_empty(),
            "nothing was probed: {:?}",
            String::from_utf8_lossy(&out)
        );
    }

    /// Exit 0 only for a Reachable deck whose discovered socket was recorded.
    #[test]
    fn only_a_reachable_recorded_deck_exits_zero() {
        let ok = RemoteTestOutcome {
            state: EndpointTestState::Reachable,
            recorded: true,
            record_failed: false,
        };
        assert_eq!(ok.exit_code(), 0);
        assert_eq!(
            RemoteTestOutcome {
                record_failed: true,
                ..ok.clone()
            }
            .exit_code(),
            1
        );
        assert_eq!(
            RemoteTestOutcome {
                state: EndpointTestState::ContractDiffers,
                ..ok
            }
            .exit_code(),
            1
        );
    }
}
