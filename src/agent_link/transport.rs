//! PRD #2662 M2: how the daemon reaches an agent host — the stream under
//! the link. The WebSocket handshake runs above the transport
//! ([`open_link`]), so every transport shares it: the router's TLS tunnel
//! (M2's actor milestone) and the direct one here, which the e2e tier's
//! direct provisioner uses to run a real agent host on the test machine.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use super::frame::MAX_FRAME_BYTES;

/// The stream a transport dials.
pub trait LinkIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> LinkIo for T {}

/// A link's stream, counting the bytes written to it, so a write is judged
/// by its progress ([`super::session::WRITE_LIMIT`]) rather than by how long
/// it takes.
#[derive(Debug)]
pub struct Metered<S> {
    inner: S,
    written: Arc<AtomicU64>,
}

impl<S> Metered<S> {
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            written: Arc::new(AtomicU64::new(0)),
        }
    }

    /// The count of bytes written so far, shared.
    pub fn written(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.written)
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Metered<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Metered<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let polled = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = &polled {
            self.written.fetch_add(*n as u64, Ordering::SeqCst);
        }
        polled
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let polled = Pin::new(&mut self.inner).poll_write_vectored(cx, bufs);
        if let Poll::Ready(Ok(n)) = &polled {
            self.written.fetch_add(*n as u64, Ordering::SeqCst);
        }
        polled
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// A link connection: a WebSocket over a [`Metered`] stream.
pub type LinkSocket<S> = WebSocketStream<Metered<S>>;

/// A boxed future, as a transport's dial returns it.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// How to reach one agent host.
pub trait LinkTransport: Send + Sync + std::fmt::Debug {
    /// Make the host reachable before the first dial: for an agent in
    /// Substrate, create the actor it runs in. Runs once per session, before
    /// the first dial and outside its time limit; an error ends the session
    /// for good, with the error as the pane's last line. By default there is
    /// nothing to prepare.
    fn prepare(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    /// Whether [`Self::prepare`] failed because the cluster has no room for the
    /// host now: the same start can work once there is some.
    fn no_room(&self) -> bool {
        false
    }
    /// Get what the next dial needs that may take longer than the dial's own
    /// short limit — for an agent in Substrate, the router identity
    /// and the CA from the pod's mounted files. Runs before every dial, outside the dial's limit,
    /// and bounds itself; an error is retried like a failed dial. By default
    /// there is nothing to get.
    fn before_dial(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    /// Open a stream to the host's HTTP port.
    fn dial(&self) -> BoxFuture<'_, io::Result<Box<dyn LinkIo>>>;
    /// Asked while a host that was reached before cannot be: how it ended, when
    /// it is certain that it did. `None` while it may still be reached. It
    /// wakes nothing and bounds itself. By default nothing is known of it.
    fn ended(&self) -> BoxFuture<'_, Option<HostEnd>> {
        Box::pin(async { None })
    }
    /// Where it leads, for logs and messages.
    fn describe(&self) -> String;
}

/// PRD #2662 M9i: how an agent's host ended, with everything in it
/// ([`LinkTransport::ended`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostEnd {
    /// It was stopped for using more memory than its limit.
    OutOfMemory,
    /// It ended for another reason: Substrate's own words, framed.
    Crashed(String),
    /// It was deleted.
    Deleted,
}

impl HostEnd {
    /// What a person is told of an agent of `size` whose host ended so, and
    /// that `leads` a team, on its card and as its pane's last line.
    pub fn sentence(&self, size: &crate::substrate::sizes::AgentSize, leads: bool) -> String {
        let ended = match self {
            HostEnd::OutOfMemory => format!("Stopped: it used {}", more_than(size)),
            HostEnd::Crashed(words) => {
                format!("Ended: its sandbox failed. Substrate says: {words}")
            }
            HostEnd::Deleted => "Ended: its sandbox was deleted".to_string(),
        };
        let team = if leads {
            " Have its workers push before you close the team."
        } else {
            ""
        };
        format!("{ended}. What it had not pushed is lost.{team}")
    }
}

/// "more than its 8Gi of memory", for an agent of `size`.
pub fn more_than(size: &crate::substrate::sizes::AgentSize) -> String {
    match &size.memory {
        Some(memory) => format!(
            "more than its {} of memory",
            crate::untrusted_text::visible(&memory.value)
        ),
        None => "more than its memory limit".to_string(),
    }
}

/// PRD #2662 M4: what the daemon last learned of the host's processes,
/// handed to [`Sleeper::suspend`]: the stand-in freezes the agent's group
/// and its host by them, while Substrate's suspend needs neither.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SuspendHint {
    /// The host's own pid, as its last `PROCS_REPLY` named it.
    pub host_pid: Option<u32>,
    /// The running generation's process group, as its last `PROCS_REPLY`
    /// named it.
    pub agent_pgid: Option<i32>,
}

/// PRD #2662 M4: how an agent host is put to sleep and woken. A separate
/// seam from [`LinkTransport`]: the link session calls it only between
/// connections, never while a pump runs, so a suspend, a resume and a dial
/// never overlap for one pane. For an agent in Substrate it is the actor's
/// suspend and resume; in an `e2e` build the direct host has a stand-in.
pub trait Sleeper: Send + Sync + std::fmt::Debug {
    /// Freeze the host, its agent and its log; `Err` with the reason the
    /// host stays awake.
    fn suspend(&self, hint: SuspendHint) -> BoxFuture<'_, Result<(), String>>;
    /// Bring the host back, ready to be dialled; `Err` with the reason it
    /// could not be woken, which the pane shows.
    fn resume(&self) -> BoxFuture<'_, Result<(), String>>;
    /// Asked after [`Self::suspend`] returned an error (Qodo finding 9), and
    /// again while the answer is [`AfterFailedSuspend::Unknown`] (audit
    /// A7-1): whether the host is asleep anyway. An error that is not a
    /// definitive refusal, such as a reply lost to the call's deadline, can
    /// hide a suspend that committed; the link then treats the host as
    /// asleep, keeping a wake asked meanwhile, and wakes it with
    /// [`Self::resume`] rather than dialling it.
    /// [`AfterFailedSuspend::Awake`] by default, for a sleeper whose errors
    /// all leave the host awake.
    fn asleep_after_failed_suspend(&self) -> BoxFuture<'_, AfterFailedSuspend> {
        Box::pin(async { AfterFailedSuspend::Awake })
    }
}

/// PRD #2662 M4: what [`Sleeper::asleep_after_failed_suspend`] learned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterFailedSuspend {
    /// The host is asleep or falling asleep: the suspend committed.
    Asleep,
    /// The host is awake: the suspend did not happen.
    Awake,
    /// The host's state could not be read (audit A7-1). The link does not
    /// dial a host that may be asleep, as a dial can wake it with nobody
    /// asking: it treats it as asleep and asks again later.
    Unknown,
}

/// A plain connection: a loopback TCP port, or a Unix socket.
#[derive(Debug, Clone)]
pub enum DirectTransport {
    Tcp(std::net::SocketAddr),
    #[cfg(unix)]
    Unix(std::path::PathBuf),
}

impl LinkTransport for DirectTransport {
    fn dial(&self) -> BoxFuture<'_, io::Result<Box<dyn LinkIo>>> {
        Box::pin(async move {
            let io: Box<dyn LinkIo> = match self {
                DirectTransport::Tcp(addr) => {
                    let stream = tokio::net::TcpStream::connect(addr).await?;
                    let _ = stream.set_nodelay(true);
                    Box::new(stream)
                }
                #[cfg(unix)]
                DirectTransport::Unix(path) => {
                    Box::new(tokio::net::UnixStream::connect(path).await?)
                }
            };
            Ok(io)
        })
    }

    fn describe(&self) -> String {
        match self {
            DirectTransport::Tcp(addr) => format!("tcp:{addr}"),
            #[cfg(unix)]
            DirectTransport::Unix(path) => format!("unix:{}", path.display()),
        }
    }
}

/// The path the host serves the link on.
pub const LINK_PATH: &str = "/v1/link";

/// The path the host answers readiness on.
pub const READY_PATH: &str = "/readyz";

/// The WebSocket limits both ends use: a message is one frame.
pub fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME_BYTES))
        .max_frame_size(Some(MAX_FRAME_BYTES))
}

/// Upgrade a dialled stream to the link's WebSocket.
pub async fn open_link<S>(io: S) -> io::Result<LinkSocket<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (ws, _response) = tokio_tungstenite::client_async_with_config(
        format!("ws://agent{LINK_PATH}"),
        Metered::new(io),
        Some(ws_config()),
    )
    .await
    .map_err(|e| io::Error::other(format!("the agent link's handshake failed: {e}")))?;
    Ok(ws)
}
