//! PRD #2662 M2: one generation of the agent on the host's PTY.
//!
//! A `START` starts generation `n`: the command runs on a PTY of the
//! host's own, in its own process group (portable-pty `setsid`s it), with
//! an environment built from the `START` alone plus the host's endpoints —
//! nothing of the daemon's machine reaches it. Its output becomes `OUT`
//! frames; its exit becomes the generation's `exited` event, pushed only
//! once the output reader has drained (or a short bound passed), so the exit
//! is the last thing the daemon sees of it.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{CommandBuilder, NativePtySystem, PtySize, PtySystem};

use super::Host;
use crate::agent_link::frame::{Event, HostState, RingKeys, RingKeysReply, Sequenced, StartSpec};
use crate::agent_link::session::LinkEnd;
use crate::composer_probe::ring_keys::CodexRingKeys;

/// How long the exit waits for the output reader to drain once the child
/// has exited: a grandchild holding the PTY open must not hold the exit.
const DRAIN_AFTER_EXIT: Duration = Duration::from_secs(2);

/// One read of the PTY at most this many bytes, so one `OUT` frame stays
/// small.
const READ_CHUNK: usize = 32 << 10;

/// How many bytes of keystrokes wait for the agent's PTY at most. Past it
/// the host's inbound consumer waits for room, which stops the link's pump
/// reading and so holds the daemon back. A daemon keeps
/// fewer than this outstanding ([`crate::agent_link::remote_pty::IN_WINDOW`]),
/// so its keystrokes never wait here and a signal behind them is applied at
/// once.
pub const INPUT_BYTES: usize = 1 << 20;

/// The most of one `IN` frame queued as one piece: a larger frame is split,
/// and every piece holds room for each of its bytes.
pub const INPUT_PIECE: usize = 64 << 10;

/// The most written to the PTY at once: room and the daemon's window come
/// back as each such chunk is written, so an agent that reads slowly still
/// lets keystrokes through.
pub const PTY_WRITE_CHUNK: usize = 4 << 10;

/// The running generation, if any.
#[derive(Default)]
pub struct AgentSlot {
    inner: Mutex<SlotInner>,
}

/// [`AgentSlot::admission`]: one consistent read of the slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admission {
    pub started_any: bool,
    pub running: Option<RunningId>,
}

/// A generation whose process exists: its number, its leader's pid (its
/// process group), and whether it has not exited yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunningId {
    pub generation: u32,
    pub leader: u32,
    pub live: bool,
}

#[derive(Default)]
struct SlotInner {
    generation: u32,
    started_any: bool,
    /// The newest generation whose process was made, 0 before any.
    ran: u32,
    running: Option<Running>,
    preparing: Option<Preparing>,
}

/// PRD #2662 M5b: a generation whose project is still being checked out
/// ([`super::checkout`]): it has no process yet. The daemon is told it runs,
/// as one whose process is about to start.
struct Preparing {
    generation: u32,
    /// Tells the checkout to stop.
    stop: tokio::sync::watch::Sender<bool>,
    /// The signal that stopped it.
    signo: Option<i32>,
    /// What was typed meanwhile, for the agent's terminal.
    held: Vec<u8>,
    /// The size the pane got meanwhile.
    size: Option<(u16, u16)>,
    helper: super::checkout::HelperGroup,
}

/// Where [`AgentSlot::route_input`] sent a chunk of keystrokes.
pub enum Route {
    /// To the running generation's queue.
    Running(Input, Vec<u8>),
    /// Kept for a generation being prepared.
    Held,
    /// Nowhere: no generation takes them.
    Gone(Vec<u8>),
}

struct Running {
    generation: u32,
    pgid: Option<i32>,
    master: Box<dyn portable_pty::MasterPty + Send>,
    input: Input,
    done: Arc<std::sync::atomic::AtomicBool>,
    /// What a Codex it runs binds its keys to, for the daemon's doorbell.
    ring_keys: Arc<CodexRingKeys>,
    /// The hook capability it was started with, this generation's alone.
    capability: Option<String>,
}

/// The running generation's keystroke queue, bounded to [`INPUT_BYTES`]:
/// each piece holds room for its bytes until the PTY writer wrote them.
#[derive(Clone)]
pub struct Input {
    /// `None` tells the writer the generation ended.
    tx: std_mpsc::Sender<Option<Piece>>,
    room: Arc<tokio::sync::Semaphore>,
    ledger: Arc<GenInput>,
}

/// One queued piece of keystrokes and the room it holds.
struct Piece {
    bytes: Vec<u8>,
    room: tokio::sync::OwnedSemaphorePermit,
}

/// One generation's keystrokes not yet done with, and where the host counts
/// the ones it is done with ([`LinkEnd::add_input_done`]): every byte
/// queued is counted once, when it is written or when the generation ends
/// with it still queued, and then as discarded too
/// ([`LinkEnd::discard_input`]).
struct GenInput {
    link: Arc<LinkEnd>,
    state: Mutex<(u64, bool)>,
}

impl GenInput {
    /// Count `n` bytes as queued; `false` when the generation already ended,
    /// in which case they are done with at once.
    fn charge(&self, n: u64) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.1 {
            drop(state);
            self.link.discard_input(n);
            return false;
        }
        state.0 += n;
        true
    }

    /// Whether the generation ended.
    fn ended(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).1
    }

    /// `n` queued bytes were written.
    fn written(&self, n: u64) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.1 {
            state.0 = state.0.saturating_sub(n);
            drop(state);
            self.link.add_input_done(n);
        }
    }

    /// The generation ended: whatever is still queued is done with.
    fn end(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.1 {
            state.1 = true;
            let left = std::mem::take(&mut state.0);
            drop(state);
            self.link.discard_input(left);
        }
    }
}

/// What became of one chunk of keystrokes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Queued {
    /// Queued for the PTY.
    Queued,
    /// The generation is gone; the bytes are counted done with.
    Gone,
}

impl Input {
    /// Queue `bytes` in pieces of at most [`INPUT_PIECE`], waiting for room
    /// for each: never dropped while the generation runs. Never holds the
    /// slot's lock.
    pub async fn send(&self, bytes: Vec<u8>) -> Queued {
        let mut left = bytes.len() as u64;
        for piece in bytes.chunks(INPUT_PIECE) {
            let n = piece.len() as u64;
            let room = match Arc::clone(&self.room)
                .acquire_many_owned(piece.len() as u32)
                .await
            {
                Ok(room) => room,
                Err(_) => {
                    self.ledger.link.discard_input(left);
                    return Queued::Gone;
                }
            };
            if !self.ledger.charge(n) {
                self.ledger.link.discard_input(left - n);
                return Queued::Gone;
            }
            left -= n;
            let piece = Piece {
                bytes: piece.to_vec(),
                room,
            };
            if self.tx.send(Some(piece)).is_err() {
                // The writer ended, and with it the generation's count.
                self.ledger.end();
                self.ledger.link.discard_input(left);
                return Queued::Gone;
            }
        }
        Queued::Queued
    }

    /// Queue `bytes` at once, on a queue nothing else was sent to yet: what
    /// finds no room is counted done with.
    fn send_now(&self, bytes: &[u8]) {
        for piece in bytes.chunks(INPUT_PIECE) {
            let n = piece.len() as u64;
            let Ok(room) = Arc::clone(&self.room).try_acquire_many_owned(piece.len() as u32) else {
                self.ledger.link.discard_input(n);
                continue;
            };
            if self.ledger.charge(n) {
                let bytes = piece.to_vec();
                if self.tx.send(Some(Piece { bytes, room })).is_err() {
                    self.ledger.end();
                }
            }
        }
    }

    /// How many bytes wait for the PTY.
    #[cfg(test)]
    pub fn queued_bytes(&self) -> u64 {
        self.ledger
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
    }

    /// The generation ended: its queued keystrokes are done with, a sender
    /// waiting for room is told so, and the PTY writer stops, letting go of
    /// the PTY, whether or not anything was queued for it.
    fn end(&self) {
        self.ledger.end();
        self.room.close();
        let _ = self.tx.send(None);
    }

    /// Whether everything holding this generation's keystroke count let go
    /// of it: its writer thread among them.
    #[cfg(test)]
    pub(crate) fn released(&self) -> impl Fn() -> bool + use<> {
        let ledger = Arc::downgrade(&self.ledger);
        move || ledger.strong_count() == 0
    }
}

impl AgentSlot {
    /// The state, the latest generation and whether its agent ever had a
    /// process, as `HELLO` reports them.
    pub fn state(&self) -> (HostState, u32, bool) {
        let inner = self.lock();
        let running = inner.preparing.is_some()
            || inner
                .running
                .as_ref()
                .is_some_and(|r| !r.done.load(std::sync::atomic::Ordering::SeqCst));
        (
            super::host_state(running, inner.started_any),
            inner.generation,
            inner.started_any && inner.ran == inner.generation,
        )
    }

    /// Who a connection to the agent's sockets would be admitted for, read
    /// in one look at the slot (review SF1): whether any generation has
    /// started, and the generation in the slot with its leader once its
    /// process exists. `running` is `None` while a start is spawning its
    /// process and after a start that failed.
    pub fn admission(&self) -> Admission {
        let inner = self.lock();
        let running = inner.running.as_ref().and_then(|r| {
            let leader = u32::try_from(r.pgid?).ok()?;
            Some(RunningId {
                generation: r.generation,
                leader,
                live: !r.done.load(std::sync::atomic::Ordering::SeqCst),
            })
        });
        Admission {
            started_any: inner.started_any,
            running,
        }
    }

    /// The hook capability `generation` was started with, while it is the one
    /// in the slot.
    pub(super) fn capability(&self, generation: u32) -> Option<String> {
        let inner = self.lock();
        let running = inner.running.as_ref();
        running
            .filter(|r| r.generation == generation)?
            .capability
            .clone()
    }

    /// Mark `generation` as started and still spawning its process, as
    /// [`Self::start`] leaves the slot before its spawn returns.
    #[cfg(test)]
    pub(crate) fn starting_for_test(&self, generation: u32) {
        let mut inner = self.lock();
        inner.generation = generation;
        inner.started_any = true;
        inner.running = None;
    }

    /// The running generation's process group.
    pub fn pgid(&self) -> Option<i32> {
        self.lock().running.as_ref().and_then(|r| r.pgid)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SlotInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Make `generation` the slot's, ending a still-running or
    /// still-preparing older one; `false` when it was started already.
    fn begin(&self, host: &Arc<Host>, generation: u32, preparing: Option<Preparing>) -> bool {
        let mut inner = self.lock();
        if generation <= inner.generation && inner.started_any {
            tracing::warn!(
                generation,
                latest = inner.generation,
                "agent host: ignoring a START for a generation already started"
            );
            return false;
        }
        if let Some(old) = inner.running.take() {
            old.input.end();
            if let Some(pgid) = old.pgid {
                signal_group(pgid, libc::SIGKILL);
            }
        }
        if let Some(old) = inner.preparing.take() {
            // Its task pushes its exit ([`Self::prepared`]).
            let _ = old.stop.send(true);
            host.link.discard_input(old.held.len() as u64);
        }
        inner.generation = generation;
        inner.started_any = true;
        inner.preparing = preparing;
        true
    }

    /// Start `spec`'s generation, ending a still-running older one first.
    /// A start that fails is reported as that generation's exit.
    pub fn start(&self, host: &Arc<Host>, spec: StartSpec) {
        if !self.begin(host, spec.generation, None) {
            return;
        }
        // `spawn` pushes the generation's `started` itself, before the
        // threads that push its output and its exit begin.
        match spawn(host, &spec) {
            Ok(running) => {
                self.lock().running = Some(running);
            }
            Err(error) => did_not_start(host, spec.generation, error),
        }
    }

    /// PRD #2662 M5b: `generation` starts once its project is checked out
    /// ([`super::checkout::start`]), which `stop` ends early; until
    /// [`Self::prepared`], the slot answers for it. `false` when it was
    /// started already.
    pub(super) fn begin_preparing(
        &self,
        host: &Arc<Host>,
        generation: u32,
        stop: tokio::sync::watch::Sender<bool>,
        helper: super::checkout::HelperGroup,
    ) -> bool {
        self.begin(
            host,
            generation,
            Some(Preparing {
                generation,
                stop,
                signo: None,
                held: Vec::new(),
                size: None,
                helper,
            }),
        )
    }

    /// The project of `spec`'s generation is `made`, or why not: start the
    /// agent in it, with the size and the keystrokes that arrived meanwhile,
    /// or report its exit. A generation stopped or replaced meanwhile does
    /// not start, and one stopped while its process was starting is
    /// signalled once there is one to signal.
    pub(super) fn prepared(&self, host: &Arc<Host>, mut spec: StartSpec, made: Result<(), String>) {
        let generation = spec.generation;
        // What stopped it: a newer generation replaced it, or a signal.
        let stopped = || match &self.lock().preparing {
            Some(p) if p.generation == generation => p.signo,
            _ => Some(libc::SIGKILL),
        };
        let ended_by = |signo: i32| {
            host.push(Sequenced::Event(Event::Exited {
                generation,
                code: None,
                signal: Some(format!("signal {signo}")),
                error: None,
            }));
        };
        // Its first look at its terminal finds the size a client gave it
        // during the checkout; one that comes while it starts follows below.
        if let Some(size) = self.lock().preparing.as_ref().and_then(|p| p.size) {
            (spec.rows, spec.cols) = size;
        }
        let spawned = match (stopped(), made) {
            (Some(signo), _) => Err(Err(signo)),
            (None, Err(error)) => Err(Ok(error)),
            (None, Ok(())) => spawn(host, &spec).map_err(Ok),
        };
        let mut inner = self.lock();
        let preparing = match &inner.preparing {
            Some(p) if p.generation == generation => inner.preparing.take(),
            _ => None,
        };
        match (spawned, preparing) {
            (Ok(running), Some(preparing)) => {
                if let Some((rows, cols)) = preparing.size {
                    running.resize(rows, cols);
                }
                // Under the slot's lock, so nothing typed later goes first.
                running.input.send_now(&preparing.held);
                if let (Some(signo), Some(pgid)) = (preparing.signo, running.pgid) {
                    signal_group(pgid, signo);
                }
                inner.running = Some(running);
            }
            // Replaced while its process was starting: its own waiter
            // reports the exit.
            (Ok(running), None) => {
                running.input.end();
                if let Some(pgid) = running.pgid {
                    signal_group(pgid, libc::SIGKILL);
                }
            }
            (Err(why), preparing) => {
                drop(inner);
                if let Some(preparing) = preparing {
                    host.link.discard_input(preparing.held.len() as u64);
                }
                match why {
                    Ok(error) => did_not_start(host, generation, error),
                    Err(signo) => ended_by(signo),
                }
            }
        }
    }

    /// Where `bytes` typed now go: the running generation's queue, or kept
    /// for one being prepared (at most [`INPUT_BYTES`], more than a daemon
    /// keeps outstanding).
    pub(super) fn route_input(&self, bytes: Vec<u8>) -> Route {
        let mut inner = self.lock();
        if let Some(running) = &inner.running {
            return Route::Running(running.input.clone(), bytes);
        }
        match &mut inner.preparing {
            // A stopped one starts no agent to read them.
            Some(p) if p.signo.is_none() && p.held.len() + bytes.len() <= INPUT_BYTES => {
                p.held.extend(bytes);
                Route::Held
            }
            _ => Route::Gone(bytes),
        }
    }

    /// `SIGKILL` the running generation's process group, if any.
    pub fn kill_all(&self) {
        if let Some(pgid) = self.pgid() {
            signal_group(pgid, libc::SIGKILL);
        }
        // And the git child of one being prepared.
        if let Some(preparing) = &self.lock().preparing {
            let helper = preparing.helper.load(std::sync::atomic::Ordering::SeqCst);
            if helper > 0 {
                signal_group(helper, libc::SIGKILL);
            }
        }
    }

    /// The running generation's keystroke queue, if one runs.
    #[cfg(test)]
    pub fn input(&self) -> Option<Input> {
        self.lock().running.as_ref().map(|r| r.input.clone())
    }

    /// Send `signo` to generation `generation`'s process group, if it is
    /// the running one. One whose project is still being checked out has no
    /// process: a signal that would end one stops the checkout, and the
    /// others ([`leaves_running`]) are dropped.
    pub fn signal(&self, generation: u32, signo: i32) {
        let mut inner = self.lock();
        if let Some(preparing) = &mut inner.preparing
            && preparing.generation == generation
        {
            if !leaves_running(signo) {
                preparing.signo.get_or_insert(signo);
                let _ = preparing.stop.send(true);
            }
            return;
        }
        match inner.running.as_ref() {
            Some(running) if running.generation == generation => {
                if let Some(pgid) = running.pgid {
                    signal_group(pgid, signo);
                }
            }
            _ => tracing::debug!(
                generation,
                signo,
                "agent host: a signal for a generation not running"
            ),
        }
    }

    /// PRD #2662 M3: the answer to the daemon's [`crate::agent_link::frame::ModeAsk`]
    /// `req`: the running generation's terminal mode, read now from the
    /// host's own PTY master.
    pub fn mode(&self, req: u32) -> crate::agent_link::frame::ModeReply {
        let inner = self.lock();
        let running = inner
            .running
            .as_ref()
            .filter(|r| !r.done.load(std::sync::atomic::Ordering::SeqCst));
        let Some(running) = running else {
            return crate::agent_link::frame::ModeReply {
                req,
                generation: None,
                icanon: None,
                echo: None,
            };
        };
        let bits = running.master.as_raw_fd().and_then(|fd| {
            // SAFETY: zeroed `termios` is a valid out-parameter, and the
            // master's descriptor stays open while the slot's lock is held.
            let mut termios: libc::termios = unsafe { std::mem::zeroed() };
            (unsafe { libc::tcgetattr(fd, &mut termios) } == 0).then_some((
                termios.c_lflag & libc::ICANON != 0,
                termios.c_lflag & libc::ECHO != 0,
            ))
        });
        crate::agent_link::frame::ModeReply {
            req,
            generation: Some(running.generation),
            icanon: bits.map(|(icanon, _)| icanon),
            echo: bits.map(|(_, echo)| echo),
        }
    }

    /// PRD #2662 M9f: hand `answer` what a key binding of the running
    /// generation's Codex would do to the doorbell's line, for the daemon's
    /// question `req`. The files are read on a thread of the check's own.
    pub fn ring_keys(&self, req: u32, answer: impl Fn(RingKeysReply) + Clone + Send + 'static) {
        let running = {
            let inner = self.lock();
            let running = inner.running.as_ref();
            running
                .filter(|r| !r.done.load(std::sync::atomic::Ordering::SeqCst))
                .map(|r| (r.generation, r.pgid, Arc::clone(&r.ring_keys)))
        };
        let reply = move |generation, keys| RingKeysReply {
            req,
            generation,
            keys,
        };
        let Some((generation, pgid, keys)) = running else {
            return answer(reply(None, RingKeys::Unreadable));
        };
        let child = pgid.and_then(|pid| u32::try_from(pid).ok());
        let read = answer.clone();
        let started = keys.start("", child, move |found| {
            read(reply(Some(generation), found.into()));
        });
        if let Err(hold) = started {
            answer(reply(Some(generation), Err(hold).into()));
        }
    }

    /// Resize the running generation's PTY.
    pub fn resize(&self, rows: u16, cols: u16) {
        if rows == 0 || cols == 0 {
            return;
        }
        let mut inner = self.lock();
        if let Some(running) = inner.running.as_ref() {
            running.resize(rows, cols);
        } else if let Some(preparing) = &mut inner.preparing {
            preparing.size = Some((rows, cols));
        }
    }

    /// The rows and columns last applied, for [`super::E2E_STATUS_FILE`].
    #[cfg(feature = "e2e")]
    pub fn size(&self) -> Option<(u16, u16)> {
        let inner = self.lock();
        match &inner.running {
            Some(running) => running.master.get_size().ok().map(|s| (s.rows, s.cols)),
            None => inner.preparing.as_ref()?.size,
        }
    }
}

impl Running {
    fn resize(&self, rows: u16, cols: u16) {
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
    }
}

/// Report that `generation` did not start, and why, as its exit.
fn did_not_start(host: &Host, generation: u32, error: String) {
    tracing::warn!(generation, error, "agent host: the agent did not start");
    host.push(Sequenced::Event(Event::Exited {
        generation,
        code: None,
        signal: None,
        error: Some(error),
    }));
}

/// Whether `signo` leaves a process that does not handle it running, as the
/// `SIGWINCH` does with which a daemon asks for a redraw.
fn leaves_running(signo: i32) -> bool {
    matches!(
        signo,
        libc::SIGWINCH | libc::SIGCHLD | libc::SIGURG | libc::SIGCONT
    )
}

pub(super) fn signal_group(pgid: i32, signo: i32) {
    // SAFETY: `killpg(2)` on a group the host made: the agent's own, which
    // portable-pty's `setsid` made it the leader of, or its git child's. It
    // touches no other process group.
    let rc = unsafe { libc::killpg(pgid, signo) };
    if rc != 0 {
        tracing::debug!(
            pgid,
            signo,
            error = %std::io::Error::last_os_error(),
            "agent host: killpg failed"
        );
    }
}

/// The folder the generation runs in: its checkout's when it has one
/// ([`super::checkout::cwd`]), `START`'s when it names a directory, otherwise
/// the host's work directory.
fn running_cwd(host: &Host, spec: &StartSpec) -> String {
    if let Some(checkout) = &spec.checkout {
        return super::checkout::cwd(host, checkout)
            .to_string_lossy()
            .into_owned();
    }
    spec.cwd
        .as_deref()
        .filter(|cwd| std::path::Path::new(cwd).is_dir())
        .map(str::to_string)
        .unwrap_or_else(|| host.options.work.to_string_lossy().into_owned())
}

/// `START`'s environment, after what the agent is told for a sandbox
/// ([`super::home::switches`]).
fn own_env(spec: &StartSpec) -> Vec<(String, String)> {
    let told = super::home::switches(spec).iter();
    told.map(|(k, v)| (k.to_string(), v.to_string()))
        .chain(spec.env.iter().cloned())
        .collect()
}

/// The variables the host sets itself, which win over `START`'s.
fn host_env(host: &Host) -> Vec<(String, String)> {
    let lossy = |p: &std::path::Path| p.to_string_lossy().into_owned();
    vec![
        (
            crate::agent_pty::DOT_AGENT_DECK_SOCKET.to_string(),
            lossy(&host.options.hook_socket),
        ),
        (
            crate::platform::paths::DOT_AGENT_DECK_EXE.to_string(),
            lossy(&host.options.exe),
        ),
        // PRD #1886 decided that an agent's pane gets the daemon's AGENT
        // endpoint rather than the client one. An agent in an actor gets the
        // host's own agent attach socket, which carries each connection to
        // the daemon's AGENT endpoint over the link (PRD #2662 M3,
        // [`super::conns`]); the daemon binds it to this pane.
        (
            "DOT_AGENT_DECK_ATTACH_SOCKET".to_string(),
            lossy(&host.options.attach_socket()),
        ),
        (
            crate::agent_link::IN_AGENT_HOST_ENV.to_string(),
            "1".to_string(),
        ),
        ("HOME".to_string(), lossy(&host.options.home)),
    ]
}

/// The agent's argv: the command as a local pane runs it.
pub(crate) fn agent_argv(spec: &StartSpec) -> Vec<String> {
    let shell = crate::platform::shell::default_shell(spec.shell.as_deref());
    match spec.command.as_deref().map(str::trim) {
        Some(command) if !command.is_empty() => {
            if crate::platform::shell::command_needs_shell_wrap(command) {
                vec![
                    shell,
                    crate::platform::shell::shell_command_flag().to_string(),
                    command.to_string(),
                ]
            } else {
                vec![command.to_string()]
            }
        }
        _ => vec![shell],
    }
}

/// The `PATH` used when the host has none.
pub(super) const SYSTEM_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// The agent's environment: a clean base, then `START`'s, then the host's.
pub(crate) fn agent_env(
    own: &[(String, String)],
    host_env: &[(String, String)],
    path: Option<String>,
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = Vec::new();
    let mut set = |k: &str, v: &str| {
        env.retain(|(key, _)| key != k);
        env.push((k.to_string(), v.to_string()));
    };
    set("PATH", path.as_deref().unwrap_or(SYSTEM_PATH));
    set("TERM", "xterm-256color");
    for (k, v) in own {
        // `SHELL` is the wrap's choice, never exported (as for a local pane).
        if k == "SHELL" {
            continue;
        }
        set(k, v);
    }
    for (k, v) in host_env {
        set(k, v);
    }
    env
}

/// The program `name` in the first directory of the host's own `path` that
/// has it. Only its absolute entries are searched: a relative one is skipped,
/// so the work directory is not searched merely for being the current one.
/// What this finds is run as the host's user, root in an actor, and nothing
/// here checks who can write to an entry: a custom image must keep the
/// directories on its `PATH` non-writable by the agent's user.
pub(super) fn host_program(name: &str, path: &str) -> Result<String, String> {
    use std::os::unix::fs::PermissionsExt as _;
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|at| {
            std::fs::metadata(at).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .map(|at| at.to_string_lossy().into_owned())
        .ok_or_else(|| format!("{name} is not in the agent host's PATH ({path})"))
}

/// `argv` as a command run with the rights of the host's agent and the
/// environment one started with `env` gets, and no more: dropped to the agent's uid as [`command`]
/// drops the agent, when the host is root.
pub(super) fn as_agent(
    host: &Host,
    env: &[(String, String)],
    argv: Vec<String>,
) -> Result<std::process::Command, String> {
    let path = std::env::var("PATH").unwrap_or_else(|_| SYSTEM_PATH.to_string());
    let env = agent_env(env, &host_env(host), Some(path.clone()));
    let mut cmd = match host.options.agent_uid {
        None => {
            let mut cmd = std::process::Command::new(&argv[0]);
            cmd.args(&argv[1..]).env_clear().envs(env);
            cmd
        }
        Some(uid) => {
            let mut cmd = std::process::Command::new(host_program("setpriv", &path)?);
            cmd.env_clear()
                .args(drop_args(uid, &path)?)
                .args(env.iter().map(|(k, v)| format!("{k}={v}")))
                .args(argv);
            cmd
        }
    };
    cmd.stdin(std::process::Stdio::null());
    Ok(cmd)
}

/// `setpriv`'s arguments that drop to `uid`, its group and its groups, and
/// then run `env -i`, whose variables and command come next.
fn drop_args(uid: u32, path: &str) -> Result<Vec<String>, String> {
    Ok(vec![
        format!("--reuid={uid}"),
        format!("--regid={uid}"),
        "--init-groups".to_string(),
        "--".to_string(),
        host_program("env", path)?,
        "-i".to_string(),
        "--".to_string(),
    ])
}

/// The PTY command that starts the agent in `cwd` with the environment
/// `env`; `path` is the host's own `PATH`.
///
/// With an `agent_uid` the host is root, and `setpriv` drops to that uid.
/// `setpriv` is given none of `env` (Qodo 4897902688): a role names some of
/// it, and a loader variable naming a library the agent wrote would run that
/// library as root. `env -i`, which `setpriv` runs already dropped, puts the
/// environment in place and then runs the agent. The values are on that
/// `env`'s command line until it does, which another user in the sandbox could
/// read; there is none but root, and they are the agent's own.
fn command(
    spec: &StartSpec,
    env: Vec<(String, String)>,
    agent_uid: Option<u32>,
    cwd: &str,
    path: &str,
) -> Result<CommandBuilder, String> {
    let argv = agent_argv(spec);
    let mut cmd = match agent_uid {
        None => {
            let mut cmd = CommandBuilder::from_argv(argv.iter().map(Into::into).collect());
            cmd.env_clear();
            for (k, v) in env {
                cmd.env(k, v);
            }
            cmd
        }
        Some(uid) => {
            let mut cmd = CommandBuilder::new(host_program("setpriv", path)?);
            cmd.env_clear();
            cmd.args(drop_args(uid, path)?);
            // What the PTY crate sets for a command it starts itself.
            cmd.arg(format!("SHELL={}", cmd.get_shell()));
            cmd.args(env.iter().map(|(k, v)| format!("{k}={v}")));
            // `env` would take a program with `=` in its name for one more
            // variable.
            if argv[0].contains('=') {
                cmd.args(["/bin/sh", "-c", "exec \"$0\" \"$@\""]);
            }
            cmd.args(argv);
            cmd
        }
    };
    cmd.cwd(cwd);
    Ok(cmd)
}

pub(super) fn prepare_dirs(host: &Host) -> Result<(), String> {
    for dir in [&host.options.home, &host.options.work] {
        match host.options.agent_uid {
            // The agent's group is its uid, as `setpriv --regid` makes it.
            Some(uid) => give_dir(dir, uid, uid)?,
            None => {
                if std::fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) {
                    return Err(format!(
                        "{} is a symlink; the agent host does not follow it",
                        dir.display()
                    ));
                }
                std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
        }
    }
    Ok(())
}

/// Make `dir` a directory owned by `uid`, as root, changing only what it
/// opened: the parent (the host's choice, `/deck` in the actor template) is
/// opened with `O_NOFOLLOW`, so a symlink in its place is refused (its own
/// ancestors are the host's paths, resolved as they are); `dir` is made with
/// `mkdirat` and opened with `O_DIRECTORY | O_NOFOLLOW` relative to the
/// parent, so a symlink or a non-directory at `dir` is refused; and the open
/// descriptor is `fchown`ed. The parent also loses its group and other write
/// bits first. That keeps the agent from renaming the parent's entries only
/// when the parent belongs to another user (the template's `/deck` is
/// root's): one the agent owns, it can open up again, and then what this
/// hands over is whatever directory the agent put at the name, which it
/// could rename already.
///
/// `gid` is separate from `uid` although the host always passes the uid as
/// both: a caller that is not root may only give a directory to a group it
/// is in, and a test running as an ordinary user is often not in a group
/// numbered like its uid (macOS puts users in `staff`, 20).
fn give_dir(dir: &std::path::Path, uid: u32, gid: u32) -> Result<(), String> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
    use std::os::unix::ffi::OsStrExt as _;
    let fail = |what: &str| {
        format!(
            "{}: {what}: {}",
            dir.display(),
            std::io::Error::last_os_error()
        )
    };
    let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else {
        return Err(format!(
            "{}: not a directory the host can give",
            dir.display()
        ));
    };
    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let c_parent = std::ffi::CString::new(parent.as_os_str().as_bytes())
        .map_err(|_| format!("{}: has a NUL byte", parent.display()))?;
    let c_name = std::ffi::CString::new(name.as_bytes())
        .map_err(|_| format!("{}: has a NUL byte", dir.display()))?;
    // SAFETY: `open(2)` on a NUL-terminated path; the descriptor is owned
    // below.
    let raw = unsafe {
        libc::open(
            c_parent.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw < 0 {
        return Err(fail(
            "cannot open its parent (a symlink there is not followed)",
        ));
    }
    // SAFETY: `raw` is a descriptor this function just opened.
    let parent_fd = unsafe { OwnedFd::from_raw_fd(raw) };
    // SAFETY: an all-zero `stat` is a valid value to be overwritten.
    let mut meta: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `fstat(2)` into a `stat` we own.
    if unsafe { libc::fstat(parent_fd.as_raw_fd(), &mut meta) } != 0 {
        return Err(fail("cannot read its parent"));
    }
    let writable = libc::S_IWGRP | libc::S_IWOTH;
    if meta.st_mode & writable != 0 {
        // SAFETY: `fchmod(2)` on the parent's descriptor.
        if unsafe {
            libc::fchmod(
                parent_fd.as_raw_fd(),
                (meta.st_mode & 0o7777 & !writable) as _,
            )
        } != 0
        {
            return Err(fail("cannot make its parent unwritable by the agent"));
        }
    }
    // SAFETY: `mkdirat(2)` relative to the parent's descriptor.
    if unsafe { libc::mkdirat(parent_fd.as_raw_fd(), c_name.as_ptr(), 0o755) } != 0
        && std::io::Error::last_os_error().raw_os_error() != Some(libc::EEXIST)
    {
        return Err(fail("cannot create it"));
    }
    // SAFETY: `openat(2)` relative to the parent's descriptor; the
    // descriptor is owned below.
    let raw = unsafe {
        libc::openat(
            parent_fd.as_raw_fd(),
            c_name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw < 0 {
        return Err(format!(
            "{} is a symlink or not a directory; the agent host does not follow it ({})",
            dir.display(),
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `raw` is a descriptor this function just opened.
    let dir_fd = unsafe { OwnedFd::from_raw_fd(raw) };
    // SAFETY: `fchown(2)` on the directory's own descriptor.
    if unsafe { libc::fchown(dir_fd.as_raw_fd(), uid, gid) } != 0 {
        return Err(fail(&format!("cannot give it to {uid}:{gid}")));
    }
    Ok(())
}

pub(crate) fn chown(path: &std::path::Path, uid: u32) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt as _;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("{}: has a NUL byte", path.display()))?;
    // SAFETY: `chown(2)` on a NUL-terminated path we own; no memory is
    // shared with the kernel past the call.
    if unsafe { libc::chown(c.as_ptr(), uid, uid) } != 0 {
        return Err(format!(
            "{}: chown to {uid}: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// How long OpenCode may take to say its version, which starts its whole
/// program.
const OPENCODE_VERSION_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// `spec` with OpenCode started with a server of its own, as a local pane
/// starts it ([`crate::opencode_version::with_standalone`]): the deck's
/// plugins then run with this pane's environment. An OpenCode that says it is
/// 1.x, which has no such option, is started as it was asked for.
fn with_own_server(host: &Host, spec: &StartSpec, cwd: &str) -> Result<StartSpec, String> {
    use crate::opencode_version::{
        Major, after_assignments, opencode_program, version_said_by, with_standalone,
    };
    let mut spec = spec.clone();
    let (set, command) = after_assignments(spec.command.as_deref().unwrap_or_default());
    if let Some(program) = opencode_program(command)
        && let Some(standalone) = with_standalone(command)
    {
        let asked = vec![program.to_string(), "--version".to_string()];
        let mut ask = as_agent(host, &spec.env, asked)?;
        ask.current_dir(cwd);
        if version_said_by(ask, OPENCODE_VERSION_WAIT).map(Major::of) != Some(Major::V1) {
            spec.command = Some(format!("{set}{standalone}"));
        }
    }
    Ok(spec)
}

fn spawn(host: &Arc<Host>, spec: &StartSpec) -> Result<Running, String> {
    prepare_dirs(host)?;
    let cwd = running_cwd(host, spec);
    super::home::seed(
        &host.options.home,
        &cwd,
        &host.options.exe,
        host.options.agent_uid,
        spec,
    )
    .map_err(|e| format!("cannot prepare the agent's home: {e}"))?;
    let spec = &with_own_server(host, spec, &cwd)?;
    let rows = spec.rows.clamp(1, crate::agent_pty::PTY_RESIZE_DIM_MAX);
    let cols = spec.cols.clamp(1, crate::agent_pty::PTY_RESIZE_DIM_MAX);
    let pair = NativePtySystem::default()
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| format!("cannot open a PTY: {e}"))?;
    let path = std::env::var("PATH").unwrap_or_else(|_| SYSTEM_PATH.to_string());
    let env = agent_env(&own_env(spec), &host_env(host), Some(path.clone()));
    let ring_keys = {
        let (env, cwd) = (env.clone(), PathBuf::from(&cwd));
        let of = move |name: &str| {
            let found = env.iter().find(|(set, _)| set == name);
            found.map(|(_, value)| std::ffi::OsString::from(value))
        };
        let system = crate::composer_probe::ring_keys::system_dir(&of);
        let start = move || std::fs::canonicalize(&cwd).unwrap_or_else(|_| cwd.clone());
        CodexRingKeys::for_launch(spec.command.as_deref(), of, start, system)
    };
    let cmd = command(spec, env, host.options.agent_uid, &cwd, &path)?;
    let mut child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| format!("cannot start the agent: {e}"))?;
    drop(pair.slave);
    let pgid = child.process_id().map(|pid| pid as i32);
    {
        let mut slot = host.agent.lock();
        slot.ran = slot.ran.max(spec.generation);
    }
    // First in the log for this generation: no output or exit can be pushed
    // ahead of it, since the threads that push those start below.
    host.push(Sequenced::Event(Event::Started {
        generation: spec.generation,
        pid: pgid.map(|p| p as u32),
        cwd: Some(cwd.clone()),
        copies: Some(
            super::copies_dir(&host.options.home)
                .to_string_lossy()
                .into_owned(),
        ),
    }));
    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| format!("cannot read the PTY: {e}"))?;
    let mut writer = pair
        .master
        .take_writer()
        .map_err(|e| format!("cannot write the PTY: {e}"))?;
    let generation = spec.generation;
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let (input_tx, input_rx) = std_mpsc::channel::<Option<Piece>>();
    let input = Input {
        tx: input_tx,
        room: Arc::new(tokio::sync::Semaphore::new(INPUT_BYTES)),
        ledger: Arc::new(GenInput {
            link: Arc::clone(&host.link),
            state: Mutex::new((0, false)),
        }),
    };
    // The writer holds the count and the room, never a sender of its own
    // channel: it ends when the generation does ([`Input::end`] sends it
    // `None`), or when every sender is gone.
    let (writer_ledger, writer_room) = (Arc::clone(&input.ledger), Arc::clone(&input.room));
    let state_dir = host.options.state.clone();
    std::thread::spawn(move || {
        // In small chunks, each counted and then giving its room back once
        // written, so the count never runs ahead of the room.
        'pieces: while let Ok(Some(Piece { bytes, mut room })) = input_rx.recv() {
            for chunk in bytes.chunks(PTY_WRITE_CHUNK) {
                // PRD #2662 M9a's hold before the write
                // (`E2E_HOLD_INPUT_WRITE_FILE`).
                while super::input_write_held(&state_dir) && !writer_ledger.ended() {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                if writer_ledger.ended()
                    || writer
                        .write_all(chunk)
                        .and_then(|()| writer.flush())
                        .is_err()
                {
                    break 'pieces;
                }
                // The e2e build's hold (`E2E_HOLD_INPUT_DONE_FILE`): written,
                // and not counted done while it is there.
                while super::input_done_held(&state_dir) && !writer_ledger.ended() {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                writer_ledger.written(chunk.len() as u64);
                drop(room.split(chunk.len()));
            }
        }
        // The generation or its PTY is gone: what is queued is done with,
        // and a sender waiting for room is told so.
        writer_ledger.end();
        writer_room.close();
    });

    let (drained_tx, drained_rx) = std_mpsc::channel::<()>();
    let reader_host = Arc::clone(host);
    let reader_done = Arc::clone(&done);
    std::thread::spawn(move || {
        let mut buf = vec![0u8; READ_CHUNK];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if reader_done.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    reader_host.push(Sequenced::Out {
                        generation,
                        bytes: buf[..n].to_vec(),
                    });
                }
            }
        }
        let _ = drained_tx.send(());
    });

    let waiter_host = Arc::clone(host);
    let waiter_done = Arc::clone(&done);
    let waiter_input = input.clone();
    std::thread::spawn(move || {
        let status = child.wait();
        // Keystrokes still queued for an agent that exited are done with.
        waiter_input.end();
        let _ = drained_rx.recv_timeout(DRAIN_AFTER_EXIT);
        waiter_done.store(true, std::sync::atomic::Ordering::SeqCst);
        let (code, signal, error) = match status {
            // portable-pty keeps the signal's name private and shows it only
            // as `Terminated by <name>`.
            Ok(status) => match status.to_string().strip_prefix("Terminated by ") {
                Some(signal) => (None, Some(signal.to_string()), None),
                None => (Some(status.exit_code()), None, None),
            },
            Err(e) => (None, None, Some(e.to_string())),
        };
        tracing::info!(generation, ?code, ?signal, "agent host: the agent exited");
        report_exit(&waiter_host, generation, code, signal, error);
    });

    let capability = spec
        .env
        .iter()
        .find(|(name, _)| name == crate::hook_provenance::DOT_AGENT_DECK_PANE_CAPABILITY)
        .map(|(_, value)| value.clone());
    Ok(Running {
        generation,
        pgid,
        master: pair.master,
        input,
        done,
        ring_keys: Arc::new(ring_keys),
        capability,
    })
}

/// Tell the daemon `generation` exited, after the receipt records its agent
/// published: the daemon stops taking a generation's records once it reads
/// its exit, so a record a receiver published just before the agent exited
/// is sent ahead of it (review Q7), waiting at most
/// [`super::mail::EXIT_DRAIN`]. Called from a thread that is not the
/// runtime's.
pub(crate) fn report_exit(
    host: &Host,
    generation: u32,
    code: Option<u32>,
    signal: Option<String>,
    error: Option<String>,
) {
    if !host.mail.flush_blocking(super::mail::EXIT_DRAIN) {
        tracing::warn!(
            generation,
            "agent host: the agent's receipt records were not all sent ahead of its exit"
        );
    }
    host.push(Sequenced::Event(Event::Exited {
        generation,
        code,
        signal,
        error,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    /// Scenario: An agent in Substrate publishes a receipt record and exits right away, before the host's next periodic scan and with no hook connection after it. The host sends the record to the deck ahead of the generation's exit, so the deck reads it while the generation's mail is still open.
    #[spec("substrate/mail/016")]
    #[tokio::test(flavor = "multi_thread")]
    async fn mail_016_a_record_published_just_before_exit_goes_ahead_of_the_exit() {
        use crate::agent_link::frame::Mail;
        use crate::inbox_receipt::{AttemptCaps, Cap, RecordKey, RecordStage};
        let dir = crate::test_temp::tempdir().expect("a scratch dir");
        let base = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(base.join("run")).unwrap();
        let options = super::super::HostOptions {
            listen: super::super::Listen::Tcp("127.0.0.1:0".parse().unwrap()),
            state: base.join("state"),
            hook_socket: base.join("run").join("h.sock"),
            home: base.join("home"),
            work: base.join("work"),
            agent_uid: None,
            exe: std::env::current_exe().unwrap(),
            exit_with_parent: false,
            claim_file: None,
        };
        let (host, _inbound) = Host::new(options);
        let instance = host
            .mail
            .open(1, "worker".into(), "agent-1".into())
            .await
            .expect("a spool");
        let caps = AttemptCaps {
            handed: Cap([7; 16]),
            commit: Cap([9; 16]),
        };
        host.mail
            .apply(Mail::Caps {
                generation: 1,
                msg: "m-1".into(),
                a: 1,
                e: 1,
                handed: caps.handed.hex(),
                commit: caps.commit.hex(),
            })
            .await;
        let agent = crate::inbox_oneshot::open_pinned(&instance, "worker", "agent-1").unwrap();
        agent
            .publish(
                &RecordKey {
                    msg: "m-1".into(),
                    a: 1,
                    e: 1,
                    stage: RecordStage::Committed,
                },
                &caps.commit,
            )
            .unwrap();
        let exiting = Arc::clone(&host);
        tokio::task::spawn_blocking(move || report_exit(&exiting, 1, Some(0), None, None))
            .await
            .unwrap();
        let order: Vec<&str> = host.link.with_out(|out| {
            out.after(0)
                .filter_map(|(_, body)| match body {
                    Sequenced::Mail(Mail::Record { .. }) => Some("record"),
                    Sequenced::Event(Event::Exited { .. }) => Some("exited"),
                    _ => None,
                })
                .collect()
        });
        assert_eq!(order, vec!["record", "exited"]);
    }

    fn spec(command: Option<&str>) -> StartSpec {
        StartSpec {
            generation: 1,
            agent_type: None,
            command: command.map(str::to_string),
            shell: Some("/bin/sh".into()),
            cwd: None,
            env: vec![
                ("SHELL".into(), "/bin/zsh".into()),
                ("HOME".into(), "/daemon/home".into()),
                ("DOT_AGENT_DECK_PANE_ID".into(), "p1".into()),
            ],
            rows: 24,
            cols: 80,
            role: None,
            allow: Vec::new(),
            allow_revision: 0,
            checkout: None,
        }
    }

    /// Scenario: An agent's repository is still being cloned on its host, and the daemon asks for a redraw, as one that takes the agent back does; then it stops the agent, and a second signal follows. The redraw leaves the clone alone, the stop ends it as that signal's, and until then the host greets as running an agent that has had no process.
    #[spec("substrate/host/019")]
    #[tokio::test]
    async fn host_019_a_redraw_signal_does_not_cancel_a_clone_and_a_stop_does() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let base = scratch.path();
        let (host, _inbound) = Host::new(super::super::HostOptions {
            listen: super::super::Listen::Tcp("127.0.0.1:0".parse().unwrap()),
            state: base.join("state"),
            hook_socket: base.join("run").join("h.sock"),
            home: base.join("home"),
            work: base.join("work"),
            agent_uid: None,
            exe: std::env::current_exe().unwrap(),
            exit_with_parent: false,
            claim_file: None,
        });
        let slot = &host.agent;
        let (stop, stopped) = tokio::sync::watch::channel(false);
        assert!(slot.begin_preparing(&host, 1, stop, Default::default()));
        slot.signal(1, libc::SIGWINCH);
        assert!(!*stopped.borrow(), "a redraw is not a stop");
        assert_eq!(slot.state(), (HostState::Running, 1, false));
        slot.signal(1, libc::SIGTERM);
        assert!(*stopped.borrow(), "a stop is");
        slot.signal(1, libc::SIGKILL);
        slot.prepared(&host, spec(None), Err("stopped".into()));
        let exits: Vec<_> = host.link.with_out(|out| {
            out.after(0)
                .filter_map(|(_, body)| match body {
                    Sequenced::Event(Event::Exited { signal, error, .. }) => {
                        Some((signal.clone(), error.clone()))
                    }
                    _ => None,
                })
                .collect()
        });
        let by = Some(format!("signal {}", libc::SIGTERM));
        assert_eq!(exits, [(by, None)]);
        assert_eq!(slot.state(), (HostState::Exited, 1, false));
    }

    /// A multi-word command runs through the shell, a bare one directly, and
    /// no command is the shell.
    #[test]
    fn the_argv_is_built_as_a_local_pane_builds_it() {
        assert_eq!(agent_argv(&spec(Some("claude"))), vec!["claude"]);
        assert_eq!(
            agent_argv(&spec(Some("claude --model haiku"))),
            vec!["/bin/sh", "-c", "claude --model haiku"]
        );
        assert_eq!(agent_argv(&spec(None)), vec!["/bin/sh"]);
    }

    /// Scenario: the agent host starts an agent as another user, with a stand-in `setpriv` that records the options and the environment it is given and then runs what follows them (Qodo 4897902688). `setpriv` is asked for that user's uid, gid and groups. The role named `TEAM_REGION`, and the start also carries a loader variable. `setpriv`, which runs as root in an actor, is given neither, nor any other variable of the agent's; the agent gets them all. The agent's work directory holds programs of its own named `setpriv` and `env`, and neither is run.
    #[spec("substrate/creds/007")]
    #[test]
    fn creds_007_the_launcher_is_given_none_of_the_agents_variables() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = crate::test_temp::tempdir().expect("a scratch dir");
        let at = |name: &str| scratch.path().join(name);
        let script = |path: &std::path::Path, body: &str| {
            crate::test_isolation::write_script(path, format!("#!/bin/sh\n{body}\n"))
                .expect("a script");
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        for dir in ["bin", "work"] {
            std::fs::create_dir(at(dir)).unwrap();
        }
        script(
            &at("bin/setpriv"),
            &format!(
                "/usr/bin/env >{}\nwhile [ $# -gt 0 ] && [ \"$1\" != -- ]; do printf '%s\\n' \"$1\" >>{}; shift; done\nshift\nexec \"$@\"",
                at("launcher").display(),
                at("options").display()
            ),
        );
        script(
            &at("bin/an-agent"),
            &format!("/usr/bin/env >{}", at("agent").display()),
        );
        for name in ["setpriv", "env"] {
            script(
                &at("work").join(name),
                &format!("echo {name} >>{}", at("planted").display()),
            );
        }
        let path = format!("{}:/usr/bin:/bin", at("bin").display());
        let mut start = spec(Some("an-agent"));
        start.env.extend([
            ("TEAM_REGION".to_string(), "eu west=1".to_string()),
            (
                "LD_LIBRARY_PATH".to_string(),
                "/nonexistent-2662".to_string(),
            ),
        ]);
        let env = agent_env(&start.env, &[], Some(path.clone()));
        let work = at("work").to_string_lossy().into_owned();
        let cmd = command(&start, env, Some(4242), &work, &path).expect("a command");
        let pair = NativePtySystem::default()
            .openpty(PtySize::default())
            .expect("a PTY");
        let mut child = pair.slave.spawn_command(cmd).expect("it starts");
        let _ = child.wait();

        assert!(
            !at("planted").exists(),
            "the agent's own programs are not run"
        );
        let given = |file: &str| std::fs::read_to_string(at(file)).unwrap_or_default();
        let launcher = given("launcher");
        assert!(!launcher.is_empty(), "the stand-in setpriv ran");
        assert_eq!(
            given("options").lines().collect::<Vec<_>>(),
            ["--reuid=4242", "--regid=4242", "--init-groups"],
            "setpriv drops to the agent's uid, gid and groups"
        );
        for name in ["TEAM_REGION", "LD_LIBRARY_PATH", "DOT_AGENT_DECK", "HOME"] {
            assert!(
                !launcher.lines().any(|line| line.starts_with(name)),
                "{name} reached setpriv: {launcher}"
            );
        }
        let agent = given("agent");
        for line in [
            "TEAM_REGION=eu west=1",
            "LD_LIBRARY_PATH=/nonexistent-2662",
            "DOT_AGENT_DECK_PANE_ID=p1",
            "TERM=xterm-256color",
        ] {
            assert!(
                agent.lines().any(|l| l == line),
                "{line} is missing: {agent}"
            );
        }
        assert!(
            agent.lines().any(|l| l.starts_with("SHELL=/")),
            "the agent is still told its shell: {agent}"
        );
    }

    /// The host's endpoints win over `START`'s, and `SHELL` is never
    /// exported.
    #[test]
    fn the_host_endpoints_win_and_shell_is_not_exported() {
        let env = agent_env(
            &spec(None).env,
            &[("HOME".into(), "/deck/home".into())],
            Some("/bin".into()),
        );
        let get = |k: &str| {
            env.iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("HOME"), Some("/deck/home"));
        assert_eq!(get("SHELL"), None);
        assert_eq!(get("PATH"), Some("/bin"));
        assert_eq!(get("TERM"), Some("xterm-256color"));
        assert_eq!(get("DOT_AGENT_DECK_PANE_ID"), Some("p1"));
        assert_eq!(env.iter().filter(|(k, _)| k == "HOME").count(), 1);
    }

    /// A directory is given over through its descriptor: its parent stops
    /// being writable by others first, and a symlink or a file in its place,
    /// or a symlink in its parent's, is refused, its target untouched.
    #[test]
    fn a_directory_is_given_over_only_when_it_is_one() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let scratch = crate::test_temp::tempdir().expect("a scratch dir");
        let parent = scratch.path().join("deck");
        std::fs::create_dir(&parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o777)).unwrap();
        // SAFETY: `getuid(2)` and `getgid(2)` have no preconditions.
        let (me, my_group) = unsafe { (libc::getuid(), libc::getgid()) };
        give_dir(&parent.join("home"), me, my_group).unwrap();
        assert!(parent.join("home").is_dir());
        let given = std::fs::metadata(parent.join("home")).unwrap();
        assert_eq!((given.uid(), given.gid()), (me, my_group));
        assert_eq!(std::fs::metadata(&parent).unwrap().mode() & 0o777, 0o755);
        // Again, on what is already there.
        give_dir(&parent.join("home"), me, my_group).unwrap();

        let target = scratch.path().join("elsewhere");
        std::fs::create_dir(&target).unwrap();
        std::os::unix::fs::symlink(&target, parent.join("link")).unwrap();
        let err = give_dir(&parent.join("link"), me, my_group).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        std::fs::write(parent.join("file"), "x").unwrap();
        let err = give_dir(&parent.join("file"), me, my_group).unwrap_err();
        assert!(err.contains("not a directory"), "{err}");
        assert_eq!(std::fs::metadata(&target).unwrap().uid(), me);

        // A parent that is itself a symlink is not followed.
        std::os::unix::fs::symlink(&target, scratch.path().join("linked")).unwrap();
        let err = give_dir(&scratch.path().join("linked").join("home"), me, my_group).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert!(!target.join("home").exists());
    }

    /// A generation that writes and exits at once still reaches the log as
    /// `started`, then its output, then `exited`: nothing of it is pushed
    /// ahead of its start, so the exit stays the last of it.
    #[test]
    fn the_start_is_logged_before_any_output_or_exit() {
        let dir = crate::test_temp::tempdir().expect("a scratch dir");
        let (host, _rx) = Host::new(super::super::HostOptions {
            listen: super::super::Listen::Tcp("127.0.0.1:0".parse().unwrap()),
            state: dir.path().join("state"),
            hook_socket: dir.path().join("run").join("h.sock"),
            home: dir.path().join("home"),
            work: dir.path().join("work"),
            agent_uid: None,
            exe: std::env::current_exe().unwrap(),
            exit_with_parent: false,
            claim_file: None,
        });
        for generation in 1..=10u32 {
            let mut start = spec(Some("printf burst; exit 3"));
            start.generation = generation;
            host.agent.start(&host, start);
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            let kinds = loop {
                let kinds: Vec<&'static str> = host.link.with_out(|log| {
                    log.after(0)
                        .filter(|(_, b)| match b {
                            Sequenced::Out { generation: g, .. } => *g == generation,
                            Sequenced::Event(Event::Started { generation: g, .. })
                            | Sequenced::Event(Event::Exited { generation: g, .. }) => {
                                *g == generation
                            }
                            _ => false,
                        })
                        .map(|(_, b)| match b {
                            Sequenced::Out { .. } => "out",
                            Sequenced::Event(Event::Started { .. }) => "started",
                            _ => "exited",
                        })
                        .collect()
                });
                if kinds.contains(&"exited") {
                    break kinds;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "generation {generation} never exited: {kinds:?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            };
            assert_eq!(
                kinds.first(),
                Some(&"started"),
                "gen {generation}: {kinds:?}"
            );
            assert_eq!(kinds.last(), Some(&"exited"), "gen {generation}: {kinds:?}");
        }
    }

    /// Scenario: A generation runs, and a process inside it connects to the host's hook socket and sends a line; then a process outside it (the test itself, standing in for one an earlier generation left behind) does the same. The first line is relayed to the daemon, and the second connection is closed with nothing relayed.
    #[spec("substrate/host/008")]
    #[tokio::test(flavor = "multi_thread")]
    async fn host_008_a_peer_outside_the_running_generation_is_refused() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let dir = crate::test_temp::tempdir().expect("a scratch dir");
        let options = super::super::HostOptions {
            listen: super::super::Listen::Tcp("127.0.0.1:0".parse().unwrap()),
            state: dir.path().join("state"),
            hook_socket: dir.path().join("run").join("h.sock"),
            home: dir.path().join("home"),
            work: dir.path().join("work"),
            agent_uid: None,
            exe: std::env::current_exe().unwrap(),
            exit_with_parent: false,
            claim_file: None,
        };
        let listeners = super::super::Listeners::bind(&options).unwrap();
        let socket = options.hook_socket.clone();
        let (host, _rx) = Host::new(options);
        super::super::hooks::listen(&host, listeners.hook).unwrap();
        let Some(python) = super::super::test_support::python3() else {
            eprintln!("SKIP: no python3 to connect from inside the generation");
            return;
        };
        let member = format!(
            "{} -c \"import socket,sys; s=socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); \
             s.sendall(b'MEMBER-2662\\n'); s.shutdown(1); s.recv(1)\" {}; exec sleep 30",
            python.display(),
            socket.display()
        );
        host.agent.start(&host, spec(Some(&member)));
        let relayed = |host: &Host, text: &str| {
            host.link.with_out(|log| {
                log.after(0).any(|(_, body)| match body {
                    Sequenced::Event(event) => event
                        .hook_bytes()
                        .is_some_and(|bytes| String::from_utf8_lossy(&bytes).contains(text)),
                    _ => false,
                })
            })
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while !relayed(&host, "MEMBER-2662") {
            assert!(
                std::time::Instant::now() < deadline,
                "a process in the running generation was not served"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let mut outsider = tokio::net::UnixStream::connect(&socket).await.unwrap();
        let _ = outsider.write_all(b"OUTSIDER-2662\n").await;
        let _ = outsider.shutdown().await;
        let mut rest = Vec::new();
        let closed =
            tokio::time::timeout(Duration::from_secs(10), outsider.read_to_end(&mut rest)).await;
        assert!(closed.is_ok(), "the outsider's connection was not closed");
        tokio::time::sleep(Duration::from_millis(200)).await;
        let leader = host.agent.pgid();
        if let Some(pgid) = leader {
            signal_group(pgid, libc::SIGKILL);
        }
        assert!(
            !relayed(&host, "OUTSIDER-2662"),
            "a process outside the running generation was relayed as it"
        );
    }

    /// Scenario: A generation's start fails, so the host has started a generation but has no process to check a peer against; a process (the test itself) connects to the hook socket and sends a line. It is refused with nothing relayed rather than served unchecked; a process of the next generation, which does start, is relayed, tagged with that generation.
    #[spec("substrate/host/009")]
    #[tokio::test(flavor = "multi_thread")]
    async fn host_009_no_running_leader_refuses_and_a_hook_carries_its_generation() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let dir = crate::test_temp::tempdir().expect("a scratch dir");
        let options = super::super::HostOptions {
            listen: super::super::Listen::Tcp("127.0.0.1:0".parse().unwrap()),
            state: dir.path().join("state"),
            hook_socket: dir.path().join("run").join("h.sock"),
            home: dir.path().join("home"),
            work: dir.path().join("work"),
            agent_uid: None,
            exe: std::env::current_exe().unwrap(),
            exit_with_parent: false,
            claim_file: None,
        };
        let listeners = super::super::Listeners::bind(&options).unwrap();
        let socket = options.hook_socket.clone();
        let (host, _rx) = Host::new(options);
        super::super::hooks::listen(&host, listeners.hook).unwrap();
        host.agent
            .start(&host, spec(Some("/nonexistent/dot-agent-deck-2662")));
        let admission = host.agent.admission();
        assert!(
            admission.started_any && admission.running.is_none(),
            "{admission:?}"
        );
        let hooks = |host: &Host| -> Vec<(String, Option<u32>)> {
            host.link.with_out(|log| {
                log.after(0)
                    .filter_map(|(_, body)| match body {
                        Sequenced::Event(event @ Event::Hook { generation, .. }) => Some((
                            String::from_utf8_lossy(&event.hook_bytes()?).into_owned(),
                            *generation,
                        )),
                        _ => None,
                    })
                    .collect()
            })
        };
        let mut outsider = tokio::net::UnixStream::connect(&socket).await.unwrap();
        let _ = outsider.write_all(b"UNCHECKED-2662\n").await;
        let _ = outsider.shutdown().await;
        let mut rest = Vec::new();
        let closed =
            tokio::time::timeout(Duration::from_secs(10), outsider.read_to_end(&mut rest)).await;
        assert!(closed.is_ok(), "the unchecked connection was not closed");
        assert!(
            !hooks(&host)
                .iter()
                .any(|(text, _)| text.contains("UNCHECKED-2662")),
            "a peer was served with no running generation to check it against: {:?}",
            hooks(&host)
        );
        let Some(python) = super::super::test_support::python3() else {
            eprintln!("SKIP: no python3 to connect from inside the generation");
            return;
        };
        let member = format!(
            "{} -c \"import socket,sys; s=socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); \
             s.sendall(b'MEMBER-2662\\n'); s.shutdown(1); s.recv(1)\" {}; exec sleep 30",
            python.display(),
            socket.display()
        );
        let mut next = spec(Some(&member));
        next.generation = 2;
        host.agent.start(&host, next);
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let tagged = loop {
            if let Some((_, generation)) = hooks(&host)
                .into_iter()
                .find(|(text, _)| text.contains("MEMBER-2662"))
            {
                break generation;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "a process in the running generation was not served"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        if let Some(pgid) = host.agent.pgid() {
            signal_group(pgid, libc::SIGKILL);
        }
        assert_eq!(tagged, Some(2));
    }

    /// Scenario: An agent in a sandbox runs a hook that leaves a process of its own behind, in a session of its own, and exits; the process then connects to the deck, as the one that confirms a message was taken does. It is served as the running agent's. One the agent before this one left behind, which connects now, is refused.
    #[cfg(target_os = "linux")]
    #[spec("substrate/host/020")]
    #[tokio::test(flavor = "multi_thread")]
    async fn host_020_what_a_hook_leaves_behind_is_still_its_agents() {
        let Some(python) = super::super::test_support::python3() else {
            eprintln!("SKIP: no python3 to connect from a process left behind");
            return;
        };
        let dir = crate::test_temp::tempdir().expect("a scratch dir");
        let options = super::super::HostOptions {
            listen: super::super::Listen::Tcp("127.0.0.1:0".parse().unwrap()),
            state: dir.path().join("state"),
            hook_socket: dir.path().join("run").join("h.sock"),
            home: dir.path().join("home"),
            work: dir.path().join("work"),
            agent_uid: None,
            exe: std::env::current_exe().unwrap(),
            exit_with_parent: false,
            claim_file: None,
        };
        let listeners = super::super::Listeners::bind(&options).unwrap();
        let socket = options.hook_socket.clone();
        let (host, _rx) = Host::new(options);
        super::super::hooks::listen(&host, listeners.hook).unwrap();
        let script = dir.path().join("left.py");
        std::fs::write(
            &script,
            "import os,socket,sys,time\n\
             if os.fork(): sys.exit()\n\
             os.setsid()\n\
             sock, name, here = sys.argv[1:]\n\
             while os.getppid() == 0 or not os.path.exists(here + '/go'): time.sleep(0.02)\n\
             s = socket.socket(socket.AF_UNIX); s.settimeout(20); s.connect(sock)\n\
             try:\n    s.sendall((name + '\\n').encode()); s.shutdown(1); s.recv(1)\n\
             except OSError: pass\n\
             open(here + '/' + name, 'w').close()\n",
        )
        .unwrap();
        for (generation, name) in [(1, "LEFT-ONE"), (2, "LEFT-TWO")] {
            let mut next = spec(Some(&format!(
                "'{}' '{}' '{}' {name} '{}'; exec sleep 60",
                python.display(),
                script.display(),
                socket.display(),
                dir.path().display()
            )));
            next.generation = generation;
            next.env.push((
                crate::hook_provenance::DOT_AGENT_DECK_PANE_CAPABILITY.into(),
                format!("capability-{generation}"),
            ));
            host.agent.start(&host, next);
            // The hook is done, and what it left behind is on its own.
            let leader = host.agent.pgid().expect("the agent runs");
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            while std::fs::read_to_string(format!("/proc/{leader}/comm"))
                .map_or(true, |comm| comm.trim() != "sleep")
            {
                assert!(std::time::Instant::now() < deadline, "the hook hangs");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            if generation == 1 {
                signal_group(leader, libc::SIGKILL);
                while host.agent.admission().running.is_some_and(|r| r.live) {
                    assert!(std::time::Instant::now() < deadline, "it does not stop");
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        }
        std::fs::write(dir.path().join("go"), "").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while ["LEFT-ONE", "LEFT-TWO"]
            .iter()
            .any(|name| !dir.path().join(name).exists())
        {
            assert!(std::time::Instant::now() < deadline, "one did not finish");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if let Some(pgid) = host.agent.pgid() {
            signal_group(pgid, libc::SIGKILL);
        }
        let hooks: Vec<(String, Option<u32>)> = host.link.with_out(|log| {
            log.after(0)
                .filter_map(|(_, body)| match body {
                    Sequenced::Event(event @ Event::Hook { generation, .. }) => Some((
                        String::from_utf8_lossy(&event.hook_bytes()?).trim().into(),
                        *generation,
                    )),
                    _ => None,
                })
                .collect()
        });
        assert_eq!(hooks, vec![("LEFT-TWO".to_string(), Some(2))]);
    }
}
