//! Issue #1794: keep a daemon reachable over attach, or let it go.
//!
//! One `EMFILE` on the attach listener used to end the attach server while the
//! hook endpoint kept serving. No client could reach the daemon, and every
//! lazy-spawned replacement refused to start because the old daemon's hook
//! socket was still live. Two layers close that:
//!
//! - [`AcceptBackoff`] keeps the accept loop in `daemon_protocol` serving
//!   through errors that belong to one connection or to a moment, such as
//!   running out of descriptors, by waiting a short, capped delay and accepting
//!   again.
//! - [`supervise`] runs the attach server and, when it ends anyway, binds a
//!   fresh listener at the same path. Restarting keeps every agent and every
//!   orchestration role, which exist only in this daemon's memory. Only when
//!   the listener cannot be put back does it call its `lost` action, which in
//!   the daemon is [`stop_after_attach_lost`]: an unreachable daemon is worse
//!   than none, because the next client can start a fresh one.
//!
//! On Windows a rebind creates the pipe's first instance, which fails while a
//! connection the previous server accepted is still open, so there a daemon
//! whose attach server ended stops unless its clients have disconnected by the
//! last rebind. Windows builds do not ship yet.

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Notify;
use tracing::{error, info, warn};

use crate::agent_pty::AgentPtyRegistry;
use crate::platform::ipc::IpcListener;
use crate::state::SharedState;

/// The delay after the first failed accept of a streak; each further failure
/// doubles it up to [`ACCEPT_RETRY_CAP`].
pub const ACCEPT_RETRY_FIRST: Duration = Duration::from_millis(5);

/// The longest wait between two accepts in a streak of failures, so a
/// persistent error costs one attempt a second rather than a spinning core.
pub const ACCEPT_RETRY_CAP: Duration = Duration::from_secs(1);

/// A streak logs its first failure, then one line per this many, which at the
/// cap is about once a minute.
const ACCEPT_FAILURES_PER_LOG: u32 = 60;

/// Whether a failed `accept` concerns one connection or a passing shortage
/// rather than the listener itself, so accepting again later can succeed.
pub fn is_transient_accept_error(e: &io::Error) -> bool {
    #[cfg(unix)]
    if let Some(code) = e.raw_os_error()
        && [
            libc::EMFILE,
            libc::ENFILE,
            libc::ENOBUFS,
            libc::ENOMEM,
            libc::EPROTO,
        ]
        .contains(&code)
    {
        return true;
    }
    matches!(
        e.kind(),
        io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::Interrupted
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::TimedOut
            | io::ErrorKind::OutOfMemory
    )
}

/// The accept loop's retry state: how many accepts in a row have failed.
///
/// Two listeners use it. The attach listener ([`Self::default`]) retries only
/// transient errors ([`Self::after_error`]) and hands the rest to
/// [`supervise`], which binds a fresh listener. The hook listener
/// ([`Self::for_hooks`], PRD #164) has no supervisor and retries every error
/// ([`Self::after_any_error`]): on Windows its listener creates the missing
/// pipe instance again on the next accept, so waiting and accepting again is
/// its recovery, and one that never succeeds costs one attempt a second
/// instead of a spinning core.
#[derive(Debug)]
pub struct AcceptBackoff {
    failures: u32,
    endpoint: &'static str,
}

impl Default for AcceptBackoff {
    fn default() -> Self {
        Self {
            failures: 0,
            endpoint: "attach",
        }
    }
}

/// A hook listener whose accepts have failed this many times in a row (about a
/// minute at [`ACCEPT_RETRY_CAP`]) is reported as an error: agents' hooks are
/// not reaching the deck until it recovers.
pub const HOOK_ACCEPT_STUCK_AFTER: u32 = 60;

impl AcceptBackoff {
    /// The hook listener's retry state; see [`Self::after_any_error`].
    pub fn for_hooks() -> Self {
        Self {
            failures: 0,
            endpoint: "hook",
        }
    }

    /// How long to wait before accepting again after `e`, or `None` when `e`
    /// is not transient and the loop should end.
    pub fn after_error(&mut self, e: &io::Error) -> Option<Duration> {
        if !is_transient_accept_error(e) {
            return None;
        }
        Some(self.next_delay(e))
    }

    /// How long to wait before accepting again after `e`, whatever it is: for
    /// a listener that nothing rebinds, so accepting again is how it recovers.
    /// A streak that reaches [`HOOK_ACCEPT_STUCK_AFTER`] is logged as an error
    /// once, on top of [`Self::after_error`]'s periodic warning.
    pub fn after_any_error(&mut self, e: &io::Error) -> Duration {
        let delay = self.next_delay(e);
        if self.failures == HOOK_ACCEPT_STUCK_AFTER {
            error!(
                failures = self.failures,
                "the {} endpoint has failed every accept for about a minute: {e}; \
                 agents' hooks (status, work-done, delegate) are not reaching the deck \
                 until it recovers, and accepting is retried every {delay:?}",
                self.endpoint
            );
        }
        delay
    }

    /// Count one more failure and return the delay before the next accept.
    fn next_delay(&mut self, e: &io::Error) -> Duration {
        self.failures = self.failures.saturating_add(1);
        let delay = ACCEPT_RETRY_FIRST
            .saturating_mul(1u32.checked_shl(self.failures - 1).unwrap_or(u32::MAX))
            .min(ACCEPT_RETRY_CAP);
        if self.failures % ACCEPT_FAILURES_PER_LOG == 1 {
            warn!(
                failures = self.failures,
                "{} accept failed: {e}; accepting again in {delay:?}", self.endpoint
            );
        }
        delay
    }

    /// An accept succeeded: end the streak.
    pub fn after_success(&mut self) {
        if self.failures > 0 {
            info!(
                failures = self.failures,
                "{} accept recovered after failing", self.endpoint
            );
            self.failures = 0;
        }
    }
}

/// Waits before each attempt to bind a fresh listener once the attach server
/// has ended. Every attempt failing means the listener cannot be put back.
pub const REBIND_DELAYS: [Duration; 5] = [
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(800),
    Duration::from_millis(1600),
];

/// More than this many restarts within [`RESTART_WINDOW`] means each fresh
/// listener ends as soon as it starts, so restarting is given up.
pub const MAX_RESTARTS_IN_WINDOW: usize = 5;

/// See [`MAX_RESTARTS_IN_WINDOW`].
pub const RESTART_WINDOW: Duration = Duration::from_secs(60);

/// Serve attach on `listener` with `serve`, and every time the server ends,
/// bind a fresh listener at `path` and serve again. Calls `lost` and returns
/// when no listener can be bound after [`REBIND_DELAYS`], or when the server
/// ended more than [`MAX_RESTARTS_IN_WINDOW`] times within [`RESTART_WINDOW`].
///
/// Each run of `serve` is its own task, so a panic in the accept loop ends that
/// run like an error does rather than ending supervision. That task is aborted
/// when this future is dropped, so aborting supervision stops the listener too.
///
/// `state_dir` holds `spawn.lock` and the endpoint's lock, which a rebind
/// takes (see [`bind_under_spawn_lock`]).
pub async fn supervise<S, F, L, LF>(
    path: PathBuf,
    state_dir: PathBuf,
    listener: IpcListener,
    serve: S,
    lost: L,
) where
    S: FnMut(IpcListener) -> F,
    F: Future<Output = io::Result<()>> + Send + 'static,
    L: FnOnce() -> LF,
    LF: Future<Output = ()>,
{
    // With no daemon's lock directory to follow, the endpoint lock lives in
    // `state_dir`, beside `spawn.lock`. The daemon itself calls
    // [`supervise_endpoint`] with the lock its startup bound under.
    let endpoint = SupervisedEndpoint::new(&path, Some(&state_dir));
    supervise_endpoint(path, state_dir, listener, serve, lost, endpoint).await;
}

/// PRD #1886 review R9 / audit A6: what a daemon shares with the supervision
/// of one of its attach endpoints.
///
/// - `bound` is the device and inode the endpoint's path names while this
///   daemon listens there, updated on every rebind, so the exit removes the
///   path when it still names this daemon's socket at the check
///   ([`unlink_if_ours`]), the recovery's socket included.
/// - `lock_file` is the endpoint's lock as startup took it, with the daemon's
///   lock-directory override, so a rebind serialises with the lock that
///   another daemon using the same lock directory takes for that path.
/// - [`Self::stop`] asks supervision to close its listener and return; the
///   supervising task ends once the listener is closed, so a successor's
///   probe of the path does not find this daemon answering.
/// - [`Self::binds_settled`] waits for a rebind's blocking job, which outlives
///   an aborted supervision (auditor P2), to finish and let its locks go.
#[derive(Clone)]
pub struct SupervisedEndpoint {
    bound: Arc<std::sync::Mutex<Option<(u64, u64)>>>,
    lock_file: PathBuf,
    stop: tokio::sync::watch::Sender<bool>,
    binding: tokio::sync::watch::Sender<usize>,
}

impl SupervisedEndpoint {
    /// The endpoint at `path`, as just bound, with its lock in the root
    /// `lock_override` names (the default root when `None`). Its inode is read
    /// now; a bind that read it under the endpoint's lock hands it to
    /// [`Self::bound_as`] instead.
    pub fn new(path: &Path, lock_override: Option<&Path>) -> Self {
        Self::bound_as(path, endpoint_identity(path), lock_override)
    }

    /// The endpoint at `path`, bound as `identity` (the device and inode its
    /// bind read while it held the endpoint's lock, PR #2733 review R3), with
    /// its lock in the root `lock_override` names.
    pub fn bound_as(
        path: &Path,
        identity: Option<(u64, u64)>,
        lock_override: Option<&Path>,
    ) -> Self {
        Self {
            bound: Arc::new(std::sync::Mutex::new(identity)),
            lock_file: crate::daemon::endpoint_lock_path(path, lock_override),
            stop: tokio::sync::watch::channel(false).0,
            binding: tokio::sync::watch::channel(0).0,
        }
    }

    /// PRD #1886 auditor P2: wait at most `wait` until no rebind's blocking
    /// job is running for this endpoint, and say whether none is. A job runs
    /// to its end even when the supervision that started it is aborted, with
    /// the endpoint's locks held; one whose supervision is gone closes what it
    /// bound and unlinks only its own inode before letting the locks go
    /// ([`bind_holding`]). Its probe is bounded
    /// ([`crate::daemon_protocol::ENDPOINT_PROBE_TIMEOUT`]), so a job ends
    /// within about that long unless the filesystem itself stalls.
    pub async fn binds_settled(&self, wait: Duration) -> bool {
        let mut binding = self.binding.subscribe();
        tokio::time::timeout(wait, binding.wait_for(|running| *running == 0))
            .await
            .is_ok_and(|settled| settled.is_ok())
    }

    /// Count one blocking bind job as running until the guard is dropped.
    fn bind_started(&self) -> BindInFlight {
        self.binding.send_modify(|running| *running += 1);
        BindInFlight(self.binding.clone())
    }

    /// The inode this daemon listens on at the path now.
    pub fn bound(&self) -> Option<(u64, u64)> {
        *self.bound.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_bound(&self, bound: Option<(u64, u64)>) {
        *self.bound.lock().unwrap_or_else(|e| e.into_inner()) = bound;
    }

    /// Ask supervision to close its listener and return. Await the supervising
    /// task afterwards: it ends only once the server task, and with it the
    /// listener, is gone.
    pub fn stop(&self) {
        self.stop.send_replace(true);
    }

    async fn stopped(&self) {
        let mut stop = self.stop.subscribe();
        let _ = stop.wait_for(|stopped| *stopped).await;
    }

    /// Whether [`Self::stop`] has been asked for.
    fn is_stopped(&self) -> bool {
        *self.stop.borrow()
    }

    /// PRD #1886 review (Qodo 7 and 10): remove the endpoint at `path` while
    /// it names the inode this daemon bound there, holding the endpoint's lock
    /// across the check and the removal, so a successor that binds the path
    /// under the same lock cannot have its socket removed between them. When
    /// the lock is not free within [`EXIT_UNLINK_LOCK_WAIT`] the path is left
    /// alone: a later start's probe finds a socket nothing listens on stale.
    pub async fn unlink_if_ours_locked(&self, path: &Path) {
        if self.bound().is_none() {
            return;
        }
        match endpoint_lock_within(&self.lock_file, EXIT_UNLINK_LOCK_WAIT).await {
            Ok(lock) => {
                unlink_if_ours(path, self.bound());
                drop(lock);
            }
            Err(e) => warn!(
                "leaving the attach endpoint {} in place: its lock was not free ({e})",
                path.display()
            ),
        }
    }
}

/// How long [`SupervisedEndpoint::unlink_if_ours_locked`] waits for the
/// endpoint's lock: past a bind's bounded probe
/// ([`crate::daemon_protocol::ENDPOINT_PROBE_TIMEOUT`]) with room to spare.
const EXIT_UNLINK_LOCK_WAIT: Duration = Duration::from_secs(2);

/// [`supervise`], sharing `endpoint` with the daemon (review R9, audit A6).
pub async fn supervise_endpoint<S, F, L, LF>(
    path: PathBuf,
    state_dir: PathBuf,
    listener: IpcListener,
    mut serve: S,
    lost: L,
    endpoint: SupervisedEndpoint,
) where
    S: FnMut(IpcListener) -> F,
    F: Future<Output = io::Result<()>> + Send + 'static,
    L: FnOnce() -> LF,
    LF: Future<Output = ()>,
{
    let mut listener = listener;
    let mut restarts: Vec<Instant> = Vec::new();
    loop {
        // PRD #1886 (design 4.6): the inode this listener was bound to, so a
        // path that is removed or replaced under a live server is noticed and
        // listened on again, with the class the `serve` closure carries. Read
        // where the listener was bound (startup's bind, under its lock,
        // or just after a rebind), not here: a path removed before this task
        // first runs would otherwise read as nothing to watch.
        let bound = endpoint.bound();
        let mut server = AbortOnDrop(tokio::spawn(serve(listener)));
        tokio::select! {
            ended = &mut server.0 => match ended {
                Ok(Ok(())) => error!("attach protocol server stopped"),
                Ok(Err(e)) => error!("attach protocol server error: {e}"),
                Err(e) => error!("attach protocol server failed: {e}"),
            },
            () = endpoint_lost(&path, bound) => {
                warn!(
                    "the attach endpoint {} was removed or replaced; listening there again",
                    path.display()
                );
                server.close().await;
            }
            () = endpoint.stopped() => {
                server.close().await;
                return;
            }
        }
        let now = Instant::now();
        restarts.retain(|at| now.duration_since(*at) < RESTART_WINDOW);
        if restarts.len() >= MAX_RESTARTS_IN_WINDOW {
            error!(
                restarts = restarts.len(),
                window_secs = RESTART_WINDOW.as_secs(),
                "the attach server keeps ending; no longer restarting it"
            );
            lost().await;
            return;
        }
        restarts.push(now);
        // Nothing listens here now; the path is no longer this daemon's.
        endpoint.set_bound(None);
        // PRD #1886 re-review N2: not cancelled by a stop. A stop ends the
        // waits between attempts and for the locks, but a bind under way runs
        // to its end with its locks held, so supervision reports the endpoint
        // closed only once nothing of this daemon's is being bound there.
        let exclusive: ExclusiveBind = Arc::new(crate::daemon_protocol::bind_endpoint_exclusive);
        match rebind(&path, &state_dir, &endpoint, exclusive).await {
            Rebound::Listening(fresh, identity) => {
                endpoint.set_bound(identity);
                listener = fresh;
            }
            Rebound::Stopped => return,
            Rebound::Failed => {
                lost().await;
                return;
            }
        }
    }
}

/// How often a supervised endpoint's path is checked against the inode it was
/// bound to.
const ENDPOINT_CHECK_EVERY: Duration = Duration::from_millis(250);

/// PRD #1886 (design 4.6): at exit, remove the endpoint at `path` only when
/// it is still the inode `bound` this daemon bound there, so a daemon exiting
/// late leaves a successor's socket alone.
pub fn unlink_if_ours(path: &Path, bound: Option<(u64, u64)>) {
    if bound.is_some()
        && endpoint_identity(path) == bound
        && let Err(e) = std::fs::remove_file(path)
    {
        warn!(
            "could not remove the attach endpoint {}: {e}",
            path.display()
        );
    }
}

/// The device and inode at `path`, where it is a filesystem endpoint.
#[cfg(unix)]
pub(crate) fn endpoint_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path)
        .ok()
        .map(|meta| (meta.dev(), meta.ino()))
}

/// A pipe name has no inode to lose.
#[cfg(not(unix))]
pub(crate) fn endpoint_identity(_path: &Path) -> Option<(u64, u64)> {
    None
}

/// Resolves once `path` no longer names the inode `bound` (removed, or
/// replaced by another); never when the bind's inode was not read.
async fn endpoint_lost(path: &Path, bound: Option<(u64, u64)>) {
    let Some(bound) = bound else {
        return std::future::pending().await;
    };
    loop {
        tokio::time::sleep(ENDPOINT_CHECK_EVERY).await;
        if endpoint_identity(path) != Some(bound) {
            return;
        }
    }
}

/// One rebind job counted in [`SupervisedEndpoint::binds_settled`] while it
/// lives; dropped last in the job, after its listener and locks.
struct BindInFlight(tokio::sync::watch::Sender<usize>);

impl Drop for BindInFlight {
    fn drop(&mut self) {
        self.0
            .send_modify(|running| *running = running.saturating_sub(1));
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<io::Result<()>>);

impl AbortOnDrop {
    /// Abort the server and wait until its task is gone, so the listener it
    /// held is closed before the caller binds the path again or exits (review
    /// R9: an abort alone only asks, and the listener could still answer a
    /// successor's probe).
    async fn close(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// How a locked rebind binds over a stale inode: the probe, unlink and bind
/// that startup uses. A test stands in one that pauses after the probe.
type ExclusiveBind = Arc<dyn Fn(&Path) -> io::Result<IpcListener> + Send + Sync>;

/// How [`rebind`] ended.
enum Rebound {
    /// A fresh listener, with the device and inode it was bound to.
    Listening(IpcListener, Option<(u64, u64)>),
    /// Supervision was stopped; nothing of this daemon's listens at the path.
    Stopped,
    /// Every attempt failed.
    Failed,
}

/// One attempt of [`bind_under_spawn_lock`].
enum Attempt {
    Bound(IpcListener, Option<(u64, u64)>),
    Stopped,
    Failed(io::Error),
}

async fn rebind(
    path: &Path,
    state_dir: &Path,
    endpoint: &SupervisedEndpoint,
    exclusive: ExclusiveBind,
) -> Rebound {
    for delay in REBIND_DELAYS {
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            () = endpoint.stopped() => return Rebound::Stopped,
        }
        match bind_under_spawn_lock(path, state_dir, endpoint, exclusive.clone()).await {
            Attempt::Bound(listener, identity) => {
                // Not the startup line `Attach protocol listening on`, which the
                // cross-version harness counts to tell one daemon from two.
                warn!("attach listener re-established on {}", path.display());
                return Rebound::Listening(listener, identity);
            }
            Attempt::Stopped => return Rebound::Stopped,
            Attempt::Failed(e) => warn!("could not listen on {} again: {e}", path.display()),
        }
    }
    error!(
        attempts = REBIND_DELAYS.len(),
        "could not listen on {} again; no client can reach this daemon",
        path.display()
    );
    Rebound::Failed
}

/// Bind a fresh attach listener at `path` while holding `spawn.lock` in
/// `state_dir`. A client that finds the endpoint dead removes it and starts a
/// daemon under that lock (`daemon_attach::ensure_daemon_running`), so binding
/// outside it could land between that client's probe and its unlink, and the
/// client would unlink the listener just bound. The wait for the lock is
/// bounded past a client's own wait for a daemon to start; if it runs out, or
/// the lock cannot be taken, the bind goes ahead without it. On Unix a wait
/// that runs out leaves nothing waiting for the lock
/// ([`crate::platform::lock::acquire_spawn_lock_within`]).
///
/// PRD #1886 audit A6: the endpoint's own lock, the one startup bound it
/// under (with the daemon's lock-directory override, carried in `endpoint`),
/// so a rebind and another daemon's bind of the path serialise on one lock.
/// Without that lock the rebind never unlinks: it binds only where nothing is
/// at the path, and otherwise fails this attempt, for [`rebind`] to try again.
///
/// PRD #1886 re-review N2: a stop ends the waits for the locks, but once the
/// bind has begun it runs to its end with both locks held, in the blocking
/// job itself, so a caller dropped mid-bind cannot let another binder in
/// between this bind's probe and its unlink. A listener bound after the stop
/// is closed, and the path unlinked only while it names that listener's own
/// inode, before the locks are let go.
async fn bind_under_spawn_lock(
    path: &Path,
    state_dir: &Path,
    endpoint: &SupervisedEndpoint,
    exclusive: ExclusiveBind,
) -> Attempt {
    use crate::platform::lock::LockWaitError;
    let wait = crate::daemon_attach::daemon_start_poll_timeout() + SPAWN_LOCK_EXTRA_WAIT;
    let spawn_lock = async {
        crate::platform::fsperm::ensure_owner_only_dir(state_dir)?;
        crate::platform::lock::acquire_spawn_lock_within(&state_dir.join("spawn.lock"), wait)
            .await
            .map_err(|e| match e {
                LockWaitError::Busy => io::Error::new(io::ErrorKind::TimedOut, "waited too long"),
                LockWaitError::Failed(e) => e,
            })
    };
    let lock = tokio::select! {
        lock = spawn_lock => lock,
        () = endpoint.stopped() => return Attempt::Stopped,
    };
    if let Err(e) = &lock {
        warn!("binding the attach listener without the spawn lock: {e}");
    }
    // PRD #1886 (design 4.6): the endpoint's own lock, then the same
    // probe-before-unlink rule startup binds with, so a recovery does
    // not replace a live listener of a daemon that shares its lock directory.
    let endpoint_lock = tokio::select! {
        endpoint_lock = endpoint_lock_within(&endpoint.lock_file, wait) => endpoint_lock,
        () = endpoint.stopped() => return Attempt::Stopped,
    };
    if let Err(e) = &endpoint_lock {
        warn!(
            "binding the attach listener without its endpoint lock ({e}), so only where nothing is at {}",
            path.display()
        );
    }
    let held = (lock.ok(), endpoint_lock.ok());
    let (bound, held) = match bind_holding(path, held, exclusive, endpoint.bind_started()).await {
        Ok(done) => done,
        Err(e) => return Attempt::Failed(e),
    };
    let attempt = match bound {
        Ok((listener, identity)) if endpoint.is_stopped() => {
            drop(listener);
            unlink_if_ours(path, identity);
            Attempt::Stopped
        }
        Ok((listener, identity)) => Attempt::Bound(listener, identity),
        Err(e) => Attempt::Failed(e),
    };
    drop(held);
    attempt
}

/// The endpoint lock in `lock_file`, waiting at most `wait`.
async fn endpoint_lock_within(
    lock_file: &Path,
    wait: Duration,
) -> io::Result<crate::platform::lock::SpawnLock> {
    use crate::platform::lock::LockWaitError;
    if let Some(parent) = lock_file.parent() {
        crate::platform::fsperm::ensure_owner_only_dir(parent)?;
    }
    crate::platform::lock::acquire_spawn_lock_within(lock_file, wait)
        .await
        .map_err(|e| match e {
            LockWaitError::Busy => io::Error::new(io::ErrorKind::TimedOut, "waited too long"),
            LockWaitError::Failed(e) => e,
        })
}

/// The spawn lock and the endpoint lock, each where it was taken.
type HeldLocks = (
    Option<crate::platform::lock::SpawnLock>,
    Option<crate::platform::lock::SpawnLock>,
);

/// What one blocking bind returns: the listener with the device and inode it
/// was bound to, read while the locks are held.
type BoundListener = io::Result<(IpcListener, Option<(u64, u64)>)>;

/// Bind at `path` in a blocking job that owns `held` until the bind returns,
/// and hands the locks back with the result: with the endpoint lock held,
/// over a stale inode through `exclusive`
/// ([`crate::daemon_protocol::bind_endpoint_exclusive`] in production);
/// without it, only where nothing is at the path, unlinking nothing.
///
/// PRD #1886 auditor P2: when the caller is gone by the time the bind returns
/// (an aborted supervision), the job itself closes what it bound and unlinks
/// the path only while it names that listener's own inode, then lets the
/// locks go; `in_flight` is dropped after all of that, so
/// [`SupervisedEndpoint::binds_settled`] reports the job done only once
/// nothing of it is left.
async fn bind_holding(
    path: &Path,
    held: HeldLocks,
    exclusive: ExclusiveBind,
    in_flight: BindInFlight,
) -> io::Result<(BoundListener, HeldLocks)> {
    let path = path.to_path_buf();
    let (done, result) = tokio::sync::oneshot::channel();
    // The job's own handle is not awaited: the result comes back on `done`,
    // so a caller dropped mid-bind leaves the job a way to tell.
    drop(tokio::task::spawn_blocking(move || {
        let bound = if held.1.is_some() {
            exclusive(&path)
        } else {
            IpcListener::bind(&path)
        };
        let bound = bound.map(|listener| (listener, endpoint_identity(&path)));
        if let Err((abandoned, held)) = done.send((bound, held)) {
            if let Ok((listener, identity)) = abandoned {
                drop(listener);
                unlink_if_ours(&path, identity);
            }
            drop(held);
        }
        drop(in_flight);
    }));
    result
        .await
        .map_err(|_| io::Error::other("the blocking bind job ended without a result"))
}

/// How much longer than a client's own wait for a daemon to start a rebind
/// waits for the spawn lock.
const SPAWN_LOCK_EXTRA_WAIT: Duration = Duration::from_secs(5);

/// The daemon's `lost` action for [`supervise`]: stop the way a termination
/// signal does, so the hook endpoint is released and the next client can start
/// a fresh daemon. Names what it stops before the drain (issue #1109), drains
/// the agents with the usual grace, then releases the hook loop. Does nothing
/// when the daemon has already committed to a restart, which is exiting anyway.
pub async fn stop_after_attach_lost(
    shutdown: Arc<Notify>,
    registry: Arc<AgentPtyRegistry>,
    state: SharedState,
    restart: Arc<crate::daemon_restart::RestartControl>,
) {
    if !restart.stop_wins("attach-lost") {
        return;
    }
    error!(
        "shutting the daemon down because no client can reach it over attach \
         (every managed agent will be stopped); the next client starts a fresh daemon"
    );
    crate::daemon_stop::log_teardown_inventory(&state, &registry, "attach-lost").await;
    let _ = tokio::task::spawn_blocking(move || {
        registry.shutdown_all_graceful(crate::agent_pty::AGENT_TERMINATE_GRACE);
    })
    .await;
    shutdown.notify_one();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PRD #1886 (design 4.6): the watch notices a supervised endpoint's path
    /// removed, and one replaced by another inode.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_endpoint_removed_or_replaced_is_noticed() {
        let root = crate::test_temp::tempdir().unwrap();
        let path = root.path().join("attach.sock");
        let wait = Duration::from_secs(10);
        std::fs::write(&path, b"").unwrap();
        let bound = endpoint_identity(&path);
        assert!(bound.is_some());
        // Unchanged: not lost.
        assert!(
            tokio::time::timeout(ENDPOINT_CHECK_EVERY * 3, endpoint_lost(&path, bound))
                .await
                .is_err()
        );
        std::fs::remove_file(&path).unwrap();
        tokio::time::timeout(wait, endpoint_lost(&path, bound))
            .await
            .expect("a removed endpoint is lost");
        // Another inode renamed over the path: both exist at once, so their
        // inode numbers differ.
        std::fs::write(&path, b"").unwrap();
        let bound = endpoint_identity(&path);
        let other = root.path().join("other");
        std::fs::write(&other, b"").unwrap();
        std::fs::rename(&other, &path).unwrap();
        tokio::time::timeout(wait, endpoint_lost(&path, bound))
            .await
            .expect("a replaced endpoint is lost");
        // An identity never read is never lost.
        assert!(
            tokio::time::timeout(ENDPOINT_CHECK_EVERY * 3, endpoint_lost(&path, None))
                .await
                .is_err()
        );
    }

    /// PR #2733 review R3: a startup bind reads its socket's inode before it
    /// lets the endpoint's lock go, so a path replaced by another process
    /// right after the lock drops is not recorded as this daemon's, and the
    /// exit leaves that other socket in place.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_startup_bind_records_the_inode_it_bound_under_its_lock() {
        let root = crate::test_temp::tempdir().unwrap();
        let path = root.path().join("attach.sock");
        let locks = root.path().join("locks");
        let lock_file = crate::daemon::endpoint_lock_path(&path, Some(&locks));
        let (listener, bound) = crate::daemon_protocol::bind_endpoint_locked(&path, &lock_file)
            .await
            .unwrap();
        assert!(bound.is_some());
        assert_eq!(bound, endpoint_identity(&path));

        // Another process renames its own socket over the path in the window
        // after the lock was let go.
        let other = root.path().join("other.sock");
        let foreign = std::os::unix::net::UnixListener::bind(&other).unwrap();
        std::fs::rename(&other, &path).unwrap();
        assert_ne!(endpoint_identity(&path), bound);

        let endpoint = SupervisedEndpoint::bound_as(&path, bound, Some(&locks));
        assert_eq!(
            endpoint.bound(),
            bound,
            "the inode the bind read, not the one there now"
        );
        endpoint.unlink_if_ours_locked(&path).await;
        assert!(
            std::os::unix::net::UnixStream::connect(&path).is_ok(),
            "the other process's socket is still at the path"
        );
        drop((listener, foreign));
    }

    /// PRD #1886 review R9: the daemon's shared endpoint follows a rebind,
    /// so the exit removes the rebound socket; and a stopped supervision has
    /// closed its listener by the time it returns, so nothing answers at the
    /// path when a successor probes it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_rebound_endpoint_is_removed_at_exit_and_closed_before_it() {
        let root = crate::test_temp::tempdir().unwrap();
        let path = root.path().join("attach.sock");
        let locks = root.path().join("locks");
        let state = root.path().join("state");
        let listener = crate::daemon_protocol::bind_endpoint_exclusive(&path).unwrap();
        let endpoint = SupervisedEndpoint::new(&path, Some(&locks));
        assert_eq!(
            endpoint.lock_file,
            crate::daemon::endpoint_lock_path(&path, Some(&locks)),
            "the rebind takes the lock startup bound under (audit A6)"
        );
        assert!(endpoint.bound().is_some());
        let supervision = tokio::spawn(supervise_endpoint(
            path.clone(),
            state,
            listener,
            |listener: IpcListener| async move {
                loop {
                    drop(listener.accept().await?);
                }
            },
            || async {},
            endpoint.clone(),
        ));
        std::fs::remove_file(&path).unwrap();
        // The filesystem may hand the fresh socket the removed one's inode
        // number, so the rebind shows as a listener answering at the path
        // again, with the shared identity naming what is there.
        let deadline = Instant::now() + Duration::from_secs(20);
        while !(std::os::unix::net::UnixStream::connect(&path).is_ok()
            && endpoint.bound().is_some()
            && endpoint.bound() == endpoint_identity(&path))
        {
            assert!(Instant::now() < deadline, "never rebound");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        endpoint.stop();
        tokio::time::timeout(Duration::from_secs(10), supervision)
            .await
            .expect("supervision ends once stopped")
            .unwrap();
        assert!(
            std::os::unix::net::UnixStream::connect(&path).is_err(),
            "the listener is closed when supervision returns"
        );
        unlink_if_ours(&path, endpoint.bound());
        assert!(!path.exists(), "the rebound socket is removed at exit");
    }

    /// PRD #1886 audit A6: a rebind that could not take the endpoint lock
    /// unlinks nothing. A stale inode at the path stays, and the attempt
    /// fails for the next one to retry; with the lock, the same inode is
    /// replaced as startup replaces it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_rebind_without_the_endpoint_lock_unlinks_nothing() {
        let root = crate::test_temp::tempdir().unwrap();
        let path = root.path().join("attach.sock");
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        let stale = endpoint_identity(&path);
        assert!(stale.is_some());
        let endpoint = SupervisedEndpoint::new(&path, Some(&root.path().join("locks")));
        let unlocked = || bind_holding(&path, (None, None), exclusive(), endpoint.bind_started());
        assert!(unlocked().await.unwrap().0.is_err());
        assert_eq!(endpoint_identity(&path), stale, "nothing was unlinked");
        assert!(std::os::unix::net::UnixStream::connect(&path).is_err());
        let endpoint_lock = endpoint_lock_within(
            &root.path().join("locks").join("attach.lock"),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        let (bound, _held) = bind_holding(
            &path,
            (None, Some(endpoint_lock)),
            exclusive(),
            endpoint.bind_started(),
        )
        .await
        .unwrap();
        let (bound, identity) = bound.expect("bound over the stale inode");
        assert_eq!(
            identity,
            endpoint_identity(&path),
            "the identity is the bind's"
        );
        assert!(std::os::unix::net::UnixStream::connect(&path).is_ok());
        drop(bound);
        // Where nothing is at the path, an unlocked bind still binds.
        std::fs::remove_file(&path).unwrap();
        assert!(unlocked().await.unwrap().0.is_ok());
    }

    #[cfg(unix)]
    fn exclusive() -> ExclusiveBind {
        Arc::new(crate::daemon_protocol::bind_endpoint_exclusive)
    }

    /// PRD #1886 re-review N2 (CWE-362): a stop that arrives while a rebind
    /// is between its probe of a stale inode and the unlink does not cancel
    /// the bind or let its locks go early. Another binder using the same
    /// endpoint lock waits for that bind to finish; the stopped rebind closes
    /// what it bound and unlinks only its own inode; and the other binder's
    /// live socket is never unlinked.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_mid_rebind_never_unlinks_a_binder_sharing_the_lock() {
        let root = crate::test_temp::tempdir().unwrap();
        let path = root.path().join("attach.sock");
        let locks = root.path().join("locks");
        let state = root.path().join("state");
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        assert!(endpoint_identity(&path).is_some(), "a stale inode to probe");
        let endpoint = SupervisedEndpoint::new(&path, Some(&locks));

        // The barrier: the rebind's bind reports the stale probe, then waits
        // to be released before it unlinks and binds.
        let (probed_tx, probed_rx) = tokio::sync::oneshot::channel::<()>();
        let probed_tx = std::sync::Mutex::new(Some(probed_tx));
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = std::sync::Mutex::new(release_rx);
        let paused: ExclusiveBind = Arc::new(move |path: &Path| {
            crate::daemon_protocol::bind_endpoint_exclusive_after_probe(path, || {
                if let Some(probed) = probed_tx.lock().unwrap().take() {
                    let _ = probed.send(());
                    let _ = release_rx.lock().unwrap().recv();
                }
            })
        });
        let rebinding = tokio::spawn({
            let (path, endpoint) = (path.clone(), endpoint.clone());
            async move { rebind(&path, &state, &endpoint, paused).await }
        });
        tokio::time::timeout(Duration::from_secs(20), probed_rx)
            .await
            .expect("the rebind probes the stale inode")
            .unwrap();

        endpoint.stop();
        let second = tokio::spawn({
            let (path, lock_file) = (path.clone(), endpoint.lock_file.clone());
            async move {
                crate::daemon_protocol::bind_endpoint_locked(&path, &lock_file)
                    .await
                    .map(|(listener, _)| listener)
            }
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            !second.is_finished(),
            "the other binder waits for the lock the bind under way holds"
        );
        assert!(
            !rebinding.is_finished(),
            "a stop does not end the rebind while its bind is under way"
        );

        release_tx.send(()).unwrap();
        let rebound = tokio::time::timeout(Duration::from_secs(10), rebinding)
            .await
            .expect("the rebind settles once its bind returns")
            .unwrap();
        assert!(
            matches!(rebound, Rebound::Stopped),
            "a stopped rebind keeps nothing it bound"
        );
        let second = tokio::time::timeout(Duration::from_secs(10), second)
            .await
            .expect("the other binder gets the lock")
            .unwrap()
            .expect("the other binder binds");
        assert!(
            std::os::unix::net::UnixStream::connect(&path).is_ok(),
            "the other binder's live socket is still at the path"
        );
        drop(second);
    }

    /// PRD #1886 auditor P2: aborting a supervision mid-rebind (the daemon's
    /// fallback once [`crate::daemon`]'s close wait runs out) does not end
    /// the rebind's blocking job. [`SupervisedEndpoint::binds_settled`]
    /// reports the job running, and its endpoint lock held, until the bind
    /// returns; the job, finding nobody waiting for its result, then closes
    /// what it bound, unlinks its own inode and lets the lock go.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_aborted_supervision_mid_rebind_settles_and_leaves_nothing_bound() {
        let root = crate::test_temp::tempdir().unwrap();
        let path = root.path().join("attach.sock");
        let locks = root.path().join("locks");
        let state = root.path().join("state");
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        let endpoint = SupervisedEndpoint::new(&path, Some(&locks));
        assert!(
            endpoint.binds_settled(Duration::ZERO).await,
            "no bind runs before the rebind"
        );

        let (probed_tx, probed_rx) = tokio::sync::oneshot::channel::<()>();
        let probed_tx = std::sync::Mutex::new(Some(probed_tx));
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = std::sync::Mutex::new(release_rx);
        let paused: ExclusiveBind = Arc::new(move |path: &Path| {
            crate::daemon_protocol::bind_endpoint_exclusive_after_probe(path, || {
                if let Some(probed) = probed_tx.lock().unwrap().take() {
                    let _ = probed.send(());
                    let _ = release_rx.lock().unwrap().recv();
                }
            })
        });
        let rebinding = tokio::spawn({
            let (path, endpoint) = (path.clone(), endpoint.clone());
            async move { rebind(&path, &state, &endpoint, paused).await }
        });
        tokio::time::timeout(Duration::from_secs(20), probed_rx)
            .await
            .expect("the rebind probes the stale inode")
            .unwrap();

        // The forced abort: the supervising future is gone, its job is not.
        rebinding.abort();
        assert!(
            rebinding.await.is_err_and(|e| e.is_cancelled()),
            "the rebind was cancelled"
        );
        assert!(
            !endpoint.binds_settled(Duration::from_millis(300)).await,
            "the bind job still runs after the abort"
        );
        assert_eq!(
            endpoint_lock_within(&endpoint.lock_file, Duration::from_millis(300))
                .await
                .err()
                .map(|e| e.kind()),
            Some(io::ErrorKind::TimedOut),
            "the job holds the endpoint lock until it returns"
        );

        release_tx.send(()).unwrap();
        assert!(
            endpoint.binds_settled(Duration::from_secs(10)).await,
            "the job ends once its bind returns"
        );
        assert!(
            !path.exists(),
            "the abandoned job closed its listener and unlinked its own inode"
        );
        assert!(
            endpoint_lock_within(&endpoint.lock_file, Duration::from_secs(5))
                .await
                .is_ok(),
            "the job let the endpoint lock go"
        );
    }

    /// PRD #1886 review (Qodo 10): the exit's removal of its own socket waits
    /// for the endpoint lock. While a successor holds that lock (to bind the
    /// path), the exiting daemon's socket stays; once the successor has
    /// replaced it and let the lock go, the exit finds the path no longer
    /// names its inode and leaves the successor's socket alone.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_exit_unlink_waits_for_the_endpoint_lock_and_spares_a_successor() {
        let root = crate::test_temp::tempdir().unwrap();
        let path = root.path().join("attach.sock");
        let locks = root.path().join("locks");
        let ours = crate::daemon_protocol::bind_endpoint_exclusive(&path).unwrap();
        let endpoint = SupervisedEndpoint::new(&path, Some(&locks));
        let ours_identity = endpoint.bound();
        assert!(ours_identity.is_some());
        drop(ours);

        // The successor's startup holds the endpoint lock.
        let successor_lock = endpoint_lock_within(&endpoint.lock_file, Duration::from_secs(5))
            .await
            .expect("the successor takes the endpoint lock");
        let exiting = tokio::spawn({
            let (endpoint, path) = (endpoint.clone(), path.clone());
            async move { endpoint.unlink_if_ours_locked(&path).await }
        });
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(
            endpoint_identity(&path),
            ours_identity,
            "the exit does not remove the path while the successor holds the lock"
        );
        // The successor replaces the stale socket with its own, still under
        // the lock (both exist at once, so their inode numbers differ).
        let staged = root.path().join("successor.sock");
        let successor = IpcListener::bind(&staged).unwrap();
        std::fs::rename(&staged, &path).unwrap();
        let successor_identity = endpoint_identity(&path);
        assert_ne!(successor_identity, ours_identity);
        drop(successor_lock);

        tokio::time::timeout(Duration::from_secs(10), exiting)
            .await
            .expect("the exit takes the lock once it is free")
            .unwrap();
        assert_eq!(
            endpoint_identity(&path),
            successor_identity,
            "the successor's socket is still at the path"
        );
        drop(successor);

        // Its own socket, with the lock free, the exit does remove.
        let ours = crate::daemon_protocol::bind_endpoint_exclusive(&path).unwrap();
        let endpoint = SupervisedEndpoint::new(&path, Some(&locks));
        drop(ours);
        endpoint.unlink_if_ours_locked(&path).await;
        assert!(!path.exists());
    }

    /// Audit A6: the endpoint lock is the one the path's startup lock file
    /// names; another binder holding it makes the wait run out instead of
    /// binding beside it.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_endpoint_lock_is_exclusive_with_startups() {
        let root = crate::test_temp::tempdir().unwrap();
        let lock_file = crate::daemon::endpoint_lock_path(
            &root.path().join("attach.sock"),
            Some(&root.path().join("locks")),
        );
        let held = endpoint_lock_within(&lock_file, Duration::from_secs(5))
            .await
            .expect("the first binder takes it");
        let second = endpoint_lock_within(&lock_file, Duration::from_millis(300)).await;
        assert_eq!(
            second.err().map(|e| e.kind()),
            Some(io::ErrorKind::TimedOut)
        );
        drop(held);
        assert!(
            endpoint_lock_within(&lock_file, Duration::from_secs(5))
                .await
                .is_ok()
        );
    }

    #[cfg(unix)]
    fn os_error(code: i32) -> io::Error {
        io::Error::from_raw_os_error(code)
    }

    #[cfg(unix)]
    #[test]
    fn running_out_of_descriptors_and_aborted_connections_are_transient() {
        for code in [
            libc::EMFILE,
            libc::ENFILE,
            libc::ENOBUFS,
            libc::ENOMEM,
            libc::EPROTO,
            libc::ECONNABORTED,
            libc::EINTR,
        ] {
            assert!(is_transient_accept_error(&os_error(code)), "{code}");
        }
        for code in [libc::EBADF, libc::EINVAL, libc::ENOTSOCK] {
            assert!(!is_transient_accept_error(&os_error(code)), "{code}");
        }
    }

    #[test]
    fn an_error_about_the_listener_itself_is_not_retried() {
        let mut backoff = AcceptBackoff::default();
        assert_eq!(
            backoff.after_error(&io::Error::other("no pending pipe")),
            None
        );
    }

    #[test]
    fn the_delay_doubles_to_the_cap_and_a_success_starts_over() {
        let mut backoff = AcceptBackoff::default();
        let aborted = io::Error::from(io::ErrorKind::ConnectionAborted);
        let delays: Vec<Duration> = (0..12)
            .map(|_| backoff.after_error(&aborted).expect("transient"))
            .collect();
        assert_eq!(delays[0], ACCEPT_RETRY_FIRST);
        assert_eq!(delays[1], ACCEPT_RETRY_FIRST * 2);
        assert!(delays.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(*delays.last().unwrap(), ACCEPT_RETRY_CAP);
        backoff.after_success();
        assert_eq!(backoff.after_error(&aborted), Some(ACCEPT_RETRY_FIRST));
    }

    /// PRD #164 (finding a): the hook listener retries every accept error,
    /// including one about the listener itself (a Windows pipe instance that
    /// could not be created), with the same doubling, capped delay, so a
    /// failure that persists costs one attempt a second instead of a spin.
    #[test]
    fn the_hook_listener_backs_off_on_every_error_and_never_gives_up() {
        let mut backoff = AcceptBackoff::for_hooks();
        let listener_error = io::Error::other("IPC listener has no pending pipe instance");
        let delays: Vec<Duration> = (0..(HOOK_ACCEPT_STUCK_AFTER + 5))
            .map(|_| backoff.after_any_error(&listener_error))
            .collect();
        assert_eq!(delays[0], ACCEPT_RETRY_FIRST);
        assert_eq!(delays[1], ACCEPT_RETRY_FIRST * 2);
        assert!(delays.windows(2).all(|w| w[0] <= w[1]));
        assert!(delays.iter().all(|d| *d > Duration::ZERO));
        assert_eq!(*delays.last().unwrap(), ACCEPT_RETRY_CAP);
        backoff.after_success();
        assert_eq!(backoff.after_any_error(&listener_error), ACCEPT_RETRY_FIRST);
        // The attach listener still hands that error to its supervisor.
        assert_eq!(AcceptBackoff::default().after_error(&listener_error), None);
    }

    #[test]
    fn a_streak_of_any_length_never_waits_past_the_cap() {
        let mut backoff = AcceptBackoff {
            failures: u32::MAX - 1,
            ..AcceptBackoff::default()
        };
        let aborted = io::Error::from(io::ErrorKind::ConnectionAborted);
        assert_eq!(backoff.after_error(&aborted), Some(ACCEPT_RETRY_CAP));
        assert_eq!(backoff.after_error(&aborted), Some(ACCEPT_RETRY_CAP));
    }
}
