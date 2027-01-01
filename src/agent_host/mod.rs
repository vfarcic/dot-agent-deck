//! PRD #2662 M2: `dot-agent-deck agent-host`, the process that runs one
//! deck agent somewhere other than the daemon's machine — in a Substrate
//! actor, or, for the e2e tier, beside the test.
//!
//! It boots empty: no agent and no session. The daemon reaches it over the
//! agent link ([`crate::agent_link`]) on `GET /v1/link`; the first `ATTACH`
//! claims the host with a session key every later attach must repeat, and
//! the daemon's `START` then starts the agent on a PTY of the host's own.
//! From then on the host relays the agent's output, its hooks and its exit
//! to the daemon, and the daemon's keystrokes, size and signals to the
//! agent, through a log that survives a cut link ([`crate::agent_link::log`]).
//!
//! - [`server`]: `/readyz` and the `/v1/link` upgrade (hyper).
//! - [`agent`]: one generation of the agent on its PTY.
//! - [`hooks`]: the hook socket the agent's hooks connect to, and the agent
//!   attach socket beside it.
//! - [`conns`]: the agent's connections to the deck, carried over the link
//!   (M3).
//! - [`mail`]: the agent's receipt spool, and what the host tells the daemon
//!   about the agent's mail (M3).
//! - [`checkout`] and [`repo`]: the agent's project, on its way in, and the
//!   git child that makes it (M5b).
//! - [`procs`]: the process list `PROCS` answers with.
//!
//! Unix only: the agent's process group is signalled with `killpg`, and the
//! hook socket is a Unix socket checked by its peer's uid.

pub mod agent;
pub mod checkout;
pub mod conns;
pub mod dns;
pub mod home;
pub mod hooks;
#[cfg(test)]
mod link_tests;
pub mod mail;
pub mod procs;
pub mod repo;
pub mod repo_read;
pub mod server;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Notify, mpsc};

use crate::agent_link::frame::{
    Attach, Frame, Hello, HostState, LINK_VERSION, LinkError, Sequenced,
};
use crate::agent_link::log::Bound;
use crate::agent_link::session::{self, Inbound, LinkEnd, PumpOptions};
use crate::agent_link::transport::LinkSocket;

/// Where the host's hook socket is in an actor.
pub const DEFAULT_HOOK_SOCKET: &str = "/run/dot-agent-deck/hook.sock";
/// The agent's home in an actor, on the durable volume.
pub const DEFAULT_HOME: &str = "/deck/home";
/// The agent's working directory in an actor, on the durable volume.
pub const DEFAULT_WORK: &str = "/deck/work";
/// Where the deck's binary is in the agent image.
pub const IMAGE_EXE: &str = "/usr/local/bin/dot-agent-deck";

/// The file, in the host's state directory, that holds the address the
/// host listens on once it is listening (for a `tcp:…:0` listen).
pub const LISTEN_ADDR_FILE: &str = "listen-addr";

/// In an `e2e` build only: while this file exists in the host's state
/// directory, the host drops the daemon's connection and refuses new ones,
/// so a test can cut the link and hold it down.
pub const E2E_DROP_LINK_FILE: &str = "e2e-drop-link";

/// In an `e2e` build only: the host keeps this JSON file in its state
/// directory current — `attached`, `attaches` (attaches accepted since
/// boot), `state` (`empty`, `running` or `exited`), `generation`,
/// `out_tail`, `in_applied` and `size` (the rows and columns of the agent's
/// terminal, or of the one it starts on) — so a test can watch the host directly.
pub const E2E_STATUS_FILE: &str = "e2e-host-status.json";

/// In an `e2e` build, in the host's state directory: hold each answer to the
/// daemon's mode question for the milliseconds this file holds.
pub const E2E_MODE_DELAY_FILE: &str = "e2e-mode-delay-ms";

/// PRD #2662 M5a, e2e builds: names, one per line, the host counts as refused
/// by its network, as its DNS stub would (the direct host runs no stub). The
/// host reads and removes the file.
pub const E2E_NET_BLOCKED_FILE: &str = "e2e-net-blocked";

/// In an `e2e` build, in the host's state directory: while this file exists
/// the host still writes the agent's keystrokes to its terminal, but counts
/// none of them done, so the daemon is told of none.
pub const E2E_HOLD_INPUT_DONE_FILE: &str = "e2e-hold-input-done";

/// PRD #2662 M9a: in an `e2e` or test build, while this file is in the
/// host's state directory, keystrokes the host admitted are not written to
/// the agent's terminal yet: held before the write, where
/// [`E2E_HOLD_INPUT_DONE_FILE`] holds them after it.
pub const E2E_HOLD_INPUT_WRITE_FILE: &str = "e2e-hold-input-write";

/// PRD #2662 M9a: in an `e2e` or test build, while this file is in the
/// host's state directory, the host answers as one from before adoption: it
/// ignores an attach's `adopt` and sends no keystroke counts in its `HELLO`.
pub const E2E_BEFORE_ADOPTION_FILE: &str = "e2e-before-adoption";

/// How long the daemon has to send its `ATTACH` after the upgrade.
const ATTACH_WAIT: Duration = Duration::from_secs(10);

/// Where the host listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listen {
    Tcp(SocketAddr),
    Unix(PathBuf),
}

impl std::str::FromStr for Listen {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if let Some(addr) = value.strip_prefix("tcp:") {
            return addr
                .parse()
                .map(Listen::Tcp)
                .map_err(|e| format!("{value}: not a socket address ({e})"));
        }
        if let Some(path) = value.strip_prefix("unix:") {
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                return Err(format!("{value}: the socket path must be absolute"));
            }
            return Ok(Listen::Unix(path));
        }
        Err(format!(
            "{value}: say tcp:<address>:<port> or unix:<absolute path>"
        ))
    }
}

/// How the host runs.
#[derive(Debug, Clone)]
pub struct HostOptions {
    pub listen: Listen,
    /// The host's own files (its listen address, its log).
    pub state: PathBuf,
    /// The socket the agent's hooks connect to.
    pub hook_socket: PathBuf,
    /// The agent's `HOME`.
    pub home: PathBuf,
    /// The agent's working directory when `START` names none.
    pub work: PathBuf,
    /// Run the agent as this uid (through `setpriv`), and admit only it on
    /// the hook socket; `None` runs it as the host's own user.
    pub agent_uid: Option<u32>,
    /// The deck binary the agent's hooks run (`DOT_AGENT_DECK_EXE`).
    pub exe: PathBuf,
    /// Exit (ending the agent's process group) once the process that
    /// started the host is gone and no daemon has been attached for
    /// [`ORPHAN_GRACE`]: the e2e direct provisioner's host, a child of the
    /// daemon, outlives a daemon another one replaces, as an actor does
    /// (PRD #2662 M9a), and not one nobody replaces.
    pub exit_with_parent: bool,
    /// A file whose text ends in the [`crate::agent_link::claim_commitment`]
    /// of the session key the provisioning daemon attaches with: for an
    /// actor, its name, projected by Substrate. With one, the first attach
    /// claims the host only when its key matches, so nobody else who reaches
    /// the host first can take it; without one, the first attach claims it.
    pub claim_file: Option<PathBuf>,
}

/// The agent attach socket's file name, beside the hook socket.
pub const ATTACH_SOCKET_NAME: &str = "attach.sock";

impl HostOptions {
    /// The agent attach socket the agent's `DOT_AGENT_DECK_ATTACH_SOCKET`
    /// names: [`ATTACH_SOCKET_NAME`] in the hook socket's directory, which
    /// [`hooks::bind`] keeps the agent's alone.
    pub fn attach_socket(&self) -> PathBuf {
        self.hook_socket.with_file_name(ATTACH_SOCKET_NAME)
    }
}

/// The host's state, shared by the server, the hook socket and the agent.
pub struct Host {
    pub options: HostOptions,
    link: Arc<LinkEnd>,
    inbound: mpsc::Sender<Inbound>,
    /// The session key the first attach claimed the host with.
    session_key: Mutex<Option<String>>,
    /// Random per host process, read at the first attach (not at boot: an
    /// actor resumed from a snapshot must not share it).
    boot_id: Mutex<Option<String>>,
    /// The live connection's cancel switch. `attached` changes only under
    /// this lock, so the two never disagree.
    current: Mutex<Option<Arc<Notify>>>,
    /// PRD #2662 M9a: held by a connection from its greeting until its pump
    /// is dropped. A new attach takes it before it purges the old daemon's
    /// commands and reads the counts its `HELLO` sends, so the displaced
    /// connection's reader can no longer admit a frame that would move them
    /// (security audit of M9a part 2, finding 7).
    reading: tokio::sync::Mutex<()>,
    attached: AtomicBool,
    /// Attaches accepted since the host started.
    attaches: AtomicU32,
    agent: agent::AgentSlot,
    hooks: hooks::Pending,
    conns: conns::Conns,
    next_conn: AtomicU32,
    /// The connections not yet past their `ATTACH` ([`server::Admission`]).
    pub(crate) admission: Arc<server::Admission>,
    /// The agent's receipt spool ([`mail`]).
    pub(crate) mail: mail::Mailroom,
    /// The agent's connections served at once, across the hook and attach
    /// sockets ([`conns::CONNECTIONS`]).
    pub(crate) conn_slots: Arc<tokio::sync::Semaphore>,
    /// PRD #2662 M5a: the agent's allow list and the names its network
    /// refused ([`dns`]).
    pub(crate) net: Arc<dns::NetWatch>,
    /// PRD #2662 M5a: where the DNS stub forwards, when this host runs one.
    dns_upstream: Option<dns::Upstream>,
}

impl Host {
    /// A host with no agent and no session, and the receiver of what its
    /// links deliver, which [`Host::run_inbound`] consumes.
    pub fn new(options: HostOptions) -> (Arc<Self>, mpsc::Receiver<Inbound>) {
        let (inbound, inbound_rx) = session::deliver_queue();
        let link = Arc::new(LinkEnd::new(Bound::HOST));
        // The spool goes beside the hook socket, in the directory that is
        // the agent's alone ([`hooks::bind`]).
        let mail = mail::Mailroom::start(
            Arc::clone(&link),
            options
                .hook_socket
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(|| options.state.clone()),
            Some(copies_dir(&options.home)),
            options.agent_uid,
        );
        let host = Arc::new(Self {
            options,
            link,
            inbound,
            session_key: Mutex::new(None),
            boot_id: Mutex::new(None),
            current: Mutex::new(None),
            reading: tokio::sync::Mutex::new(()),
            attached: AtomicBool::new(false),
            attaches: AtomicU32::new(0),
            agent: agent::AgentSlot::default(),
            hooks: hooks::Pending::default(),
            conns: conns::Conns::default(),
            next_conn: AtomicU32::new(1),
            admission: Arc::new(server::Admission::new(server::PRE_AUTH_CONNECTIONS)),
            mail,
            conn_slots: Arc::new(tokio::sync::Semaphore::new(conns::CONNECTIONS)),
            net: Arc::new(dns::NetWatch::default()),
            dns_upstream: None,
        });
        (host, inbound_rx)
    }

    /// PRD #2662 M5a: point the resolver file at the DNS stub, when this host
    /// runs one, and forward to the nameserver it named until now.
    fn repoint_dns(&self) {
        let Some(upstream) = &self.dns_upstream else {
            return;
        };
        if let Err(e) = dns::repoint(std::path::Path::new(dns::RESOLV_CONF), upstream) {
            tracing::warn!(
                error = %e,
                file = dns::RESOLV_CONF,
                "agent host: the resolver could not be pointed at the DNS stub, so blocked hosts \
                 may not be reported"
            );
        }
        if let Ok(text) = std::fs::read_to_string(dns::RESOLV_CONF) {
            self.net.set_search(dns::search_domains(&text));
        }
    }

    /// Whether a daemon is attached right now.
    pub fn attached(&self) -> bool {
        self.attached.load(Ordering::SeqCst)
    }

    /// Append to the outbound log.
    pub(crate) fn push(&self, body: Sequenced) {
        // The host's bound never refuses: it drops the oldest output.
        let _ = self.link.push(body);
    }

    fn next_conn(&self) -> u32 {
        self.next_conn.fetch_add(1, Ordering::SeqCst)
    }

    /// Serve one upgraded link connection until it ends or a newer one
    /// replaces it. One holding a pre-attach slot
    /// ([`server::Admission`]) and evicted before its `ATTACH` is admitted, it
    /// ends; admitted, it gives the slot back.
    pub(crate) async fn serve_admitted_link<S>(
        self: &Arc<Self>,
        mut ws: LinkSocket<S>,
        pre_auth: Option<server::PreAuth>,
    ) where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send,
    {
        let evicted = async {
            match &pre_auth {
                Some(slot) => slot.evicted().await,
                None => std::future::pending().await,
            }
        };
        let received = tokio::select! {
            received = tokio::time::timeout(ATTACH_WAIT, session::recv(&mut ws)) => received,
            () = evicted => {
                tracing::debug!("agent host: a connection was evicted before its ATTACH");
                return;
            }
        };
        let attach = match received {
            Ok(Ok(Frame::Attach(attach))) => attach,
            Ok(Ok(_)) => {
                refuse(
                    &mut ws,
                    pre_auth.as_ref(),
                    LinkError::PROTOCOL,
                    "the first frame must be ATTACH",
                )
                .await;
                return;
            }
            Ok(Err(e)) => {
                tracing::debug!(?e, "agent host: the link closed before ATTACH");
                return;
            }
            Err(_) => {
                refuse(
                    &mut ws,
                    pre_auth.as_ref(),
                    LinkError::PROTOCOL,
                    "no ATTACH in time",
                )
                .await;
                return;
            }
        };
        if let Err((code, message)) = self.admit(&attach) {
            tracing::warn!(code, message, "agent host: refused an attach");
            refuse(&mut ws, pre_auth.as_ref(), code, message).await;
            return;
        }
        // Past its `ATTACH`: no longer one of the connections the admission
        // bound counts.
        drop(pre_auth);
        // A valid attach replaces the live connection: how a half-open one
        // is recovered. The displaced connection leaves `current` alone, so
        // this one clears it however it ends, its `HELLO` failing included.
        let cancel = Arc::new(Notify::new());
        {
            let mut current = self.lock_current();
            if let Some(previous) = current.replace(Arc::clone(&cancel)) {
                previous.notify_one();
            }
            // Not `mark_detached`: this connection's own end wakes the
            // connections waiting for room if it does not attach, and a
            // waiting connection outlives a replaced link.
            self.attached.store(false, Ordering::SeqCst);
        }
        let _current = CurrentConnection {
            host: self.as_ref(),
            cancel: Arc::clone(&cancel),
        };
        // The displaced connection's pump is gone before anything below
        // reads or purges what it could still change.
        let _reading = tokio::select! {
            biased;
            () = cancel.notified() => return,
            reading = tokio::time::timeout(ATTACH_WAIT, self.reading.lock()) => match reading {
                Ok(reading) => reading,
                Err(_) => {
                    tracing::warn!("agent host: the connection this attach replaces did not end; refusing it");
                    return;
                }
            },
        };
        // PRD #2662 M9a: a new daemon process adopts this host. The commands
        // the one before it was serving end here, unanswered, and their
        // frames go: nobody is left to answer them, and the new daemon must
        // not run them again.
        let before_adoption = before_adoption(&self.options.state);
        if attach.adopt && !before_adoption {
            let closed = self.conns.close_all();
            let dropped = self.link.drop_conn_frames();
            tracing::info!(
                closed,
                dropped,
                "agent host: a new daemon process adopts this host"
            );
        }
        let (state, generation, ran) = self.agent.state();
        let (out_head, out_tail) = self.link.out_range();
        let hello = Hello {
            link: LINK_VERSION,
            host_version: env!("DAD_VERSION").to_string(),
            boot_id: self.boot_id(),
            state,
            generation,
            out_head,
            out_tail,
            in_applied: self.link.applied(),
            input: (!before_adoption).then(|| self.link.input_counts()),
            ran: Some(ran),
            reads_repositories: true,
        };
        let hello = Frame::Hello(hello);
        let greeted = tokio::select! {
            biased;
            () = cancel.notified() => false,
            sent = session::send(&mut ws, &hello) => sent.is_ok(),
        };
        if !greeted {
            return;
        }
        {
            let current = self.lock_current();
            if !current.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel)) {
                // A newer attach replaced this one while it greeted.
                return;
            }
            self.attached.store(true, Ordering::SeqCst);
        }
        self.attaches.fetch_add(1, Ordering::SeqCst);
        // PRD #2662 M5a: a restore rewrote the resolver file; point it at
        // the stub again, and tell this daemon what was refused so far.
        self.repoint_dns();
        let table = self.net.snapshot();
        if !table.hosts.is_empty() {
            self.link.control(Frame::NetBlocked(table));
        }
        tracing::info!("agent host: a daemon attached");
        let ended = tokio::select! {
            biased;
            () = cancel.notified() => None,
            ended = session::pump(ws, &self.link, attach.out_acked, &self.inbound, PumpOptions { ping_every: None }) => Some(ended),
        };
        tracing::info!(?ended, "agent host: the link connection ended");
    }

    /// Mark no daemon attached, and wake the connections waiting for room in
    /// the log ([`conns::serve`]), which then stop waiting for a daemon that
    /// is gone (review N-R3-1).
    fn mark_detached(&self) {
        self.attached.store(false, Ordering::SeqCst);
        self.link.wake_conn_waiters();
    }

    fn lock_current(&self) -> std::sync::MutexGuard<'_, Option<Arc<Notify>>> {
        self.current.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Drop the live connection, if any (the e2e link cut).
    #[cfg(any(test, feature = "e2e"))]
    pub fn drop_link(&self) {
        let mut current = self.lock_current();
        if let Some(cancel) = current.take() {
            cancel.notify_one();
        }
        self.mark_detached();
    }

    fn boot_id(&self) -> String {
        self.boot_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(|| {
                crate::agent_link::random_hex(16).unwrap_or_else(|_| "unknown".to_string())
            })
            .clone()
    }

    /// Whether `attach` may attach: this link version, and the
    /// session key that claimed the host (the first attach claims it).
    fn admit(&self, attach: &Attach) -> Result<(), (&'static str, String)> {
        if attach.link != LINK_VERSION {
            return Err((
                LinkError::INCOMPATIBLE,
                format!(
                    "this agent host speaks link protocol {LINK_VERSION}; the daemon speaks {}",
                    attach.link
                ),
            ));
        }
        if attach.session_key.len() != 64
            || !attach.session_key.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err((
                LinkError::UNAUTHORIZED,
                "the session key is not 256 bits of hex".into(),
            ));
        }
        let mut key = self.session_key.lock().unwrap_or_else(|e| e.into_inner());
        match key.as_deref() {
            None => {
                self.check_claim(&attach.session_key)?;
                *key = Some(attach.session_key.clone());
                Ok(())
            }
            Some(claimed) if crate::agent_link::keys_match(claimed, &attach.session_key) => Ok(()),
            Some(_) => Err((
                LinkError::UNAUTHORIZED,
                "this agent host belongs to another session".into(),
            )),
        }
    }

    /// Whether `session_key` may claim the host: with a claim file, only the
    /// key its commitment names. Read at the first attach, not at boot: an
    /// actor resumed from its template's snapshot gets its own name then.
    fn check_claim(&self, session_key: &str) -> Result<(), (&'static str, String)> {
        let Some(file) = self.options.claim_file.as_deref() else {
            return Ok(());
        };
        let unverifiable = |why: String| {
            (
                LinkError::UNAUTHORIZED,
                format!("this agent host cannot check who created it: {why}"),
            )
        };
        let mut text = Vec::new();
        {
            use std::io::Read as _;
            std::fs::File::open(file)
                .and_then(|f| f.take(4096).read_to_end(&mut text))
                .map_err(|e| unverifiable(format!("{}: {e}", file.display())))?;
        }
        let text = String::from_utf8_lossy(&text);
        let commitment = crate::agent_link::claim_in(&text)
            .ok_or_else(|| unverifiable(format!("{} holds no claim", file.display())))?;
        if crate::agent_link::claim_matches(commitment, session_key) {
            Ok(())
        } else {
            Err((
                LinkError::UNAUTHORIZED,
                "this agent host admits only the daemon that created it".into(),
            ))
        }
    }

    /// Apply what the links deliver, in order, until the host stops.
    ///
    /// Keystrokes are never dropped while their generation runs: with no
    /// room for them this waits, which holds the link back. A daemon on link
    /// version 2 keeps fewer outstanding than the room
    /// ([`crate::agent_link::remote_pty::IN_WINDOW`] against
    /// [`agent::INPUT_BYTES`]), so this never waits for its keystrokes, and a
    /// signal, a resize, a hook reply or a process list behind them is
    /// applied at once.
    pub async fn run_inbound(self: Arc<Self>, mut inbound: mpsc::Receiver<Inbound>) {
        while let Some(item) = inbound.recv().await {
            match item {
                Inbound::Seq(Sequenced::In(bytes)) => {
                    match self.agent.route_input(bytes) {
                        agent::Route::Running(input, bytes) => {
                            if input.send(bytes).await == agent::Queued::Gone {
                                tracing::debug!(
                                    "agent host: keystrokes for a generation that ended"
                                );
                            }
                        }
                        agent::Route::Held => {}
                        // No generation to type into: done with them, unwritten.
                        agent::Route::Gone(bytes) => self.link.discard_input(bytes.len() as u64),
                    }
                }
                Inbound::Seq(Sequenced::Start(mut spec)) => {
                    // PRD #2662 M5a: what the agent's network allows.
                    self.net.set_allow(crate::agent_link::frame::NetAllow {
                        stamp: spec.allow_stamp(),
                        hosts: std::mem::take(&mut spec.allow),
                    });
                    // A spool for the generation's receivers.
                    let owner = crate::agent_link::remote_pty_owner(&spec.env);
                    if let (Some(pane), Some(agent)) = owner
                        && let Some(path) = self.mail.open(spec.generation, pane, agent).await
                    {
                        spec.env
                            .retain(|(k, _)| k != crate::inbox_receipt::ENV_INBOX_SPOOL);
                        spec.env.push((
                            crate::inbox_receipt::ENV_INBOX_SPOOL.to_string(),
                            path.to_string_lossy().into_owned(),
                        ));
                    }
                    // PRD #2662 M5b: its project first, which may take
                    // minutes, so not here.
                    if spec.checkout.is_some() {
                        checkout::start(&self, *spec);
                        continue;
                    }
                    let host = Arc::clone(&self);
                    // Spawning forks and may block: off the executor.
                    let _ =
                        tokio::task::spawn_blocking(move || host.agent.start(&host, *spec)).await;
                }
                Inbound::Seq(Sequenced::Signal { generation, signo }) => {
                    self.agent.signal(generation, signo)
                }
                Inbound::Seq(
                    body @ (Sequenced::ConnData { .. }
                    | Sequenced::ConnEof { .. }
                    | Sequenced::ConnClose { .. }),
                ) => {
                    if let Some(conn) = self.conns.deliver(body) {
                        self.push(Sequenced::ConnClose { conn });
                    }
                }
                // In order: whatever the daemon sent after this mail reaches
                // the agent only once it is applied.
                Inbound::Seq(Sequenced::Mail(mail)) => self.mail.apply(mail).await,
                Inbound::Seq(other) => {
                    tracing::warn!(
                        ?other,
                        "agent host: a host-bound frame the host does not take"
                    );
                }
                Inbound::Control(Frame::Resize { rows, cols }) => self.agent.resize(rows, cols),
                Inbound::Control(Frame::HookReply { conn, fin, bytes }) => {
                    self.hooks.reply(conn, fin, bytes)
                }
                Inbound::Control(Frame::Procs { req }) => {
                    let agent_pgid = self.agent.pgid();
                    let host_pid = std::process::id();
                    let hooks_exe = self.options.exe.clone();
                    let agent_uid = self.options.agent_uid;
                    let state = self.options.state.clone();
                    let (procs, deck_pids, usage) = tokio::task::spawn_blocking(move || {
                        let procs = procs::list();
                        // Review A5-2: the deck's own binary is the host's,
                        // and the one the agent's hooks run.
                        let own = std::path::PathBuf::from("/proc/self/exe");
                        let deck_pids = procs::deck_pids(
                            &procs,
                            host_pid,
                            &[own.as_path(), hooks_exe.as_path()],
                            agent_uid,
                        );
                        (procs, deck_pids, procs::usage(&state))
                    })
                    .await
                    .unwrap_or_default();
                    self.link
                        .control(Frame::ProcsReply(crate::agent_link::frame::ProcsReply {
                            req,
                            procs,
                            agent_pgid,
                            host_pid: Some(host_pid),
                            deck_pids,
                            usage,
                        }));
                }
                Inbound::Control(Frame::Mode(ask)) => {
                    let reply = self.agent.mode(ask.req);
                    let delay = e2e_mode_delay(&self);
                    if delay.is_zero() {
                        self.link.control(Frame::ModeReply(reply));
                    } else {
                        let link = Arc::clone(&self.link);
                        tokio::spawn(async move {
                            tokio::time::sleep(delay).await;
                            link.control(Frame::ModeReply(reply));
                        });
                    }
                }
                Inbound::Control(Frame::RingKeys { req }) => {
                    let link = Arc::clone(&self.link);
                    self.agent
                        .ring_keys(req, move |reply| link.control(Frame::RingKeysReply(reply)));
                }
                Inbound::Control(Frame::NetAllow(allow)) => self.net.set_allow(allow),
                Inbound::Control(Frame::Repository(ask)) => {
                    // PRD #2662 M9f: a fetch can take minutes, so not here.
                    let host = Arc::clone(&self);
                    tokio::spawn(async move {
                        let answer = checkout::read_repository(&host, ask).await;
                        host.link.control(Frame::RepositoryReply(answer));
                    });
                }
                Inbound::Control(Frame::Error(error)) => {
                    tracing::warn!(?error, "agent host: the daemon reported an error");
                }
                Inbound::Control(other) => {
                    tracing::debug!(?other, "agent host: ignoring a control frame");
                }
            }
        }
    }
}

/// The live connection's claim on [`Host::current`]: dropped however the
/// connection ends, it clears `current` and `attached` when they are still
/// this connection's.
struct CurrentConnection<'a> {
    host: &'a Host,
    cancel: Arc<Notify>,
}

impl Drop for CurrentConnection<'_> {
    fn drop(&mut self) {
        let mut current = self.host.lock_current();
        if current
            .as_ref()
            .is_some_and(|c| Arc::ptr_eq(c, &self.cancel))
        {
            *current = None;
            self.host.mark_detached();
        }
    }
}

/// Tell a connection why it is refused, then close it: within
/// [`server::REFUSE_WAIT`], and at once if it is evicted meanwhile, so a
/// peer that does not read its refusal does not keep the connection.
pub(crate) async fn refuse<S>(
    ws: &mut LinkSocket<S>,
    pre_auth: Option<&server::PreAuth>,
    code: &str,
    message: impl Into<String>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let error = Frame::Error(LinkError::new(code, message));
    let told = async {
        if session::send(ws, &error).await.is_ok() {
            let _ = ws.close(None).await;
        }
    };
    let evicted = async {
        match pre_auth {
            Some(slot) => slot.evicted().await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = tokio::time::timeout(server::REFUSE_WAIT, told) => {}
        () = evicted => {
            tracing::debug!("agent host: a refused connection was evicted");
        }
    }
}

/// `dot-agent-deck agent-host`: run until killed.
pub fn run(options: HostOptions) -> std::process::ExitCode {
    // Before the runtime's threads exist: [`hooks::bind`] runs as the agent
    // for a moment.
    let listeners = match Listeners::bind(&options) {
        Ok(listeners) => listeners,
        Err(e) => {
            eprintln!("dot-agent-deck agent-host: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("dot-agent-deck agent-host: cannot start its runtime: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    match runtime.block_on(serve_bound(options, listeners)) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dot-agent-deck agent-host: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// The agent's sockets, bound ([`Listeners::bind`]).
pub struct Listeners {
    hook: std::os::unix::net::UnixListener,
    attach: std::os::unix::net::UnixListener,
}

impl Listeners {
    /// Bind the hook socket and the agent attach socket ([`hooks::bind`],
    /// [`hooks::bind_attach`]).
    pub fn bind(options: &HostOptions) -> std::io::Result<Self> {
        let hook = hooks::bind(options).map_err(|e| {
            std::io::Error::new(e.kind(), format!("cannot bind the hook socket: {e}"))
        })?;
        let attach = hooks::bind_attach(options).map_err(|e| {
            std::io::Error::new(e.kind(), format!("cannot bind the attach socket: {e}"))
        })?;
        Ok(Self { hook, attach })
    }
}

/// Serve the host: the agent's sockets, the HTTP listener, and the inbound
/// consumer. Returns only on a setup error. Binds the agent's sockets
/// itself, for a host that does not run its agent as another uid (the
/// tests').
#[cfg(test)]
pub async fn serve(options: HostOptions) -> std::io::Result<()> {
    let listeners = Listeners::bind(&options)?;
    serve_bound(options, listeners).await
}

/// [`serve`] with the agent's sockets already bound ([`Listeners::bind`]).
pub async fn serve_bound(options: HostOptions, listeners: Listeners) -> std::io::Result<()> {
    std::fs::create_dir_all(&options.state)?;
    let exit_with_parent = options.exit_with_parent;
    // PRD #2662 M5a: the DNS stub, as root in an actor (not on the e2e
    // direct host, which exits with its daemon).
    let in_actor = options.claim_file.is_some() && !exit_with_parent;
    let (mut host, inbound) = Host::new(options);
    if dns::stub_wanted(in_actor) {
        let upstream: dns::Upstream = Arc::new(Mutex::new(None));
        match dns::serve(dns::STUB_ADDR, Arc::clone(&host.net), Arc::clone(&upstream)).await {
            Ok(()) => {
                if let Some(h) = Arc::get_mut(&mut host) {
                    h.dns_upstream = Some(upstream);
                }
                host.repoint_dns();
            }
            Err(e) => {
                tracing::warn!(error = %e, "agent host: the DNS stub could not start; blocked hosts will not be reported")
            }
        }
    }
    let host = host;
    tokio::spawn(send_blocked(Arc::clone(&host)));
    hooks::listen(&host, listeners.hook)?;
    conns::listen_attach(&host, listeners.attach)?;
    tokio::spawn(Arc::clone(&host).run_inbound(inbound));
    tokio::spawn(flush_mail(Arc::clone(&host)));
    tokio::spawn(exit_on_terminate(Arc::clone(&host), exit_with_parent));
    #[cfg(feature = "e2e")]
    tokio::spawn(watch_drop_link(Arc::clone(&host)));
    server::serve_http(host).await
}

/// PRD #2662 M5a: send the daemon the table of refused names each time it
/// changes, at most once a second.
async fn send_blocked(host: Arc<Host>) {
    loop {
        host.net.changed.notified().await;
        host.link.control(Frame::NetBlocked(host.net.snapshot()));
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Send the daemon the agent's receipt records every
/// [`mail::FLUSH_EVERY`], for the ones no connection carried ahead of its
/// bytes (a receiver whose connection was lost after it published).
async fn flush_mail(host: Arc<Host>) {
    loop {
        tokio::time::sleep(mail::FLUSH_EVERY).await;
        host.mail.flush().await;
    }
}

/// How long a host whose parent is gone waits, detached, for a daemon to
/// adopt it ([`HostOptions::exit_with_parent`]).
pub const ORPHAN_GRACE: Duration = Duration::from_secs(60);

/// End the agent's process group and exit on `SIGTERM`, `SIGINT`, or — with
/// `with_parent` — once the host's parent is gone and no daemon has been
/// attached for [`ORPHAN_GRACE`]. Its agent runs in a session of its own, so
/// it would otherwise outlive the host.
async fn exit_on_terminate(host: Arc<Host>, with_parent: bool) {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut int)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        tracing::warn!("agent host: cannot watch for SIGTERM");
        return;
    };
    // SAFETY: `getppid(2)` has no preconditions.
    let parent = unsafe { libc::getppid() };
    let orphaned = async {
        let mut detached_since: Option<tokio::time::Instant> = None;
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            // SAFETY: as above.
            if !with_parent || unsafe { libc::getppid() } == parent || host.attached() {
                detached_since = None;
                continue;
            }
            let since = *detached_since.get_or_insert_with(tokio::time::Instant::now);
            if since.elapsed() >= ORPHAN_GRACE {
                return;
            }
        }
    };
    tokio::select! {
        _ = term.recv() => tracing::info!("agent host: SIGTERM"),
        _ = int.recv() => tracing::info!("agent host: SIGINT"),
        () = orphaned => tracing::info!("agent host: its parent is gone, and no daemon adopted it"),
    }
    host.agent.kill_all();
    std::process::exit(0);
}

/// In an `e2e` build: drop the link whenever [`E2E_DROP_LINK_FILE`]
/// appears, and keep it down while the file exists ([`server`] refuses the
/// upgrade meanwhile).
#[cfg(feature = "e2e")]
async fn watch_drop_link(host: Arc<Host>) {
    let flag = host.options.state.join(E2E_DROP_LINK_FILE);
    let status_path = host.options.state.join(E2E_STATUS_FILE);
    let mut written = String::new();
    let blocked_file = host.options.state.join(E2E_NET_BLOCKED_FILE);
    loop {
        if flag.exists() && host.attached() {
            tracing::info!("agent host: e2e link cut");
            host.drop_link();
        }
        // PRD #2662 M5a: refusals the stub would have counted.
        if let Some(names) = take_refused(&blocked_file) {
            for name in names.lines().map(str::trim).filter(|n| !n.is_empty()) {
                host.net.refused(name, crate::agent_link::frame::unix_now());
            }
        }
        let (state, generation, _) = host.agent.state();
        let status = serde_json::json!({
            "attached": host.attached(),
            "attaches": host.attaches.load(Ordering::SeqCst),
            "state": state,
            "generation": generation,
            "out_tail": host.link.out_range().1,
            "in_applied": host.link.applied(),
            "allow": host.net.allow_list(),
            "size": host.agent.size(),
        })
        .to_string();
        if status != written {
            let tmp = host.options.state.join(format!("{E2E_STATUS_FILE}.tmp"));
            if std::fs::write(&tmp, &status).is_ok() && std::fs::rename(&tmp, &status_path).is_ok()
            {
                written = status;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Read and remove [`E2E_NET_BLOCKED_FILE`]. A test creates the file empty and
/// then writes it, so an empty one is left for the next look.
#[cfg(any(test, feature = "e2e"))]
fn take_refused(file: &std::path::Path) -> Option<String> {
    let names = std::fs::read_to_string(file)
        .ok()
        .filter(|n| !n.is_empty())?;
    let _ = std::fs::remove_file(file);
    Some(names)
}

/// In an `e2e` build: how long to hold each answer to the daemon's mode
/// question, as [`E2E_MODE_DELAY_FILE`] says in milliseconds; none without
/// the file.
fn e2e_mode_delay(host: &Host) -> Duration {
    #[cfg(feature = "e2e")]
    {
        std::fs::read_to_string(host.options.state.join(E2E_MODE_DELAY_FILE))
            .ok()
            .and_then(|text| text.trim().parse::<u64>().ok())
            .map_or(Duration::ZERO, Duration::from_millis)
    }
    #[cfg(not(feature = "e2e"))]
    {
        let _ = host;
        Duration::ZERO
    }
}

/// Where the host keeps the copies of long messages ([`mail::copy_name`]):
/// the `.dot-agent-deck` directory of the agent's home, as a local agent's
/// long messages are kept in its project's.
pub(crate) fn copies_dir(home: &std::path::Path) -> std::path::PathBuf {
    home.join(".dot-agent-deck")
}

/// In an `e2e` or test build: whether [`E2E_BEFORE_ADOPTION_FILE`] makes
/// the host answer as one from before adoption.
fn before_adoption(state: &std::path::Path) -> bool {
    #[cfg(any(test, feature = "e2e"))]
    {
        state.join(E2E_BEFORE_ADOPTION_FILE).exists()
    }
    #[cfg(not(any(test, feature = "e2e")))]
    {
        let _ = state;
        false
    }
}

/// In an `e2e` or test build: whether [`E2E_HOLD_INPUT_WRITE_FILE`] holds
/// keystrokes before they are written.
pub(crate) fn input_write_held(state: &std::path::Path) -> bool {
    #[cfg(any(test, feature = "e2e"))]
    {
        state.join(E2E_HOLD_INPUT_WRITE_FILE).exists()
    }
    #[cfg(not(any(test, feature = "e2e")))]
    {
        let _ = state;
        false
    }
}

/// In an `e2e` build: whether [`E2E_HOLD_INPUT_DONE_FILE`] holds back the
/// count of the keystrokes written now.
pub(crate) fn input_done_held(state: &std::path::Path) -> bool {
    #[cfg(feature = "e2e")]
    {
        state.join(E2E_HOLD_INPUT_DONE_FILE).exists()
    }
    #[cfg(not(feature = "e2e"))]
    {
        let _ = state;
        false
    }
}

/// Whether the e2e link cut holds the link down now.
pub(crate) fn link_held_down(host: &Host) -> bool {
    #[cfg(feature = "e2e")]
    {
        host.options.state.join(E2E_DROP_LINK_FILE).exists()
    }
    #[cfg(not(feature = "e2e"))]
    {
        let _ = host;
        false
    }
}

/// The state [`Hello`] reports.
pub(crate) fn host_state(running: bool, started_any: bool) -> HostState {
    match (running, started_any) {
        (true, _) => HostState::Running,
        (false, true) => HostState::Exited,
        (false, false) => HostState::Empty,
    }
}

/// Test helpers shared by the host's tests.
#[cfg(test)]
pub(crate) mod test_support {
    use std::io::Read as _;

    /// How long one step of a host or link test may take: each takes well
    /// under a second on Linux and macOS alike, or a few where the agent
    /// sleeps, so a step past this is stuck, and the test fails naming it
    /// rather than running into nextest's timeout with nothing said.
    pub(crate) const STEP: std::time::Duration = std::time::Duration::from_secs(30);

    /// Run `step` on a thread of its own and wait for it at most [`STEP`],
    /// failing with `what` when it does not finish.
    pub(crate) fn bounded<T: Send + 'static>(
        what: &str,
        step: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(step());
        });
        rx.recv_timeout(STEP)
            .unwrap_or_else(|e| panic!("{what}: not done within {STEP:?} ({e})"))
    }

    /// Read `stream` into `seen` until its other end finishes sending, keeping
    /// what came before an error. It asks again every few milliseconds rather than
    /// blocking: macOS can leave a thread that is blocked in `recv` on a Unix
    /// socket asleep after the other end's half-close, with the end of file
    /// already there to read.
    pub(crate) fn read_to_eof(
        stream: &mut std::os::unix::net::UnixStream,
        seen: &mut String,
    ) -> std::io::Result<()> {
        stream.set_nonblocking(true)?;
        let mut buf = [0u8; 4096];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => return stream.set_nonblocking(false),
                Ok(n) => seen.push_str(&String::from_utf8_lossy(&buf[..n])),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Finish sending on `stream`, then read it until its other end finishes,
    /// at most [`STEP`]: [`read_to_eof`] for a test on a runtime. It reads on a
    /// thread of its own, because a runtime asks the socket again only when it
    /// is told that there is something to read, the wake-up that can be lost.
    /// What was read comes back with the error that ended it, if one did.
    pub(crate) async fn finish_and_read(
        stream: tokio::net::UnixStream,
    ) -> (std::io::Result<()>, String) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut stream = stream.into_std().expect("the test's own socket");
        std::thread::spawn(move || {
            let mut seen = String::new();
            // A peer that already closed refuses the half-close on macOS; the
            // read below says what it left.
            let _ = stream.shutdown(std::net::Shutdown::Write);
            let ended = read_to_eof(&mut stream, &mut seen);
            let _ = tx.send((ended, seen));
        });
        tokio::time::timeout(STEP, rx)
            .await
            .unwrap_or_else(|_| panic!("the other end did not finish within {STEP:?}"))
            .expect("the reading thread answers")
    }

    /// A `python3` to run inside a generation, `None` when there is none.
    pub(crate) fn python3() -> Option<std::path::PathBuf> {
        ["/usr/bin/python3", "/bin/python3"]
            .into_iter()
            .map(std::path::PathBuf::from)
            .chain(std::env::var_os("PATH").into_iter().flat_map(|path| {
                std::env::split_paths(&path)
                    .map(|dir| dir.join("python3"))
                    .collect::<Vec<_>>()
            }))
            .find(|p| p.is_file())
    }

    /// A shell prefix for a generation's command that relays each
    /// `(listen, to)` pair in the background: a connection to `listen` is
    /// carried to `to` from inside the generation, so the host serves it
    /// (audit M1 serves only the running generation's processes). It never
    /// blocks in `recv`, which macOS can leave asleep at the end of a stream.
    pub(crate) fn relays(pairs: &[(&std::path::Path, &std::path::Path)]) -> String {
        const RELAY: &str = r#"import select,socket,sys,threading
srv=socket.socket(socket.AF_UNIX)
srv.bind(sys.argv[1])
srv.listen(16)
def pipe(a,b):
    while True:
        select.select([a],[],[],0.05)
        try:
            d=a.recv(65536,socket.MSG_DONTWAIT)
        except BlockingIOError:
            continue
        except OSError:
            d=b""
        if not d:
            try:
                b.shutdown(socket.SHUT_WR)
            except OSError:
                pass
            return
        b.sendall(d)
while True:
    c,_=srv.accept()
    t=socket.socket(socket.AF_UNIX)
    t.connect(sys.argv[2])
    threading.Thread(target=pipe,args=(c,t),daemon=True).start()
    threading.Thread(target=pipe,args=(t,c),daemon=True).start()
"#;
        let python = python3().expect("python3, to relay the agent's connections in a test");
        pairs
            .iter()
            .map(|(listen, to)| {
                format!(
                    "{} -c '{}' {} {} & ",
                    python.display(),
                    // No `'` in the script, so it goes in single quotes whole.
                    RELAY,
                    listen.display(),
                    to.display()
                )
            })
            .collect()
    }

    /// [`connect`] from a thread with no runtime.
    pub(crate) fn connect_blocking(path: &std::path::Path) -> std::os::unix::net::UnixStream {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            match std::os::unix::net::UnixStream::connect(path) {
                Ok(stream) => return stream,
                Err(error) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the relay at {} never listened: {error}",
                        path.display()
                    );
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        }
    }

    /// Connect to a relay [`relays`] started, waiting for it to listen.
    pub(crate) async fn connect(path: &std::path::Path) -> tokio::net::UnixStream {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            match tokio::net::UnixStream::connect(path).await {
                Ok(stream) => return stream,
                Err(error) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the relay at {} never listened: {error}",
                        path.display()
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    #[test]
    fn listen_parses_tcp_and_absolute_unix_only() {
        assert_eq!(
            "tcp:127.0.0.1:0".parse::<Listen>(),
            Ok(Listen::Tcp("127.0.0.1:0".parse().unwrap()))
        );
        assert_eq!(
            "unix:/run/x.sock".parse::<Listen>(),
            Ok(Listen::Unix(PathBuf::from("/run/x.sock")))
        );
        assert!("unix:rel.sock".parse::<Listen>().is_err());
        assert!("0.0.0.0:80".parse::<Listen>().is_err());
        assert!("tcp:nope".parse::<Listen>().is_err());
    }

    fn options() -> HostOptions {
        HostOptions {
            listen: Listen::Tcp("127.0.0.1:0".parse().unwrap()),
            state: PathBuf::from("/nonexistent"),
            hook_socket: PathBuf::from("/nonexistent/h.sock"),
            home: PathBuf::from("/nonexistent"),
            work: PathBuf::from("/nonexistent"),
            agent_uid: None,
            exe: PathBuf::from("/nonexistent"),
            exit_with_parent: false,
            claim_file: None,
        }
    }

    fn attach(key: &str, link: u32) -> Attach {
        Attach {
            adopt: false,
            link,
            daemon_version: "t".into(),
            session_key: key.into(),
            out_acked: 0,
        }
    }

    /// The first attach claims the host; a later one must present the same
    /// key, and another link version is refused before the key counts.
    #[test]
    fn the_first_attach_claims_the_host() {
        let (host, _rx) = Host::new(options());
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        assert_eq!(host.admit(&attach(&a, LINK_VERSION)), Ok(()));
        assert_eq!(host.admit(&attach(&a, LINK_VERSION)), Ok(()));
        assert_eq!(
            host.admit(&attach(&b, LINK_VERSION)).unwrap_err().0,
            LinkError::UNAUTHORIZED
        );
        for other in [LINK_VERSION - 1, LINK_VERSION + 1] {
            assert_eq!(
                host.admit(&attach(&a, other)).unwrap_err().0,
                LinkError::INCOMPATIBLE
            );
        }
        assert_eq!(
            host.admit(&attach("short", LINK_VERSION)).unwrap_err().0,
            LinkError::UNAUTHORIZED
        );
    }

    /// A WebSocket pair over an in-memory duplex: the daemon's end, the
    /// host's end.
    async fn ws_pair() -> (
        LinkSocket<tokio::io::DuplexStream>,
        LinkSocket<tokio::io::DuplexStream>,
    ) {
        use crate::agent_link::transport::Metered;
        use tokio_tungstenite::WebSocketStream;
        use tokio_tungstenite::tungstenite::protocol::Role;
        let (a, b) = tokio::io::duplex(1 << 16);
        (
            WebSocketStream::from_raw_socket(Metered::new(a), Role::Client, None).await,
            WebSocketStream::from_raw_socket(Metered::new(b), Role::Server, None).await,
        )
    }

    /// A replacing attach whose `HELLO` cannot be sent (its daemon is
    /// already gone) leaves the host detached, not marked attached with no
    /// connection: the connection it displaced has ended, and so has it.
    #[tokio::test]
    async fn a_replacing_attach_that_fails_its_hello_leaves_the_host_detached() {
        let (host, _rx) = Host::new(options());
        let key = "a".repeat(64);

        let (mut daemon, host_end) = ws_pair().await;
        let first_host = Arc::clone(&host);
        let first =
            tokio::spawn(async move { first_host.serve_admitted_link(host_end, None).await });
        session::send(&mut daemon, &Frame::Attach(attach(&key, LINK_VERSION)))
            .await
            .unwrap();
        assert!(matches!(
            session::recv(&mut daemon).await.unwrap(),
            Frame::Hello(_)
        ));
        for _ in 0..200 {
            if host.attached() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(host.attached(), "the first connection attached");

        let (mut gone, host_end) = ws_pair().await;
        session::send(&mut gone, &Frame::Attach(attach(&key, LINK_VERSION)))
            .await
            .unwrap();
        drop(gone);
        host.serve_admitted_link(host_end, None).await;
        tokio::time::timeout(Duration::from_secs(5), first)
            .await
            .expect("the displaced connection ends")
            .unwrap();
        assert!(!host.attached(), "no connection, so not attached");
        assert!(host.lock_current().is_none(), "no live connection recorded");
        drop(daemon);
    }

    #[test]
    fn host_state_reads_running_then_exited() {
        assert_eq!(host_state(false, false), HostState::Empty);
        assert_eq!(host_state(true, true), HostState::Running);
        assert_eq!(host_state(false, true), HostState::Exited);
    }

    /// The e2e seam's file is created empty and then written: a read between
    /// the two leaves it for its writer instead of removing the names unread.
    #[test]
    fn an_empty_refusals_file_is_left_for_its_writer() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(E2E_NET_BLOCKED_FILE);
        let mut file = std::fs::File::create(&path).unwrap();
        assert_eq!(take_refused(&path), None);
        file.write_all(b"docs.example.com\n").unwrap();
        assert_eq!(take_refused(&path).as_deref(), Some("docs.example.com\n"));
        assert!(!path.exists());
    }

    /// Scenario: An agent opens as many hook connections as the host serves at once and keeps them open, then opens two on the attach socket. The first takes the one slot the attach socket's listener already held and is refused (no daemon is attached); the second waits in the socket's backlog instead of being taken past the shared budget, and is taken as soon as one hook connection closes.
    #[spec("substrate/host/007")]
    #[tokio::test]
    async fn host_007_the_hook_and_attach_sockets_share_one_budget() {
        use tokio::io::AsyncReadExt as _;
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let options = HostOptions {
            hook_socket: base.join("sock/h.sock"),
            state: base.join("state"),
            ..options()
        };
        let listeners = Listeners::bind(&options).unwrap();
        let (hook_path, attach_path) = (options.hook_socket.clone(), options.attach_socket());
        let (host, _rx) = Host::new(options);
        hooks::listen(&host, listeners.hook).unwrap();
        conns::listen_attach(&host, listeners.attach).unwrap();
        let mut held = Vec::new();
        for _ in 0..conns::CONNECTIONS {
            held.push(tokio::net::UnixStream::connect(&hook_path).await.unwrap());
        }
        // Every slot is taken once the host has accepted them all.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while host.conn_slots.available_permits() > 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "the hook connections were not taken"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let mut byte = [0u8; 1];
        let mut first = tokio::net::UnixStream::connect(&attach_path).await.unwrap();
        let first =
            tokio::time::timeout(std::time::Duration::from_secs(3), first.read(&mut byte)).await;
        assert!(matches!(first, Ok(Ok(0))), "{first:?}");
        let mut attach = tokio::net::UnixStream::connect(&attach_path).await.unwrap();
        let early = tokio::time::timeout(
            std::time::Duration::from_millis(300),
            attach.read(&mut byte),
        )
        .await;
        assert!(
            early.is_err(),
            "the attach connection was taken past the budget: {early:?}"
        );
        drop(held.pop());
        let later =
            tokio::time::timeout(std::time::Duration::from_secs(3), attach.read(&mut byte)).await;
        assert!(
            matches!(later, Ok(Ok(0))),
            "the attach connection is taken, and refused with no daemon, once a slot frees: {later:?}"
        );
    }
}
