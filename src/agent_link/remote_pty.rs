//! PRD #2662 M2: the daemon's side of the link — a PTY whose far end is an
//! agent host.
//!
//! The registry spawns a remote pane through the same seam as a local one:
//! [`RemoteLaunch::start`] returns an [`AgentPty`] whose pieces implement
//! portable-pty's traits over a [`LinkSession`], so `RunningAgent`, the
//! bus, attach, replay, resize and both clients run their current code:
//!
//! - the reader yields the generation's `OUT` bytes and returns `Ok(0)` only
//!   after its `exited` event, so a cut link never reads as an exit;
//! - the writer appends `IN` frames to the link's log, and fails with "the
//!   agent is reconnecting" when the log is full while the link is down;
//! - the master's `resize` sends `RESIZE` (re-sent after every attach);
//! - the child answers the teardown's signal request
//!   ([`crate::platform::proc::answer_signal_request`]) with a `SIGNAL`, and
//!   reports no pid; `try_wait`/`wait` read the generation's exit. A
//!   `SIGKILL` the host never confirms ends the generation anyway after
//!   [`KILL_CONFIRM_LIMIT`], so a link that stays down cannot hold a
//!   teardown forever.
//!
//! [`LinkSession`] runs one thread with its own runtime per remote pane: it
//! dials, attaches with the session key it minted, replays, pumps, and on
//! any end of the connection reconnects with backoff (100 ms doubling to
//! 5 s, with jitter). Hook connections the agent made inside the host are
//! relayed into this daemon's own hook socket, so the daemon's hook handling
//! runs unchanged; the reply goes back as `HOOK_REPLY`.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use portable_pty::{ExitStatus, PtySize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, mpsc};

use super::frame::{
    Attach, Event, Frame, LINK_VERSION, LinkError, MIN_LINK_VERSION, Sequenced, StartSpec,
    negotiate,
};
use super::log::Bound;
use super::session::{self, Inbound, LinkEnd, PING_EVERY, PumpOptions};
use super::transport::{LinkTransport, open_link};
use crate::agent_pty::{AgentPty, AgentPtyError};

/// How long a `SIGKILL` waits for the host's `exited` before the
/// generation is ended without it.
#[cfg(not(test))]
pub const KILL_CONFIRM_LIMIT: Duration = Duration::from_secs(10);
/// Shortened for the unit tests, which wait it out.
#[cfg(test)]
pub const KILL_CONFIRM_LIMIT: Duration = Duration::from_secs(1);

/// The first reconnect waits this long; each failure doubles it.
const BACKOFF_FIRST: Duration = Duration::from_millis(100);
/// The longest a reconnect waits.
const BACKOFF_MAX: Duration = Duration::from_secs(5);
/// How long a dial, the upgrade and the greeting may take together.
const CONNECT_LIMIT: Duration = Duration::from_secs(10);

/// What the visible line says when the host's log overflowed while the
/// link was down.
pub const GAP_NOTICE: &str =
    "\r\n[dot-agent-deck] output from while the agent link was down was cut\r\n";

/// Where a pane's link stands, for the clients (M2's record view).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum LinkState {
    /// Never connected yet.
    Starting = 0,
    Connected = 1,
    Reconnecting = 2,
    /// The host refused the session for good (a key or version mismatch).
    Failed = 3,
}

impl LinkState {
    /// What both clients are told ([`crate::agent_pty::LinkView`]).
    pub fn view(self) -> crate::agent_pty::LinkView {
        match self {
            LinkState::Starting => crate::agent_pty::LinkView::Starting,
            LinkState::Connected => crate::agent_pty::LinkView::Connected,
            LinkState::Reconnecting => crate::agent_pty::LinkView::Reconnecting,
            LinkState::Failed => crate::agent_pty::LinkView::Failed,
        }
    }

    fn from_u8(value: u8) -> Self {
        match value {
            1 => LinkState::Connected,
            2 => LinkState::Reconnecting,
            3 => LinkState::Failed,
            _ => LinkState::Starting,
        }
    }
}

/// A provisioned agent host, ready to start a generation on.
pub struct RemoteLaunch {
    transport: Arc<dyn LinkTransport>,
    /// Send the pane's requested cwd to the host (the direct provisioner,
    /// whose host shares the daemon's filesystem); otherwise the host's
    /// work directory is used.
    pass_cwd: bool,
    /// The daemon's own hook socket, hooks are relayed into.
    hook_socket: Option<PathBuf>,
    /// Run when the session ends: stops the host (or deletes its actor).
    cleanup: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// The actor this host runs in, `(atespace, actor)`; `None` for the
    /// direct provisioner's host.
    actor: Option<(String, String)>,
    /// The session [`Self::start`] opened, for [`Self::view`].
    session: Mutex<std::sync::Weak<LinkSession>>,
    /// Told each change of the link's state, once the registry has
    /// published the pane ([`Self::watch_link`]).
    watcher: Arc<Mutex<Option<LinkWatcher>>>,
}

/// Told each change of a pane's link state.
pub type LinkWatcher = Box<dyn Fn(LinkState) + Send + Sync>;

impl std::fmt::Debug for RemoteLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteLaunch")
            .field("transport", &self.transport.describe())
            .field("pass_cwd", &self.pass_cwd)
            .finish_non_exhaustive()
    }
}

/// What a remote generation starts as: the parts of a spawn the host needs.
#[derive(Debug, Clone)]
pub struct RemoteStart {
    pub agent_type: Option<String>,
    pub command: Option<String>,
    pub shell: Option<String>,
    pub cwd: Option<String>,
    /// The pane's environment overlay, without the daemon machine's own
    /// endpoints ([`crate::agent_pty::remote_pane_env`]).
    pub env: Vec<(String, String)>,
    pub rows: u16,
    pub cols: u16,
    pub role: Option<serde_json::Value>,
}

impl RemoteLaunch {
    /// A launch over `transport`. `cleanup` runs once the pane's session
    /// ends (its last handle dropped).
    pub fn new(
        transport: Arc<dyn LinkTransport>,
        pass_cwd: bool,
        hook_socket: Option<PathBuf>,
        cleanup: Box<dyn FnOnce() + Send>,
    ) -> Self {
        Self {
            transport,
            pass_cwd,
            hook_socket,
            cleanup: Mutex::new(Some(cleanup)),
            actor: None,
            session: Mutex::new(std::sync::Weak::new()),
            watcher: Arc::new(Mutex::new(None)),
        }
    }

    /// This launch's host runs in `actor` of `atespace`.
    pub fn in_actor(mut self, atespace: String, actor: String) -> Self {
        self.actor = Some((atespace, actor));
        self
    }

    /// Call `watcher` on each later change of the link's state.
    pub fn watch_link(&self, watcher: LinkWatcher) {
        *self.watcher.lock().unwrap_or_else(|e| e.into_inner()) = Some(watcher);
    }

    /// Where the link stands: [`LinkState::Starting`] before
    /// [`Self::start`], and after the session ended.
    pub fn link_state(&self) -> LinkState {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
            .map(|s| s.link_state())
            .unwrap_or(LinkState::Starting)
    }

    /// The record's view of this placement ([`crate::agent_pty::AgentRecord::placement`]).
    pub fn view(&self) -> crate::agent_pty::PlacementView {
        crate::agent_pty::PlacementView {
            runs_in: crate::daemon_protocol::RunsIn::Substrate,
            atespace: self.actor.as_ref().map(|(a, _)| a.clone()),
            actor: self.actor.as_ref().map(|(_, n)| n.clone()),
            link: self.link_state().view(),
        }
    }

    /// Where the host is, for messages.
    pub fn describe(&self) -> String {
        self.transport.describe()
    }

    /// Start the agent on the host: a session that connects in the
    /// background, and the PTY over it. Generation 1; a respawn provisions a
    /// new launch.
    pub fn start(&self, start: RemoteStart) -> Result<AgentPty, AgentPtyError> {
        let cleanup = self
            .cleanup
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .ok_or_else(|| AgentPtyError::Spawn("this agent host was already started".into()))?;
        let session = LinkSession::open(
            Arc::clone(&self.transport),
            self.hook_socket.clone(),
            cleanup,
            (start.rows, start.cols),
            Arc::clone(&self.watcher),
        )
        .map_err(|e| AgentPtyError::Spawn(format!("cannot start the agent link: {e}")))?;
        *self.session.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&session);
        let generation = 1;
        let spec = StartSpec {
            generation,
            agent_type: start.agent_type,
            command: start.command.clone(),
            shell: start.shell,
            cwd: if self.pass_cwd { start.cwd } else { None },
            env: start.env,
            rows: start.rows,
            cols: start.cols,
            role: start.role,
        };
        let reader = session.start_generation(spec)?;
        let argv = start
            .command
            .map(|c| vec![std::ffi::OsString::from(c)])
            .unwrap_or_default();
        Ok(AgentPty {
            child: Box::new(RemoteChild {
                session: Arc::clone(&session),
                generation,
            }),
            master: Box::new(RemoteMaster {
                session: Arc::clone(&session),
            }),
            writer: Box::new(RemoteWriter {
                session: Arc::clone(&session),
            }),
            reader: Box::new(reader),
            process_group: crate::platform::proc::AgentProcessGroup::adopt(None),
            argv,
            #[cfg(target_os = "linux")]
            opened: None,
            launch_dir: None,
            launch_dir_moved_from: None,
            launch_dir_identity: None,
        })
    }
}

/// Link sessions whose cleanup has not finished yet, across the process:
/// what [`wait_for_cleanups`] waits on.
static PENDING_CLEANUPS: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

fn cleanup_finished() {
    let (count, done) = &PENDING_CLEANUPS;
    let mut count = count.lock().unwrap_or_else(|e| e.into_inner());
    *count = count.saturating_sub(1);
    done.notify_all();
}

/// Wait until every link session in this process has stopped and run its
/// cleanup (for an agent in Substrate, deleting its actor), or until
/// `deadline`. The daemon's shutdown calls it after stopping its agents, so
/// it does not exit while an actor's delete is still on its way. Returns how
/// many cleanups were still pending at the deadline.
pub fn wait_for_cleanups(deadline: std::time::Instant) -> usize {
    let (count, done) = &PENDING_CLEANUPS;
    let mut count = count.lock().unwrap_or_else(|e| e.into_inner());
    while *count > 0 {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        count = done
            .wait_timeout(count, left)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
    *count
}

/// One remote pane's link, kept across reconnects. Dropping the last handle
/// stops it and runs the launch's cleanup.
pub struct LinkSession {
    core: Arc<Core>,
}

impl std::fmt::Debug for LinkSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkSession")
            .field("transport", &self.core.transport.describe())
            .field("link", &self.core.link_state())
            .finish_non_exhaustive()
    }
}

struct Core {
    transport: Arc<dyn LinkTransport>,
    hook_socket: Option<PathBuf>,
    session_key: String,
    /// The host process the session attached to first: a different one
    /// means the host restarted, and its agent and its log with it.
    boot_id: Mutex<Option<String>>,
    end: Arc<LinkEnd>,
    gens: Mutex<HashMap<u32, Gen>>,
    exited: Condvar,
    size: Mutex<(u16, u16)>,
    link: AtomicU8,
    stopping: AtomicBool,
    stop: Notify,
    /// Why the session ended for good, once it has: a generation started
    /// after that ends at once with it.
    failed: Mutex<Option<String>>,
    cleanup: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    watcher: Arc<Mutex<Option<LinkWatcher>>>,
}

#[derive(Default)]
struct Gen {
    out: Option<std_mpsc::Sender<Vec<u8>>>,
    exit: Option<ExitStatus>,
}

impl LinkSession {
    fn open(
        transport: Arc<dyn LinkTransport>,
        hook_socket: Option<PathBuf>,
        cleanup: Box<dyn FnOnce() + Send>,
        size: (u16, u16),
        watcher: Arc<Mutex<Option<LinkWatcher>>>,
    ) -> std::io::Result<Arc<Self>> {
        let core = Arc::new(Core {
            transport,
            hook_socket,
            session_key: super::random_hex(32)?,
            boot_id: Mutex::new(None),
            end: Arc::new(LinkEnd::new(Bound::DAEMON)),
            gens: Mutex::new(HashMap::new()),
            exited: Condvar::new(),
            size: Mutex::new(size),
            link: AtomicU8::new(LinkState::Starting as u8),
            stopping: AtomicBool::new(false),
            stop: Notify::new(),
            failed: Mutex::new(None),
            cleanup: Mutex::new(Some(cleanup)),
            watcher,
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let thread_core = Arc::clone(&core);
        *PENDING_CLEANUPS.0.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        let spawned = std::thread::Builder::new()
            .name("agent-link".into())
            .spawn(move || {
                runtime.block_on(thread_core.clone().run());
                // Whatever the run left (a pending relay), the session is over.
                drop(runtime);
                if let Some(cleanup) = thread_core
                    .cleanup
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                {
                    cleanup();
                }
                cleanup_finished();
            });
        if let Err(e) = spawned {
            cleanup_finished();
            return Err(e);
        }
        Ok(Arc::new(Self { core }))
    }

    /// Where the link stands.
    pub fn link_state(&self) -> LinkState {
        self.core.link_state()
    }

    fn start_generation(&self, spec: StartSpec) -> Result<RemoteReader, AgentPtyError> {
        let (tx, rx) = std_mpsc::channel();
        self.core.lock_gens().insert(
            spec.generation,
            Gen {
                out: Some(tx),
                exit: None,
            },
        );
        let generation = spec.generation;
        self.core
            .end
            .push(Sequenced::Start(spec))
            .map_err(|e| AgentPtyError::Spawn(e.to_string()))?;
        // The session may have failed before this generation was there for
        // `fail_all` to end.
        let failed = self
            .core
            .failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(why) = failed {
            self.core.finish(
                generation,
                ExitStatus::with_exit_code(1),
                Some(format!("\r\n[dot-agent-deck] {why}\r\n")),
            );
        }
        Ok(RemoteReader {
            rx,
            pending: Vec::new(),
            at: 0,
        })
    }

    fn signal(self: &Arc<Self>, generation: u32, signo: i32) -> bool {
        if self.core.exit_status(generation).is_some() {
            return true;
        }
        if self
            .core
            .end
            .push(Sequenced::Signal { generation, signo })
            .is_err()
        {
            tracing::warn!(
                generation,
                signo,
                "agent link: the signal could not be queued"
            );
        }
        if signo == libc::SIGKILL {
            let core = Arc::clone(&self.core);
            std::thread::spawn(move || {
                let gens = core.lock_gens();
                let (_gens, timeout) = core
                    .exited
                    .wait_timeout_while(gens, KILL_CONFIRM_LIMIT, |gens| {
                        gens.get(&generation).is_some_and(|g| g.exit.is_none())
                    })
                    .unwrap_or_else(|e| e.into_inner());
                drop(_gens);
                if timeout.timed_out() {
                    tracing::warn!(
                        generation,
                        host = %core.transport.describe(),
                        "agent link: the host did not confirm the kill; ending the generation without it"
                    );
                    core.finish(
                        generation,
                        ExitStatus::with_signal("Killed (the agent host did not confirm it)"),
                        None,
                    );
                }
            });
        }
        true
    }
}

impl LinkSession {
    /// End the session: its thread stops the link and runs the launch's
    /// cleanup, whoever still holds a handle.
    fn end(&self) {
        self.core.stopping.store(true, Ordering::SeqCst);
        self.core.stop.notify_one();
    }
}

impl Drop for LinkSession {
    fn drop(&mut self) {
        self.end();
    }
}

impl Core {
    fn link_state(&self) -> LinkState {
        LinkState::from_u8(self.link.load(Ordering::SeqCst))
    }

    fn set_link(&self, state: LinkState) {
        let before = self.link.swap(state as u8, Ordering::SeqCst);
        if before != state as u8
            && let Some(watcher) = self
                .watcher
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
        {
            watcher(state);
        }
    }

    fn lock_gens(&self) -> std::sync::MutexGuard<'_, HashMap<u32, Gen>> {
        self.gens.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn exit_status(&self, generation: u32) -> Option<ExitStatus> {
        self.lock_gens()
            .get(&generation)
            .and_then(|g| g.exit.clone())
    }

    fn wait(&self, generation: u32) -> ExitStatus {
        let gens = self.lock_gens();
        let gens = self
            .exited
            .wait_while(gens, |gens| {
                gens.get(&generation).is_some_and(|g| g.exit.is_none())
            })
            .unwrap_or_else(|e| e.into_inner());
        gens.get(&generation)
            .and_then(|g| g.exit.clone())
            .unwrap_or_else(|| ExitStatus::with_exit_code(1))
    }

    /// End generation `generation`: a last line when there is one, then
    /// the reader's EOF, then the exit for `try_wait`/`wait`.
    fn finish(&self, generation: u32, status: ExitStatus, last_line: Option<String>) {
        let mut gens = self.lock_gens();
        let Some(generation) = gens.get_mut(&generation) else {
            return;
        };
        if generation.exit.is_some() {
            return;
        }
        if let (Some(out), Some(line)) = (generation.out.as_ref(), last_line) {
            let _ = out.send(line.into_bytes());
        }
        generation.out = None;
        generation.exit = Some(status);
        drop(gens);
        self.exited.notify_all();
    }

    /// End every generation still running with `why`.
    fn fail_all(&self, why: &str) {
        let running: Vec<u32> = self
            .lock_gens()
            .iter()
            .filter(|(_, g)| g.exit.is_none())
            .map(|(n, _)| *n)
            .collect();
        for generation in running {
            self.finish(
                generation,
                ExitStatus::with_exit_code(1),
                Some(format!("\r\n[dot-agent-deck] {why}\r\n")),
            );
        }
    }

    /// End the session for good with `why`.
    fn fail_for_good(&self, why: &str) {
        *self.failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(why.to_string());
        self.set_link(LinkState::Failed);
        self.fail_all(why);
    }

    async fn run(self: Arc<Self>) {
        let (deliver_tx, deliver_rx) = mpsc::unbounded_channel();
        tokio::spawn(Arc::clone(&self).consume(deliver_rx));
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        let prepared = tokio::select! {
            prepared = self.transport.prepare() => prepared,
            () = self.stop.notified() => return,
        };
        if let Err(why) = prepared {
            tracing::warn!(why, host = %self.transport.describe(), "agent link: the host could not be prepared");
            self.fail_for_good(&why);
            return;
        }
        let mut backoff = BACKOFF_FIRST;
        loop {
            if self.stopping.load(Ordering::SeqCst) {
                break;
            }
            let connected = tokio::select! {
                connected = tokio::time::timeout(CONNECT_LIMIT, self.connect()) => connected,
                () = self.stop.notified() => break,
            };
            match connected {
                Ok(Ok((ws, in_applied))) => {
                    self.set_link(LinkState::Connected);
                    backoff = BACKOFF_FIRST;
                    let (rows, cols) = *self.size.lock().unwrap_or_else(|e| e.into_inner());
                    self.end.control(Frame::Resize { rows, cols });
                    tracing::info!(host = %self.transport.describe(), "agent link: attached");
                    let ended = tokio::select! {
                        ended = session::pump(ws, &self.end, in_applied, &deliver_tx, PumpOptions { ping_every: Some(PING_EVERY) }) => Some(ended),
                        () = self.stop.notified() => None,
                    };
                    let Some(ended) = ended else { break };
                    tracing::info!(?ended, host = %self.transport.describe(), "agent link: the connection ended");
                }
                Ok(Err(Fatal(why))) => {
                    tracing::warn!(why, host = %self.transport.describe(), "agent link: refused for good");
                    self.fail_for_good(&why);
                    break;
                }
                Err(_) => {
                    tracing::debug!(host = %self.transport.describe(), "agent link: connecting timed out")
                }
            }
            self.set_link(LinkState::Reconnecting);
            let jitter = Duration::from_millis(
                u64::from(jitter_ms()) % (backoff.as_millis() as u64 / 2 + 1),
            );
            tokio::select! {
                () = tokio::time::sleep(backoff + jitter) => {}
                () = self.stop.notified() => break,
            }
            backoff = (backoff * 2).min(BACKOFF_MAX);
        }
    }

    /// Dial, upgrade, attach and read the greeting. A refusal that no retry
    /// can cure is [`Fatal`]; anything else (`Ok(Err(Fatal))` aside) is
    /// retried by the caller.
    async fn connect(
        &self,
    ) -> Result<
        (
            tokio_tungstenite::WebSocketStream<Box<dyn super::transport::LinkIo>>,
            u64,
        ),
        Fatal,
    > {
        loop {
            let attempt = async {
                let io = self.transport.dial().await.map_err(|e| e.to_string())?;
                let mut ws = open_link(io).await.map_err(|e| e.to_string())?;
                session::send(
                    &mut ws,
                    &Frame::Attach(Attach {
                        link: LINK_VERSION,
                        min_link: MIN_LINK_VERSION,
                        daemon_version: env!("DAD_VERSION").to_string(),
                        session_key: self.session_key.clone(),
                        out_acked: self.end.applied(),
                    }),
                )
                .await
                .map_err(|e| format!("{e:?}"))?;
                let greeting = session::recv(&mut ws).await;
                Ok::<_, String>((ws, greeting))
            };
            match attempt.await {
                Ok((ws, Ok(Frame::Hello(hello)))) => {
                    if negotiate(LINK_VERSION, MIN_LINK_VERSION, hello.link, hello.min_link)
                        .is_none()
                    {
                        return Err(Fatal(incompatible(hello.min_link, hello.link)));
                    }
                    let mut boot = self.boot_id.lock().unwrap_or_else(|e| e.into_inner());
                    match boot.as_deref() {
                        Some(first) if first != hello.boot_id => {
                            return Err(Fatal(
                                "the agent host restarted, and the agent with it".to_string(),
                            ));
                        }
                        Some(_) => {}
                        None => *boot = Some(hello.boot_id.clone()),
                    }
                    return Ok((ws, hello.in_applied));
                }
                Ok((_, Ok(Frame::Error(error)))) => {
                    if error.code == LinkError::UNAUTHORIZED {
                        return Err(Fatal(format!(
                            "the agent host refused this deck's session: {}",
                            error.message
                        )));
                    }
                    if error.code == LinkError::INCOMPATIBLE {
                        return Err(Fatal(format!(
                            "the agent image's dot-agent-deck cannot talk to this daemon ({}): rebuild the image",
                            error.message
                        )));
                    }
                    tracing::debug!(?error, "agent link: the host refused the attach");
                }
                Ok((_, Ok(other))) => tracing::debug!(?other, "agent link: no HELLO"),
                Ok((_, Err(e))) => tracing::debug!(?e, "agent link: no greeting"),
                Err(e) => tracing::debug!(error = %e, "agent link: cannot connect"),
            }
            // The caller's timeout bounds the attempts; space them out.
            tokio::time::sleep(BACKOFF_FIRST).await;
        }
    }

    async fn consume(self: Arc<Self>, mut deliver: mpsc::UnboundedReceiver<Inbound>) {
        while let Some(item) = deliver.recv().await {
            match item {
                Inbound::Seq(Sequenced::Out { generation, bytes }) => {
                    if let Some(out) = self
                        .lock_gens()
                        .get(&generation)
                        .and_then(|g| g.out.as_ref())
                    {
                        let _ = out.send(bytes);
                    }
                }
                Inbound::Seq(Sequenced::Event(Event::Started {
                    generation,
                    pid,
                    cwd,
                })) => {
                    tracing::info!(generation, ?pid, ?cwd, host = %self.transport.describe(), "agent link: the agent started");
                }
                Inbound::Seq(Sequenced::Event(Event::Exited {
                    generation,
                    code,
                    signal,
                    error,
                })) => {
                    let status = match (code, signal) {
                        (_, Some(signal)) => ExitStatus::with_signal(&signal),
                        (Some(code), None) => ExitStatus::with_exit_code(code),
                        (None, None) => ExitStatus::with_exit_code(1),
                    };
                    let line = error.map(|e| {
                        format!("\r\n[dot-agent-deck] the agent did not start on its host: {e}\r\n")
                    });
                    self.finish(generation, status, line);
                }
                Inbound::Seq(Sequenced::Event(event @ Event::Hook { .. })) => {
                    let Event::Hook { conn, .. } = event else {
                        unreachable!()
                    };
                    match (event.hook_bytes(), self.hook_socket.clone()) {
                        (Some(bytes), Some(socket)) => {
                            tokio::spawn(relay_hook(Arc::clone(&self.end), socket, conn, bytes));
                        }
                        _ => self.end.control(Frame::HookReply {
                            conn,
                            fin: true,
                            bytes: Vec::new(),
                        }),
                    }
                }
                Inbound::Seq(Sequenced::Event(Event::Gap { lost_from, lost_to })) => {
                    tracing::warn!(lost_from, lost_to, "agent link: the host's log overflowed");
                    for g in self.lock_gens().values().filter(|g| g.exit.is_none()) {
                        if let Some(out) = g.out.as_ref() {
                            let _ = out.send(GAP_NOTICE.as_bytes().to_vec());
                        }
                    }
                    // A resize nudge, so a full-screen agent redraws.
                    let (rows, cols) = *self.size.lock().unwrap_or_else(|e| e.into_inner());
                    self.end.control(Frame::Resize { rows, cols });
                }
                Inbound::Seq(other) => {
                    tracing::warn!(
                        ?other,
                        "agent link: a daemon-bound frame the daemon does not take"
                    );
                }
                Inbound::Control(Frame::Error(error)) => {
                    tracing::warn!(?error, "agent link: the host reported an error");
                }
                Inbound::Control(other) => {
                    tracing::debug!(?other, "agent link: ignoring a control frame");
                }
            }
        }
    }
}

/// A refusal no reconnect can cure.
#[derive(Debug)]
struct Fatal(String);

fn incompatible(min: u32, max: u32) -> String {
    format!(
        "the agent image's dot-agent-deck speaks link protocol {min}..={max}; this daemon needs {MIN_LINK_VERSION}..={LINK_VERSION}: rebuild the image"
    )
}

fn jitter_ms() -> u32 {
    let mut b = [0u8; 4];
    let _ = getrandom::fill(&mut b);
    u32::from_le_bytes(b)
}

/// Hand one relayed hook connection's bytes to this daemon's own hook
/// socket, and the socket's answer back to the host.
async fn relay_hook(end: Arc<LinkEnd>, socket: PathBuf, conn: u32, bytes: Vec<u8>) {
    let limit = crate::hook::SIGNAL_ACK_TIMEOUT;
    let relayed = tokio::time::timeout(limit, async {
        let mut stream = tokio::net::UnixStream::connect(&socket).await?;
        stream.write_all(&bytes).await?;
        stream.shutdown().await?;
        let mut buf = vec![0u8; 8192];
        loop {
            let n = stream.read(&mut buf).await?;
            if n == 0 {
                return Ok::<_, std::io::Error>(());
            }
            end.control(Frame::HookReply {
                conn,
                fin: false,
                bytes: buf[..n].to_vec(),
            });
        }
    })
    .await;
    if let Ok(Err(e)) | Err(e) = relayed.map_err(std::io::Error::other) {
        tracing::warn!(conn, error = %e, "agent link: relaying a hook into the daemon failed");
    }
    end.control(Frame::HookReply {
        conn,
        fin: true,
        bytes: Vec::new(),
    });
}

/// A generation's output, as the daemon's `pump_reader` reads it.
pub struct RemoteReader {
    rx: std_mpsc::Receiver<Vec<u8>>,
    pending: Vec<u8>,
    at: usize,
}

impl Read for RemoteReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.at >= self.pending.len() {
            match self.rx.recv() {
                Ok(bytes) => {
                    self.pending = bytes;
                    self.at = 0;
                }
                // The generation exited: its sender is gone.
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.pending.len() - self.at);
        buf[..n].copy_from_slice(&self.pending[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

struct RemoteWriter {
    session: Arc<LinkSession>,
}

impl Write for RemoteWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.session
            .core
            .end
            .push(Sequenced::In(buf.to_vec()))
            .map_err(|_| {
                std::io::Error::other("the agent is reconnecting; the keystrokes were not sent")
            })?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct RemoteMaster {
    session: Arc<LinkSession>,
}

impl portable_pty::MasterPty for RemoteMaster {
    fn resize(&self, size: PtySize) -> Result<(), anyhow::Error> {
        *self
            .session
            .core
            .size
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = (size.rows, size.cols);
        self.session.core.end.control(Frame::Resize {
            rows: size.rows,
            cols: size.cols,
        });
        Ok(())
    }

    fn get_size(&self) -> Result<PtySize, anyhow::Error> {
        let (rows, cols) = *self
            .session
            .core
            .size
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Ok(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
    }

    fn try_clone_reader(&self) -> Result<Box<dyn Read + Send>, anyhow::Error> {
        Err(anyhow::anyhow!("a remote pane's output has one reader"))
    }

    fn take_writer(&self) -> Result<Box<dyn Write + Send>, anyhow::Error> {
        Err(anyhow::anyhow!("a remote pane's input has one writer"))
    }

    fn process_group_leader(&self) -> Option<libc::pid_t> {
        None
    }

    fn as_raw_fd(&self) -> Option<std::os::unix::io::RawFd> {
        None
    }
}

#[derive(Debug)]
struct RemoteChild {
    session: Arc<LinkSession>,
    generation: u32,
}

/// A launch has one child: a respawn provisions a new launch. So the deck
/// letting go of the child — once a close or a shutdown has stopped it, or a
/// spawn that failed — ends the session. Its other handles do not keep it
/// alive: an attached client holds the pane's writer for as long as it stays
/// attached, and the actor must not wait for that client to leave.
impl Drop for RemoteChild {
    fn drop(&mut self) {
        self.session.end();
    }
}

#[derive(Debug)]
struct RemoteKiller {
    session: Arc<LinkSession>,
    generation: u32,
}

impl portable_pty::ChildKiller for RemoteKiller {
    fn kill(&mut self) -> std::io::Result<()> {
        self.session.signal(self.generation, libc::SIGKILL);
        Ok(())
    }

    fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
        Box::new(RemoteKiller {
            session: Arc::clone(&self.session),
            generation: self.generation,
        })
    }
}

impl portable_pty::ChildKiller for RemoteChild {
    fn kill(&mut self) -> std::io::Result<()> {
        self.session.signal(self.generation, libc::SIGKILL);
        Ok(())
    }

    fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
        Box::new(RemoteKiller {
            session: Arc::clone(&self.session),
            generation: self.generation,
        })
    }
}

impl portable_pty::Child for RemoteChild {
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        Ok(self.session.core.exit_status(self.generation))
    }

    fn wait(&mut self) -> std::io::Result<ExitStatus> {
        Ok(self.session.core.wait(self.generation))
    }

    /// No pid on this machine. A teardown asking for a signal while it reads
    /// the pid gets it sent over the link instead.
    fn process_id(&self) -> Option<u32> {
        let _ = crate::platform::proc::answer_signal_request(|signal| {
            self.session.signal(self.generation, signal)
        });
        None
    }
}

#[cfg(test)]
mod tests;
