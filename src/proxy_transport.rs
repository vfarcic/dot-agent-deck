//! The client half of `daemon proxy-stdio` (PRD #2829): the desktop app's
//! transport to a remote deck when either side is Windows.
//!
//! Between two Unix machines the app forwards the daemon's socket with one
//! long-lived `ssh -N -L` ([`crate::remote_tunnel`]) and every connection goes
//! through it. A Windows end has no Unix socket to forward, so there each
//! connection the client opens is a child of its own, `ssh <host>
//! dot-agent-deck daemon proxy-stdio`, whose stdin and stdout carry the attach
//! protocol unchanged ([`crate::daemon_proxy_stdio`] is the far end).
//! [`ProxyConnector`] is what a [`crate::daemon_client::DaemonClient`] holds
//! in place of an address.
//!
//! # One child per connection, and who ends it
//!
//! A supervisor task owns each child from its spawn to its reaping, so no
//! half, no caller and no panic elsewhere can leave one running:
//!
//! - **The write half drops** (a pane closed, a request answered, a watcher
//!   ended). That closes the child's stdin. A Unix far end passes it on as a
//!   half-close and the daemon closes, so ssh exits by itself. A Windows far
//!   end cannot, because a named pipe has no half-close, so a child still
//!   there after [`CLOSE_GRACE`] is ended. The grace is what lets bytes already
//!   written, a detach or the last keystrokes, reach the host.
//! - **The daemon or the network goes away.** ssh exits, by its keepalive when
//!   nothing says so, and the read half reports it.
//! - **The app is exiting.** [`ProxyConnector::close`] ends every child and
//!   waits for them.
//! - **The runtime goes first.** `kill_on_drop` covers what is left.
//!
//! Ending the ssh child ends the relay on the host and nothing else: the
//! daemon sees one client disconnect and keeps its agents. A crash of the app
//! itself closes the pipes, which the far end notices
//! ([`crate::daemon_proxy_stdio::relay`]).
//!
//! # Logins are paced
//!
//! sshd's default `MaxStartups 10:30:100` starts refusing connections at ten
//! that have not logged in yet, and a reconnect with eleven panes would open
//! more than that at once. [`LOGINS_AT_ONCE`] per host keeps the app under it.
//! Nothing is multiplexed, so `MaxSessions`, a limit per connection, is never
//! approached.
//!
//! # Trust
//!
//! The argv is `remote test`'s own ([`crate::remote_tunnel::proxy_command_args`]):
//! the same forced options, so no agent, X11 or GSSAPI credential is
//! forwarded, no port is, and the host key is checked. A Windows client has no
//! generated config to carry those options to a jump host, so there each child
//! is preceded by the same jump-host check `remote test` makes, and refused
//! when it finds one.

use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};

use crate::daemon_client::{RemoteEndpoint, RemoteRoute};
use crate::platform::helper::HelperCommand as _;
use crate::platform::transport::{HalfCloseOnDrop, TransportReadHalf, TransportWriteHalf};
use crate::remote::RemoteDeckBinary;
use crate::remote_test::{EndpointTestState, ProxyFailure, Speaker};
use crate::remote_tunnel::{SshDestination, SshProgram, TunnelError};

/// How many of this process's connections to one host may be logging in at
/// the same time. Well under the ten sshd accepts by default, with room for
/// the user's own terminals and the deck's one-shot commands.
const LOGINS_AT_ONCE: usize = 4;

/// The longest one connection may hold a login slot. A login ends at the
/// first byte back or the child's exit; this bounds one whose caller sends
/// nothing, and matches the `ConnectTimeout` the ssh options set.
const LOGIN_SLOT_MAX: Duration = Duration::from_secs(10);

/// How long a child may outlive its write half.
const CLOSE_GRACE: Duration = Duration::from_secs(2);

/// How long an ssh asked to end may take before it is killed.
#[cfg(unix)]
const TERMINATE_GRACE: Duration = Duration::from_millis(500);

/// How often a child is looked at when no signal announced its exit.
#[cfg(unix)]
const EXIT_POLL: Duration = Duration::from_secs(1);

/// The most of a child's stderr kept. The rest is read and dropped, so a noisy
/// peer cannot block the child on a full pipe.
const STDERR_CAP: usize = 16 * 1024;

/// How long to wait for the rest of stderr once a child has exited, and for a
/// child to exit once its stdout has closed.
const SETTLE: Duration = Duration::from_secs(5);

/// Opens connections to one remote daemon through `daemon proxy-stdio`. Cheap
/// to clone; every clone shares one set of children.
#[derive(Clone)]
pub struct ProxyConnector(Arc<Inner>);

struct Inner {
    ssh: SshProgram,
    destination: SshDestination,
    binary: RemoteDeckBinary,
    command: String,
    /// The deck's name in the deck list, which a remedy names.
    name: String,
    logins: Arc<Semaphore>,
    /// Set once by [`ProxyConnector::close`]; every supervisor watches it.
    closing: watch::Sender<bool>,
    /// How many children are not reaped yet.
    live: watch::Sender<usize>,
    /// The generated config every child of this connector reads, removed when
    /// the last of them has gone.
    #[cfg(unix)]
    config: crate::remote_tunnel::ProbeConfig,
}

impl std::fmt::Debug for ProxyConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyConnector")
            .field("deck", &self.0.destination.describe())
            .field("live", &self.live())
            .finish_non_exhaustive()
    }
}

/// The login slots of the host `destination` reaches, shared by every
/// connector to it in this process: sshd counts connections, not decks.
fn logins_for(destination: &SshDestination) -> Arc<Semaphore> {
    static HOSTS: OnceLock<Mutex<HashMap<String, Arc<Semaphore>>>> = OnceLock::new();
    // Behind a jump host it is the jump host's sshd that sees every login.
    let host = match destination.jump() {
        Some(jump) => format!("jump {jump}"),
        None => format!("{} {}", destination.host(), destination.port()),
    };
    let mut hosts = HOSTS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(
        hosts
            .entry(host)
            .or_insert_with(|| Arc::new(Semaphore::new(LOGINS_AT_ONCE))),
    )
}

impl ProxyConnector {
    /// A connector for `endpoint`, whose route must be
    /// [`RemoteRoute::Proxy`]. Runs nothing yet: the first ssh is the first
    /// [`Self::connect`]. `name` is the deck's name in the deck list.
    pub fn new(
        ssh: SshProgram,
        endpoint: &RemoteEndpoint,
        name: String,
    ) -> Result<Self, TunnelError> {
        Self::with_config(
            ssh,
            endpoint,
            name,
            #[cfg(unix)]
            crate::remote_tunnel::ProbeConfig::create,
        )
    }

    fn with_config(
        ssh: SshProgram,
        endpoint: &RemoteEndpoint,
        name: String,
        #[cfg(unix)] config: impl FnOnce() -> Result<crate::remote_tunnel::ProbeConfig, TunnelError>,
    ) -> Result<Self, TunnelError> {
        let RemoteRoute::Proxy(route) = endpoint.route() else {
            return Err(TunnelError::WrongRoute {
                deck: endpoint.describe(),
                route: "an ssh tunnel",
            });
        };
        let destination = endpoint.destination();
        Ok(Self(Arc::new(Inner {
            ssh,
            logins: logins_for(&destination),
            command: crate::remote_test::proxy_command(
                route.attach.as_ref().map(|attach| attach.as_str()),
                &route.binary,
            ),
            binary: route.binary.clone(),
            destination,
            name,
            closing: watch::Sender::new(false),
            live: watch::Sender::new(0),
            #[cfg(unix)]
            config: config()?,
        })))
    }

    /// How the deck is named in a message: `user@host[:port]`.
    pub fn deck(&self) -> String {
        self.0.destination.describe()
    }

    /// How many ssh children are running or not reaped yet.
    pub fn live(&self) -> usize {
        *self.0.live.borrow()
    }

    /// Whether nothing but this handle uses the connector: no clone, and no
    /// child, each of which holds one.
    pub fn is_unused(&self) -> bool {
        Arc::strong_count(&self.0) == 1
    }

    /// Whether [`Self::close`] was called.
    pub fn is_closed(&self) -> bool {
        *self.0.closing.borrow()
    }

    /// Open one connection: start one `ssh … daemon proxy-stdio` and hand back
    /// its pipes.
    ///
    /// Returns as soon as the child runs, before it has logged in. A
    /// connection that never reaches a daemon therefore fails on the first
    /// read, with an error that says why in the words `remote test` uses.
    pub async fn connect(&self) -> io::Result<(TransportReadHalf, TransportWriteHalf)> {
        let inner = &self.0;
        let login = Arc::clone(&inner.logins)
            .acquire_owned()
            .await
            .map_err(io::Error::other)?;
        let args = inner.args().await?;
        if self.is_closed() {
            return Err(inner.closed());
        }
        let mut command = tokio::process::Command::new(inner.ssh.path());
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Its own group, so ending it reaches a `ProxyCommand` or jump-hop
        // helper too, and a Ctrl-C in the terminal the app was started from
        // does not.
        #[cfg(unix)]
        command.process_group(0);
        command.as_helper();
        let mut child = command.spawn().map_err(|source| {
            io::Error::new(
                source.kind(),
                TunnelError::Spawn {
                    program: inner.ssh.path().to_string_lossy().into_owned(),
                    source,
                },
            )
        })?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(io::Error::other("the ssh child has no piped stdio"));
        };

        let answered = Arc::new(AtomicBool::new(false));
        let (first_byte, on_first_byte) = oneshot::channel();
        let (writer, on_writer_dropped) = oneshot::channel();
        let (ended, on_ended) = oneshot::channel();
        inner.live.send_modify(|live| *live += 1);
        tokio::spawn(
            Supervisor {
                inner: Arc::clone(inner),
                child,
                stderr,
                login: Some(login),
                on_first_byte,
                on_writer_dropped,
                ended,
            }
            .run(),
        );
        let read = ProxyRead {
            stdout,
            answered: Arc::clone(&answered),
            first_byte: Some(first_byte),
            verdict: Some(Box::pin(verdict(Arc::clone(inner), on_ended))),
            ended: false,
        };
        let write = ProxyWrite {
            stdin,
            answered,
            _dropped: writer,
        };
        Ok((TransportReadHalf::new(read), TransportWriteHalf::new(write)))
    }

    /// End every child this connector started and refuse new ones: the app is
    /// exiting. Waits until each is reaped, for at most `within`. No daemon is
    /// asked anything.
    pub async fn close(&self, within: Duration) {
        self.0.closing.send_replace(true);
        let mut live = self.0.live.subscribe();
        let _ = tokio::time::timeout(within, live.wait_for(|live| *live == 0)).await;
        // The exiting app drops nothing, and `closing` keeps any further ssh
        // from starting.
        #[cfg(unix)]
        self.0.config.remove();
    }
}

impl Inner {
    /// The argv for one child.
    #[cfg(unix)]
    async fn args(&self) -> io::Result<Vec<String>> {
        Ok(crate::remote_tunnel::proxy_command_args(
            &self.destination,
            self.config.path(),
            &self.command,
        ))
    }

    /// The argv for one child, or why it may not run: the jump-host check
    /// `remote test` makes before each of its own (PRD #164 SEC-1). The
    /// keepalive is added here because the options that check covers are for
    /// one short probe; on Unix the generated options already carry it.
    #[cfg(not(unix))]
    async fn args(&self) -> io::Result<Vec<String>> {
        let ssh = self.ssh.clone();
        let destination = self.destination.clone();
        let command = self.command.clone();
        let checked = tokio::task::spawn_blocking(move || {
            crate::remote_test::checked_exec_args(ssh.path(), &destination, &command)
        })
        .await
        .map_err(io::Error::other)?;
        let mut args: Vec<String> = ["ServerAliveInterval=15", "ServerAliveCountMax=3"]
            .into_iter()
            .flat_map(|option| ["-o".to_string(), option.to_string()])
            .collect();
        args.extend(checked.map_err(|refusal| {
            io::Error::other(self.error_text(&ProxyFailure {
                state: EndpointTestState::TransportFailed,
                remedy: None,
                detail: Some(refusal),
            }))
        })?);
        Ok(args)
    }

    fn closed(&self) -> io::Error {
        io::Error::new(
            io::ErrorKind::ConnectionAborted,
            format!(
                "the connection to {} was closed",
                self.destination.describe()
            ),
        )
    }

    /// What a child that brought nothing back means, as the error its reader
    /// gets. The kind is `ConnectionRefused` exactly when the host was reached
    /// and no daemon answered there, so a caller can tell a stopped daemon
    /// from an unreachable one.
    fn failure(&self, ended: &Ended) -> io::Error {
        if ended.closed {
            return self.closed();
        }
        let failure = crate::remote_test::proxy_failure(
            &self.name,
            &self.destination,
            &self.binary,
            ended.status,
            &ended.stderr,
            None,
        );
        let kind = if failure.state == EndpointTestState::DeckNotAnswering {
            io::ErrorKind::ConnectionRefused
        } else {
            io::ErrorKind::Other
        };
        io::Error::new(kind, self.error_text(&failure))
    }

    /// One paragraph: what happened, what to run, and the technical reason.
    fn error_text(&self, failure: &ProxyFailure) -> String {
        let mut text = crate::remote_test::proxied_message(
            failure.state,
            &self.destination.describe(),
            None,
            Speaker::App,
        );
        if let Some(remedy) = &failure.remedy {
            text.push_str(&format!(" Run: {remedy}"));
        }
        if let Some(detail) = &failure.detail {
            text.push_str(&format!(" ({detail})"));
        }
        text
    }
}

/// How a child ended.
struct Ended {
    /// `None` when it was killed or a signal ended it.
    status: Option<i32>,
    stderr: String,
    /// [`ProxyConnector::close`] ended it.
    closed: bool,
}

/// The error for a connection whose stdout closed without a byte.
async fn verdict(inner: Arc<Inner>, on_ended: oneshot::Receiver<Ended>) -> io::Error {
    match tokio::time::timeout(SETTLE, on_ended).await {
        Ok(Ok(ended)) => inner.failure(&ended),
        _ => io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!(
                "ssh to {} closed the connection and did not say why",
                inner.destination.describe()
            ),
        ),
    }
}

/// Owns one child until it is reaped.
struct Supervisor {
    inner: Arc<Inner>,
    child: Child,
    stderr: ChildStderr,
    login: Option<OwnedSemaphorePermit>,
    on_first_byte: oneshot::Receiver<()>,
    /// Resolves when the write half drops; nothing is ever sent.
    on_writer_dropped: oneshot::Receiver<()>,
    ended: oneshot::Sender<Ended>,
}

/// Takes one child off the live count however its supervisor ends.
struct Live<'a>(&'a watch::Sender<usize>);

impl Drop for Live<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|live| *live = live.saturating_sub(1));
    }
}

impl Supervisor {
    async fn run(self) {
        let Self {
            inner,
            mut child,
            stderr,
            mut login,
            mut on_first_byte,
            mut on_writer_dropped,
            ended,
        } = self;
        let _live = Live(&inner.live);
        // Held to the end, when it stops what ssh started.
        #[cfg(windows)]
        let tree = crate::platform::proc::ProbeJob::adopt_pid(child.id(), "ssh to a deck");
        let mut stderr = Captured::new(stderr);
        let mut closing = inner.closing.subscribe();
        let login_over = tokio::time::sleep(LOGIN_SLOT_MAX);
        tokio::pin!(login_over);
        let mut deadline: Option<tokio::time::Instant> = None;
        let mut closed = false;
        let by_itself = loop {
            tokio::select! {
                () = exited(&mut child) => break true,
                () = stderr.read_to_end(), if !stderr.ended => {}
                // An error is the reader dropping unread, which ends no login.
                first = &mut on_first_byte, if login.is_some() && !on_first_byte.is_terminated() => {
                    if first.is_ok() {
                        login = None;
                    }
                }
                () = &mut login_over, if login.is_some() => login = None,
                _ = &mut on_writer_dropped, if deadline.is_none() => {
                    deadline = Some(tokio::time::Instant::now() + CLOSE_GRACE);
                }
                () = until(deadline), if deadline.is_some() => break false,
                () = asked_to_close(&mut closing) => {
                    closed = true;
                    break false;
                }
            }
        };
        if by_itself {
            // A helper ssh started may still hold its stderr open.
            let _ = tokio::time::timeout(SETTLE / 10, stderr.read_to_end()).await;
        } else {
            #[cfg(unix)]
            {
                signal_group(&child, libc::SIGTERM);
                let _ = tokio::time::timeout(TERMINATE_GRACE, exited(&mut child)).await;
            }
        }
        // Whatever ssh started ends with it, and closes its end of stderr. Only
        // then is ssh reaped, which gives up the id that names its group.
        #[cfg(unix)]
        signal_group(&child, libc::SIGKILL);
        #[cfg(windows)]
        drop(tree);
        #[cfg(not(unix))]
        let _ = child.start_kill();
        let status = child.wait().await.ok().and_then(|status| status.code());
        drop(login);
        let _ = ended.send(Ended {
            status: status.filter(|_| by_itself),
            stderr: stderr.text(),
            closed,
        });
    }
}

/// Resolves once `child` has exited. On Unix it is left unreaped, so that its id
/// still names its process group and no other.
#[cfg(unix)]
async fn exited(child: &mut Child) {
    use tokio::signal::unix::{SignalKind, signal};
    // Listening before the first look, so that no exit falls between.
    let mut child_ended = signal(SignalKind::child()).ok();
    while let Some(pid) = child.id() {
        // An error says that something else reaped it.
        if crate::remote::exited_unreaped(pid).unwrap_or(true) {
            return;
        }
        tokio::select! {
            Some(()) = async {
                match child_ended.as_mut() {
                    Some(ended) => ended.recv().await,
                    None => None,
                }
            } => {}
            // For a process whose signal handler another library replaced.
            () = tokio::time::sleep(EXIT_POLL) => {}
        }
    }
}

#[cfg(not(unix))]
async fn exited(child: &mut Child) {
    let _ = child.wait().await;
}

async fn asked_to_close(closing: &mut watch::Receiver<bool>) {
    let _ = closing.wait_for(|closing| *closing).await;
}

async fn until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// Send `signal` to the process group `child` leads. Nothing is sent once
/// `child` has been reaped, by this process or by anything else in it.
#[cfg(unix)]
fn signal_group(child: &Child, signal: i32) {
    let Some(pid) = child.id() else { return };
    if crate::remote::exited_unreaped(pid).is_err() {
        return;
    }
    if let Ok(group) = i32::try_from(pid) {
        // SAFETY: `killpg(2)` touches no memory. `child` leads the group this
        // module created for it and is running or an unreaped zombie, so the id
        // cannot name another.
        unsafe { libc::killpg(group, signal) };
    }
}

/// The first [`STDERR_CAP`] bytes of a child's stderr.
struct Captured {
    stderr: ChildStderr,
    kept: Vec<u8>,
    /// Every process that held the other end has closed it.
    ended: bool,
}

impl Captured {
    fn new(stderr: ChildStderr) -> Self {
        Self {
            stderr,
            kept: Vec::new(),
            ended: false,
        }
    }

    /// Read until the end. What was read is kept when this is dropped earlier.
    async fn read_to_end(&mut self) {
        let mut chunk = [0u8; 4096];
        while !self.ended {
            match self.stderr.read(&mut chunk).await {
                Ok(0) | Err(_) => self.ended = true,
                Ok(n) => {
                    let room = STDERR_CAP.saturating_sub(self.kept.len());
                    self.kept.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
        }
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.kept).into_owned()
    }
}

/// The child's stdout. Closing without a byte is an error that says why; after
/// a byte it is the ordinary end of a connection.
struct ProxyRead {
    stdout: ChildStdout,
    answered: Arc<AtomicBool>,
    first_byte: Option<oneshot::Sender<()>>,
    verdict: Option<Pin<Box<dyn Future<Output = io::Error> + Send>>>,
    /// stdout has closed and [`Self::verdict`] is being waited for.
    ended: bool,
}

impl AsyncRead for ProxyRead {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !this.ended {
            if buf.remaining() == 0 {
                return Poll::Ready(Ok(()));
            }
            let before = buf.filled().len();
            let read = ready!(Pin::new(&mut this.stdout).poll_read(cx, buf));
            if buf.filled().len() > before {
                this.answered.store(true, Ordering::Release);
                if let Some(first_byte) = this.first_byte.take() {
                    let _ = first_byte.send(());
                }
                return Poll::Ready(read);
            }
            if this.answered.load(Ordering::Acquire) {
                return Poll::Ready(read);
            }
            this.ended = true;
        }
        let Some(verdict) = this.verdict.as_mut() else {
            return Poll::Ready(Ok(()));
        };
        let error = ready!(verdict.as_mut().poll(cx));
        this.verdict = None;
        Poll::Ready(Err(error))
    }
}

/// The child's stdin.
struct ProxyWrite {
    stdin: ChildStdin,
    answered: Arc<AtomicBool>,
    /// Dropped with this half, which is what tells the supervisor.
    _dropped: oneshot::Sender<()>,
}

impl ProxyWrite {
    /// A write to a child that ended before anything came back is reported as
    /// done: the read half knows why it ended, and "broken pipe" would hide
    /// that from a caller that writes first.
    fn settle<T>(&self, written: Poll<io::Result<T>>, done: T) -> Poll<io::Result<T>> {
        match written {
            Poll::Ready(Err(_)) if !self.answered.load(Ordering::Acquire) => Poll::Ready(Ok(done)),
            other => other,
        }
    }
}

impl AsyncWrite for ProxyWrite {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let written = Pin::new(&mut this.stdin).poll_write(cx, buf);
        this.settle(written, buf.len())
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let flushed = Pin::new(&mut this.stdin).poll_flush(cx);
        this.settle(flushed, ())
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let shut = Pin::new(&mut this.stdin).poll_shutdown(cx);
        this.settle(shut, ())
    }
}

/// Dropping this half ends the connection at the daemon, whatever the far
/// host's platform, which is what the marker asks. Not because it closes the
/// child's stdin, which on a Windows host the daemon never sees, but because
/// the supervisor then ends the child within [`CLOSE_GRACE`], and with it the
/// relay that holds the daemon's connection. A bare `ChildStdin` promises
/// neither and has no `impl`.
impl HalfCloseOnDrop for ProxyWrite {}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::remote_tunnel::Hostname;
    use std::path::Path;
    use std::time::Instant;
    use tokio::io::AsyncWriteExt;

    /// A `sh` script standing in for ssh, written by another process so that
    /// no descriptor of this one is open on it when it is run.
    fn ssh(dir: &Path, script: &str) -> SshProgram {
        let path = dir.join("ssh");
        let written = std::process::Command::new("/bin/sh")
            .args(["-c", "printf '%s' \"$1\" > \"$0\" && chmod 700 \"$0\""])
            .arg(&path)
            .arg(format!("#!/bin/sh\n{script}\n"))
            .status()
            .unwrap();
        assert!(written.success());
        SshProgram::at(path).unwrap()
    }

    fn windows_deck(host: &str) -> RemoteEndpoint {
        RemoteEndpoint::with_route(
            Hostname::parse(host).unwrap(),
            RemoteRoute::Proxy(crate::daemon_client::ProxyRoute {
                attach: None,
                binary: RemoteDeckBinary::WindowsDefault,
            }),
        )
    }

    fn connector(dir: &Path, host: &str, script: &str) -> ProxyConnector {
        to_deck(dir, ssh(dir, script), host)
    }

    fn to_deck(dir: &Path, ssh: SshProgram, host: &str) -> ProxyConnector {
        ProxyConnector::with_config(ssh, &windows_deck(host), "win".to_string(), || {
            crate::remote_tunnel::ProbeConfig::create_in(dir)
        })
        .unwrap()
    }

    async fn all_reaped(connector: &ProxyConnector, within: Duration) -> bool {
        let mut live = connector.0.live.subscribe();
        tokio::time::timeout(within, live.wait_for(|live| *live == 0))
            .await
            .is_ok()
    }

    /// The error a connection that brings nothing back ends with.
    async fn refusal(connector: &ProxyConnector) -> io::Error {
        let (mut rd, mut wr) = connector.connect().await.unwrap();
        // Written first, as every request is: a child that is already gone
        // must not hide its reason behind a broken pipe.
        tokio::time::sleep(Duration::from_millis(200)).await;
        wr.write_all(b"request").await.unwrap();
        rd.read_u8().await.expect_err("nothing came back")
    }

    /// The bytes pass both ways, and a child whose far end never closes, as a
    /// Windows host's does not, is ended soon after the write half drops,
    /// while the read half is still held.
    #[tokio::test]
    async fn dropping_the_write_half_ends_a_child_that_ignores_it() {
        let dir = crate::test_temp::tempdir().unwrap();
        let deck = connector(
            dir.path(),
            "echo.invalid",
            "head -c 4; exec 0<&-; exec sleep 60",
        );
        let (mut rd, mut wr) = deck.connect().await.unwrap();
        wr.write_all(b"ping").await.unwrap();
        let mut back = [0u8; 4];
        rd.read_exact(&mut back).await.unwrap();
        assert_eq!(&back, b"ping");
        assert_eq!(deck.live(), 1);

        let dropped = Instant::now();
        drop(wr);
        assert!(all_reaped(&deck, Duration::from_secs(20)).await);
        assert!(dropped.elapsed() >= CLOSE_GRACE, "the grace was not given");
        assert_eq!(rd.read(&mut back).await.unwrap(), 0, "an ordinary end");
    }

    /// Bytes written right before the write half drops still reach the host.
    #[tokio::test]
    async fn the_last_bytes_written_are_delivered() {
        let dir = crate::test_temp::tempdir().unwrap();
        let got = dir.path().join("got");
        let deck = connector(
            dir.path(),
            "last.invalid",
            &format!("sleep 0.3; cat > '{}'", got.display()),
        );
        let (rd, mut wr) = deck.connect().await.unwrap();
        wr.write_all(b"detach").await.unwrap();
        drop((rd, wr));
        assert!(all_reaped(&deck, Duration::from_secs(20)).await);
        assert_eq!(std::fs::read(got).unwrap(), b"detach");
    }

    /// Closing the connector, as the app does on its way out, ends every
    /// child, the helper a child started included, and refuses new ones.
    #[tokio::test]
    async fn closing_ends_every_child_and_its_helpers() {
        let dir = crate::test_temp::tempdir().unwrap();
        let pids = dir.path().join("pids");
        let deck = connector(
            dir.path(),
            "close.invalid",
            &format!("sleep 60 & echo $! >> '{}'; printf x; wait", pids.display()),
        );
        let mut held = Vec::new();
        for _ in 0..3 {
            let (mut rd, wr) = deck.connect().await.unwrap();
            rd.read_u8().await.unwrap();
            held.push((rd, wr));
        }
        assert_eq!(deck.live(), 3);
        deck.close(Duration::from_secs(20)).await;
        assert_eq!(deck.live(), 0);
        for pid in std::fs::read_to_string(pids).unwrap().lines() {
            assert!(ended(pid).await, "the helper {pid} outlived the app");
        }
        let error = deck.connect().await.expect_err("the app is exiting");
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
        // `deck` is still held, as everything is by a process that exits.
        assert!(
            !deck.0.config.path().exists(),
            "the generated ssh config outlived the app (PRD #2829)"
        );
    }

    /// Scenario: ssh reports why it failed and exits while a helper it started
    /// keeps its stderr open. The reason still reaches the reader, the helper is
    /// ended, and nothing of this process holds the other end of that stderr.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_helper_that_outlives_ssh_is_ended_and_its_stderr_let_go() {
        let dir = crate::test_temp::tempdir().unwrap();
        let pids = dir.path().join("pids");
        let deck = connector(
            dir.path(),
            "helper.invalid",
            &format!(
                "(trap '' TERM HUP; exec sleep 60) >&- <&- & echo $! >> '{}'\n\
                 echo 'Permission denied (publickey).' >&2; exit 255",
                pids.display()
            ),
        );
        let before = open_pipes();
        let error = refusal(&deck).await;
        assert!(
            error.to_string().contains("Permission denied"),
            "the reason is lost: {error}"
        );
        assert!(all_reaped(&deck, Duration::from_secs(20)).await);
        let pid = std::fs::read_to_string(pids).unwrap();
        assert!(ended(pid.trim()).await, "the helper {pid} still runs");
        assert_eq!(
            open_pipes(),
            before,
            "a pipe of the connection is left open"
        );
    }

    /// Scenario: the same with a helper in a session of its own, which the deck
    /// does not end. The connection is over all the same, and its stderr is let go.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_helper_that_left_the_group_holds_nothing_up() {
        let dir = crate::test_temp::tempdir().unwrap();
        let deck = connector(
            dir.path(),
            "session.invalid",
            "setsid sleep 5 >&- <&- & sleep 0.2; echo 'Permission denied (publickey).' >&2; exit 255",
        );
        let before = open_pipes();
        let error = refusal(&deck).await;
        assert!(error.to_string().contains("Permission denied"), "{error}");
        assert!(all_reaped(&deck, Duration::from_secs(4)).await);
        assert_eq!(
            open_pipes(),
            before,
            "a pipe of the connection is left open"
        );
    }

    /// Whether the process `pid`, which has been sent its signal, ends. The kernel
    /// does that in its own time, a moment later on a busy machine.
    async fn ended(pid: &str) -> bool {
        let gone = async {
            loop {
                let state =
                    std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
                if state.is_empty() || state.contains(") Z ") {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), gone)
            .await
            .is_ok()
    }

    /// How many pipes this process has open.
    #[cfg(target_os = "linux")]
    fn open_pipes() -> usize {
        std::fs::read_dir("/proc/self/fd")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|fd| std::fs::read_link(fd.path()).ok())
            .filter(|target| target.to_string_lossy().starts_with("pipe:"))
            .count()
    }

    /// A connection that never reached a daemon says why on its first read, in
    /// `remote test`'s words, and only "nothing listens there" reads as a
    /// refused connection.
    #[tokio::test]
    async fn a_connection_that_reached_no_daemon_says_why() {
        let dir = crate::test_temp::tempdir().unwrap();
        for (case, script, kind, says) in [
            (
                "old",
                "echo \"error: unrecognized subcommand 'proxy-stdio'\" >&2; exit 2",
                io::ErrorKind::Other,
                &["dot-agent-deck remote upgrade win"][..],
            ),
            (
                "stopped",
                "echo 'daemon proxy-stdio: no daemon is listening' >&2; exit 3",
                io::ErrorKind::ConnectionRefused,
                &["nothing is listening"][..],
            ),
            (
                "absent",
                "echo 'The system cannot find the path specified.' >&2; exit 1",
                io::ErrorKind::Other,
                &["Scoop", "remote add"][..],
            ),
            (
                "unreachable",
                "echo 'ssh: connect to host x port 22: Connection refused' >&2; exit 255",
                io::ErrorKind::Other,
                &["ssh could not reach"][..],
            ),
        ] {
            let deck = connector(dir.path(), &format!("{case}.invalid"), script);
            let error = refusal(&deck).await;
            assert_eq!(error.kind(), kind, "{case}: {error}");
            for word in says {
                assert!(error.to_string().contains(word), "{case}: {error}");
            }
            assert!(all_reaped(&deck, Duration::from_secs(20)).await);
        }
    }

    /// No more than [`LOGINS_AT_ONCE`] children of one host are logging in at
    /// once, over every connector to it; the first byte back frees a slot, so
    /// connections that are up never hold the next one back. Another host has
    /// slots of its own.
    #[tokio::test]
    async fn logins_to_one_host_are_paced() {
        let dir = crate::test_temp::tempdir().unwrap();
        let script = "head -c 1; exec sleep 60";
        let one = connector(dir.path(), "paced.invalid", script);
        let same_host = to_deck(dir.path(), one.0.ssh.clone(), "paced.invalid");
        let mut held = Vec::new();
        for _ in 0..LOGINS_AT_ONCE {
            held.push(one.connect().await.unwrap());
        }
        let waiting = tokio::time::timeout(Duration::from_millis(300), same_host.connect()).await;
        assert!(waiting.is_err(), "a fifth login started beside four");
        let other = connector(dir.path(), "elsewhere.invalid", script);
        tokio::time::timeout(Duration::from_secs(5), other.connect())
            .await
            .expect("another host is not held back")
            .unwrap();

        // One login finishes, and the next may start.
        held[0].1.write_all(b"x").await.unwrap();
        held[0].0.read_u8().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), same_host.connect())
            .await
            .expect("a finished login frees its slot")
            .unwrap();
        for deck in [&one, &same_host, &other] {
            deck.close(Duration::from_secs(20)).await;
        }
    }

    /// The argv is `remote test`'s: nothing is forwarded, no option is
    /// loosened, and a tunnelled deck is not reached this way.
    #[tokio::test]
    async fn the_argv_is_the_proxy_probes_and_forwards_nothing() {
        let dir = crate::test_temp::tempdir().unwrap();
        let deck = connector(dir.path(), "argv.invalid", "exit 0");
        let args = deck.0.args().await.unwrap();
        for option in crate::remote_tunnel::PROXY_PROBE_OPTIONS {
            assert!(args.iter().any(|arg| arg == option), "{option}: {args:?}");
        }
        assert!(
            args.iter()
                .any(|arg| arg.starts_with("ServerAliveInterval="))
        );
        for refused in ["-L", "-R", "-D", "-A", "-N"] {
            assert!(!args.iter().any(|arg| arg == refused), "{args:?}");
        }
        assert_eq!(
            args.last().map(String::as_str),
            Some(r#""%USERPROFILE%\scoop\shims\dot-agent-deck.exe" daemon proxy-stdio"#)
        );

        let tunnelled = RemoteEndpoint::new(
            Hostname::parse("unix.invalid").unwrap(),
            crate::remote_tunnel::RemoteSocketPath::parse("/run/attach.sock").unwrap(),
        );
        ProxyConnector::new(deck.0.ssh.clone(), &tunnelled, "unix".to_string())
            .expect_err("a tunnelled deck has no proxy route");
    }
}
