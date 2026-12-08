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
#[derive(Debug, Default)]
pub struct AcceptBackoff {
    failures: u32,
}

impl AcceptBackoff {
    /// How long to wait before accepting again after `e`, or `None` when `e`
    /// is not transient and the loop should end.
    pub fn after_error(&mut self, e: &io::Error) -> Option<Duration> {
        if !is_transient_accept_error(e) {
            return None;
        }
        self.failures = self.failures.saturating_add(1);
        let delay = ACCEPT_RETRY_FIRST
            .saturating_mul(1u32.checked_shl(self.failures - 1).unwrap_or(u32::MAX))
            .min(ACCEPT_RETRY_CAP);
        if self.failures % ACCEPT_FAILURES_PER_LOG == 1 {
            warn!(
                failures = self.failures,
                "attach accept failed: {e}; accepting again in {delay:?}"
            );
        }
        Some(delay)
    }

    /// An accept succeeded: end the streak.
    pub fn after_success(&mut self) {
        if self.failures > 0 {
            info!(
                failures = self.failures,
                "attach accept recovered after failing"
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
/// - [`Self::stop`] ends supervision and resolves once the listener is closed,
///   so a successor's probe of the path never finds this daemon answering.
#[derive(Clone)]
pub struct SupervisedEndpoint {
    bound: Arc<std::sync::Mutex<Option<(u64, u64)>>>,
    lock_file: PathBuf,
    stop: tokio::sync::watch::Sender<bool>,
}

impl SupervisedEndpoint {
    /// The endpoint at `path`, as just bound, with its lock in the root
    /// `lock_override` names (the default root when `None`).
    pub fn new(path: &Path, lock_override: Option<&Path>) -> Self {
        Self {
            bound: Arc::new(std::sync::Mutex::new(endpoint_identity(path))),
            lock_file: crate::daemon::endpoint_lock_path(path, lock_override),
            stop: tokio::sync::watch::channel(false).0,
        }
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
}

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
        // where the listener was bound (startup's `SupervisedEndpoint::new`,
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
        let fresh = tokio::select! {
            fresh = rebind(&path, &state_dir, &endpoint.lock_file) => fresh,
            () = endpoint.stopped() => return,
        };
        match fresh {
            Some(fresh) => {
                endpoint.set_bound(endpoint_identity(&path));
                listener = fresh;
            }
            None => {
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

async fn rebind(path: &Path, state_dir: &Path, lock_file: &Path) -> Option<IpcListener> {
    for delay in REBIND_DELAYS {
        tokio::time::sleep(delay).await;
        match bind_under_spawn_lock(path, state_dir, lock_file).await {
            Ok(listener) => {
                // Not the startup line `Attach protocol listening on`, which the
                // cross-version harness counts to tell one daemon from two.
                warn!("attach listener re-established on {}", path.display());
                return Some(listener);
            }
            Err(e) => warn!("could not listen on {} again: {e}", path.display()),
        }
    }
    error!(
        attempts = REBIND_DELAYS.len(),
        "could not listen on {} again; no client can reach this daemon",
        path.display()
    );
    None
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
/// PRD #1886 audit A6: the endpoint's own lock, `lock_file`, is the one
/// startup bound it under (with the daemon's lock-directory override), so a
/// rebind and another daemon's bind of the path serialise on one lock. Without
/// that lock the rebind never unlinks: it binds only where nothing is at the
/// path, and otherwise fails this attempt, for [`rebind`] to try again.
async fn bind_under_spawn_lock(
    path: &Path,
    state_dir: &Path,
    lock_file: &Path,
) -> io::Result<IpcListener> {
    use crate::platform::lock::LockWaitError;
    let wait = crate::daemon_attach::daemon_start_poll_timeout() + SPAWN_LOCK_EXTRA_WAIT;
    let lock = match crate::platform::fsperm::ensure_owner_only_dir(state_dir) {
        Ok(()) => {
            crate::platform::lock::acquire_spawn_lock_within(&state_dir.join("spawn.lock"), wait)
                .await
                .map_err(|e| match e {
                    LockWaitError::Busy => {
                        io::Error::new(io::ErrorKind::TimedOut, "waited too long")
                    }
                    LockWaitError::Failed(e) => e,
                })
        }
        Err(e) => Err(e),
    };
    if let Err(e) = &lock {
        warn!("binding the attach listener without the spawn lock: {e}");
    }
    // PRD #1886 (design 4.6): the endpoint's own lock, then the same
    // probe-before-unlink rule startup binds with, so a recovery does
    // not replace a live listener of a daemon that shares its lock directory.
    let endpoint_lock = endpoint_lock_within(lock_file, wait).await;
    let bound = bind_holding(path, endpoint_lock.is_ok()).await;
    if let Err(e) = &endpoint_lock {
        warn!(
            "binding the attach listener without its endpoint lock ({e}), so only where nothing is at {}",
            path.display()
        );
    }
    drop(endpoint_lock);
    drop(lock);
    bound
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

/// Bind at `path`: with the endpoint lock `locked`, over a stale inode as
/// startup does ([`crate::daemon_protocol::bind_endpoint_exclusive`]);
/// without it, only where nothing is at the path, unlinking nothing.
async fn bind_holding(path: &Path, locked: bool) -> io::Result<IpcListener> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        if locked {
            crate::daemon_protocol::bind_endpoint_exclusive(&path)
        } else {
            IpcListener::bind(&path)
        }
    })
    .await
    .map_err(io::Error::other)?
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
        assert!(bind_holding(&path, false).await.is_err());
        assert_eq!(endpoint_identity(&path), stale, "nothing was unlinked");
        assert!(std::os::unix::net::UnixStream::connect(&path).is_err());
        let bound = bind_holding(&path, true)
            .await
            .expect("bound over the stale inode");
        assert!(std::os::unix::net::UnixStream::connect(&path).is_ok());
        drop(bound);
        // Where nothing is at the path, an unlocked bind still binds.
        std::fs::remove_file(&path).unwrap();
        assert!(bind_holding(&path, false).await.is_ok());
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

    #[test]
    fn a_streak_of_any_length_never_waits_past_the_cap() {
        let mut backoff = AcceptBackoff {
            failures: u32::MAX - 1,
        };
        let aborted = io::Error::from(io::ErrorKind::ConnectionAborted);
        assert_eq!(backoff.after_error(&aborted), Some(ACCEPT_RETRY_CAP));
        assert_eq!(backoff.after_error(&aborted), Some(ACCEPT_RETRY_CAP));
    }
}
