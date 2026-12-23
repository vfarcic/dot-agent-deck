//! Windows IPC backend: native named pipes (PRD #42 M2; secured in #163 M4).
//!
//! Mirrors the Unix backend's public surface ([`IpcListener`], [`IpcStream`],
//! [`IpcClient`], [`IpcReadHalf`], [`IpcWriteHalf`]) so the daemon / attach
//! protocol / sync clients compile unchanged. Named pipes run in **byte mode**
//! ([`PipeMode::Byte`]) so the existing length-prefixed / newline framing is
//! transport-agnostic.
//!
//! Connection model. Unlike a Unix socket — where `accept()` yields a ready
//! stream — a named-pipe server pre-creates an instance and `connect().await`s
//! a client onto it. [`IpcListener::bind`] creates the first instance (with
//! `first_pipe_instance(true)`, which is the singleton-daemon guard: a second
//! daemon's `bind` fails because the name is taken). [`IpcListener::accept`]
//! awaits a client on the pending instance, then *immediately* creates the next
//! instance so there is always one pending — replicating the always-listening
//! invariant a Unix `accept` loop has for free. Named pipes have no on-disk
//! inode, so there is no stale-socket probe/remove/rebind here (see
//! [`super::LOCAL_ENDPOINT_PRESENCE`], which is
//! [`EndpointPresence::NoFilesystemName`](super::EndpointPresence::NoFilesystemName)
//! here and is what short-circuits that dance in the callers).
//!
//! ## Security (PRD #163 M4 — the release [BLOCKER])
//!
//! #42 shipped this backend with the *default* pipe security descriptor (whose
//! DACL grants `Everyone` read access) and no client-side trust check. Combined
//! with the predictable per-user pipe name that is a pipe-squat: a foreign local
//! user could read agent terminal output and hook payloads, or impersonate the
//! daemon and capture forwarded keystrokes. Both halves are closed here:
//!
//! - **Server.** *Every* pipe instance — the first one from [`IpcListener::bind`]
//!   and every replacement created in [`IpcListener::accept`] — is created with
//!   [`crate::platform::fsperm::pipe_security_descriptor`]: owner = the current
//!   user, protected DACL granting the current user and nobody else. Missing the
//!   accept-path instances would have left every connection after the first one
//!   wide open, so the listener carries what it needs to rebuild the descriptor
//!   per instance.
//! - **Client.** Both entry points — [`IpcStream::connect`] (ui/attach, async)
//!   and [`IpcClient::connect`] (the sync hook + TUI request paths) — verify the
//!   pipe server's owner SID against ours *before returning a usable object*, so
//!   no caller can write a byte first. The hook client matters as much as the
//!   attach client: it is not daemon-gated, so on Windows it will happily connect
//!   to whatever holds the predictable per-user pipe name.
//!
//! Everything fails closed: an unreadable SID, an unbuildable descriptor, or an
//! unverifiable server is an error, never a fallback to the permissive default.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::pin::Pin;
use std::ptr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, PipeMode, ServerOptions,
};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_HANDLE_EOF, ERROR_IO_PENDING, ERROR_PIPE_BUSY,
    GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, ReadFile, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT, WriteFile,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
};
use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, ResetEvent};

use crate::platform::fsperm::{pipe_security_descriptor, verify_object_owner_is_current_user};

mod duplex;

pub use duplex::Duplex;

/// Owned read half of an [`IpcStream`] — [`tokio::io::ReadHalf`] over the
/// stream, identical in shape to the Unix backend's alias.
pub type IpcReadHalf = tokio::io::ReadHalf<IpcStream>;
/// Owned write half of an [`IpcStream`] — see [`IpcReadHalf`].
pub type IpcWriteHalf = tokio::io::WriteHalf<IpcStream>;

/// PRD #741 M3: the named-pipe write half may be boxed into a
/// [`TransportWriteHalf`](crate::platform::transport::TransportWriteHalf).
///
/// This is answer (2) on [`HalfCloseOnDrop`], and it is why that trait's bar is
/// "the strongest primitive the transport has" rather than "`SHUT_WR`". A named
/// pipe has no per-half half-close at all — see [`IpcStream::into_split`] — so
/// both halves keep the pipe alive and the peer observes EOF once both drop.
/// The attach protocol already runs on that, unchanged by this milestone; the
/// `impl` asserts nothing stronger than what Windows had before it.
///
/// Note this is the same `tokio::io::WriteHalf` the Unix backend deliberately
/// does **not** implement the trait for. The difference is not the wrapper, it
/// is what is underneath: on Unix it discards a half-close the socket really
/// has, here there is none to discard.
///
/// [`HalfCloseOnDrop`]: crate::platform::transport::HalfCloseOnDrop
impl crate::platform::transport::HalfCloseOnDrop for IpcWriteHalf {}

/// PRD #1666 part 3 (Q35-15 fix, R-U2-01): the Unix backend's peer-close
/// wait. A named pipe offers no readiness for the peer's close that doesn't
/// read, so this never resolves; a caller that also watches its connection's
/// writer learns of a broken pipe from the writer's failure instead.
pub async fn peer_closed(_rd: &IpcReadHalf) {
    std::future::pending().await
}

/// Total budget for the `ERROR_PIPE_BUSY` connect retry. The busy error is the
/// named-pipe analogue of a momentarily-unaccepted socket: all server
/// instances are connected and the next one hasn't been created yet. We retry
/// briefly rather than fail the first connect that races the server's
/// instance-recreation.
const CONNECT_RETRY_BUDGET: Duration = Duration::from_secs(2);
const CONNECT_RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// Default read/write deadline for the **synchronous** [`IpcClient`], applied at
/// connect time (PRD #163 M4, "sync IPC client timeouts").
///
/// Unix has no such default and does not need one: `IpcClient::shutdown_write`
/// there is a real `shutdown(SHUT_WR)`, so a request/response caller can always
/// drive its peer to EOF and every blocking read terminates. A named pipe has no
/// half-close, so an unbounded read against a wedged — or merely older,
/// non-answering — daemon would hang the caller forever. Callers that care state
/// their own budget (`ui::send_daemon_request_blocking` sets 5s explicitly, the
/// same value); this is the floor that keeps the ones that don't from wedging.
const SYNC_CLIENT_DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// Async bidirectional IPC stream. Windows backend: either the client end
/// ([`NamedPipeClient`], from [`IpcStream::connect`]) or the server end
/// ([`NamedPipeServer`], from [`IpcListener::accept`]). `AsyncRead`/`AsyncWrite`
/// and `AsRawHandle` delegate to whichever end this is.
#[derive(Debug)]
pub enum IpcStream {
    Client(NamedPipeClient),
    Server(NamedPipeServer),
}

impl IpcStream {
    /// Connect to a daemon endpoint (`\\.\pipe\…`). Retries briefly on
    /// `ERROR_PIPE_BUSY`; any other error (notably `ERROR_FILE_NOT_FOUND`,
    /// surfaced as `io::ErrorKind::NotFound` — "no daemon") propagates so the
    /// daemon-stop path can fold it into "no daemon running".
    ///
    /// **PRD #163 M4:** before the stream is handed back, the pipe server's owner
    /// SID is checked against ours. A foreign-owned pipe at our endpoint name is
    /// refused with [`io::ErrorKind::PermissionDenied`] and the handle dropped, so
    /// no caller can write attach frames — or read a forged reply — from a
    /// squatted pipe.
    ///
    /// The impersonation half of that hardening is stated **explicitly** via
    /// [`SECURITY_IDENTIFICATION`]`| `[`SECURITY_SQOS_PRESENT`] (PRD #163 auditor
    /// low item): a pipe server can impersonate a client that connects at
    /// `SECURITY_IMPERSONATION` or above, and the window before the owner-SID check
    /// is exactly when a squatting server would try. `tokio`'s `ClientOptions`
    /// happens to default to the same pair, but relying on a library's internal
    /// default for a security property is how such properties get lost in a
    /// dependency bump — so it is spelled out here, matching the sync
    /// [`IpcClient::connect`] flags one-for-one.
    pub async fn connect(endpoint: &Path) -> io::Result<Self> {
        let name = endpoint.as_os_str();
        let retry_budget = CONNECT_RETRY_BUDGET;
        let mut waited = Duration::ZERO;
        loop {
            match ClientOptions::new()
                .security_qos_flags(SECURITY_IDENTIFICATION | SECURITY_SQOS_PRESENT)
                .open(name)
            {
                Ok(client) => {
                    verify_server_owner(client.as_raw_handle(), endpoint)?;
                    return Ok(Self::Client(client));
                }
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    if waited >= retry_budget {
                        return Err(e);
                    }
                    tokio::time::sleep(CONNECT_RETRY_INTERVAL).await;
                    waited += CONNECT_RETRY_INTERVAL;
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Split into owned read/write halves via [`tokio::io::split`]. A named
    /// pipe has no per-half half-close primitive (the Unix `shutdown(SHUT_WR)`
    /// the Unix backend gets from `UnixStream::into_split` has no analogue
    /// here), so both halves keep the pipe alive until *both* drop, at which
    /// point the peer observes EOF.
    pub fn into_split(self) -> (IpcReadHalf, IpcWriteHalf) {
        tokio::io::split(self)
    }
}

impl AsyncRead for IpcStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            IpcStream::Client(c) => Pin::new(c).poll_read(cx, buf),
            IpcStream::Server(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for IpcStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            IpcStream::Client(c) => Pin::new(c).poll_write(cx, buf),
            IpcStream::Server(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            IpcStream::Client(c) => Pin::new(c).poll_flush(cx),
            IpcStream::Server(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            IpcStream::Client(c) => Pin::new(c).poll_shutdown(cx),
            IpcStream::Server(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

impl AsRawHandle for IpcStream {
    fn as_raw_handle(&self) -> RawHandle {
        match self {
            IpcStream::Client(c) => c.as_raw_handle(),
            IpcStream::Server(s) => s.as_raw_handle(),
        }
    }
}

/// Async IPC listener. Windows backend: holds the pipe name plus the single
/// pre-created pending server instance.
pub struct IpcListener {
    name: std::ffi::OsString,
    pending: Mutex<Option<NamedPipeServer>>,
    /// Test seam: how many of the next replacement instances fail to be created.
    #[cfg(test)]
    fail_next_creates: AtomicU32,
}

impl IpcListener {
    /// Create the first instance of the daemon's named pipe, with an explicit
    /// owner-only security descriptor (PRD #163 M4).
    ///
    /// `first_pipe_instance(true)` is the singleton-daemon guard: if the name is
    /// already taken — by our own second daemon *or* by a foreign user who got
    /// there first — creation fails with `ERROR_ACCESS_DENIED`, which is mapped to
    /// [`io::ErrorKind::AddrInUse`] so callers see the same "refusing to clobber a
    /// live endpoint" shape the Unix probe produces. Failing to bind is the
    /// fail-closed outcome in the squat case: we never serve on a name we do not
    /// own.
    ///
    /// This replaces #42's `Unsupported` hard-fail, which existed only because the
    /// listener would otherwise have been created with the default
    /// (`Everyone`-readable) descriptor and no client-side verification. Both
    /// preconditions the PRD attached to lifting that gate now hold.
    pub fn bind(endpoint: &Path) -> io::Result<Self> {
        let name = endpoint.as_os_str().to_os_string();
        let first = create_secured_instance(&name, true)?;
        Ok(Self {
            name,
            pending: Mutex::new(Some(first)),
            #[cfg(test)]
            fail_next_creates: AtomicU32::new(0),
        })
    }

    /// Await a client on the pending instance, then immediately create the next
    /// instance so one is always listening. Returns the now-connected server
    /// end as an [`IpcStream`].
    ///
    /// The replacement instance is created through the same
    /// [`create_secured_instance`] the bind used, so it carries the identical
    /// owner-only descriptor. Each pipe instance has its own security descriptor,
    /// so creating replacements with the default one would have re-opened the
    /// [BLOCKER] for every connection after the first.
    ///
    /// Single-sequential-caller assumption: unlike the Unix
    /// [`tokio::net::UnixListener::accept`] (which takes `&self` and is safe to
    /// poll from several tasks at once), this `accept` `take()`s the one pending
    /// pipe instance out of the `Mutex` before awaiting — so a *second*
    /// concurrent `accept` would find `None` and error. The daemon's serve loop
    /// calls `accept` sequentially (one accept, spawn handler, loop), so this
    /// holds; do not call it from multiple tasks concurrently.
    ///
    /// **A missing pending instance is created again here (PRD #164, finding
    /// a).** When creating the replacement fails, or `connect` fails and takes
    /// its instance with it, the slot is left empty; every later accept used
    /// to fail on it at once, and the hook loop, which nothing rebinds, spun
    /// on that error. Now the next accept creates the instance first, through
    /// the same [`create_secured_instance`], and returns that creation's error
    /// if it fails again, so its caller's backoff paces the retries. A client
    /// that did connect is served even when its replacement could not be
    /// created: the failure is logged and the next accept retries it.
    pub async fn accept(&self) -> io::Result<IpcStream> {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        let server = match pending {
            Some(server) => server,
            None => self.create_replacement()?,
        };

        server.connect().await?;

        // Keep one instance pending so there is no window where a client sees
        // ERROR_FILE_NOT_FOUND between connections.
        match self.create_replacement() {
            Ok(next) => *self.pending.lock().unwrap_or_else(|p| p.into_inner()) = Some(next),
            Err(err) => tracing::warn!(
                "could not create the next instance of the pipe {}: {err}; \
                 the next accept creates it",
                self.name.to_string_lossy()
            ),
        }

        Ok(IpcStream::Server(server))
    }

    /// A further (non-first) instance of this listener's pipe, with the same
    /// owner-only descriptor as the first.
    fn create_replacement(&self) -> io::Result<NamedPipeServer> {
        #[cfg(test)]
        if self
            .fail_next_creates
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(io::Error::other("injected pipe-instance creation failure"));
        }
        create_secured_instance(&self.name, false)
    }
}

/// Create one byte-mode pipe instance carrying the current-user-only security
/// descriptor. `first` selects `FILE_FLAG_FIRST_PIPE_INSTANCE` (bind only).
///
/// The descriptor is rebuilt per instance rather than cached on the listener: a
/// `PSECURITY_DESCRIPTOR` is a raw pointer and therefore not `Send`, while the
/// listener is held across `await` points in the daemon's serve loop. Rebuilding
/// costs one SDDL parse per accepted connection and keeps the listener trivially
/// `Send`.
fn create_secured_instance(name: &std::ffi::OsStr, first: bool) -> io::Result<NamedPipeServer> {
    let descriptor = pipe_security_descriptor()?;
    let mut attrs = descriptor.security_attributes();

    let mut options = ServerOptions::new();
    options.pipe_mode(PipeMode::Byte).first_pipe_instance(first);

    // SAFETY: `attrs` is a fully initialized `SECURITY_ATTRIBUTES` whose
    // `lpSecurityDescriptor` points at `descriptor`, still in scope for the whole
    // call. `CreateNamedPipeW` copies the descriptor into the new object and
    // retains neither pointer.
    let created = unsafe {
        options
            .create_with_security_attributes_raw(name, (&raw mut attrs).cast::<std::ffi::c_void>())
    };
    drop(descriptor);
    #[cfg(test)]
    if created.is_ok() {
        *instances_created().entry(name.to_owned()).or_default() += 1;
    }

    created.map_err(|err| {
        if first && err.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
            io::Error::new(
                io::ErrorKind::AddrInUse,
                format!(
                    "the named pipe {} already exists — another daemon (or another user) holds \
                     it; refusing to clobber it",
                    name.to_string_lossy()
                ),
            )
        } else {
            err
        }
    })
}

/// Test seam: how many instances of each pipe [`create_secured_instance`] has
/// created in this process, so a test can tell that a listener has put the
/// next one in place.
#[cfg(test)]
fn instances_created()
-> std::sync::MutexGuard<'static, std::collections::BTreeMap<std::ffi::OsString, u32>> {
    static CREATED: Mutex<std::collections::BTreeMap<std::ffi::OsString, u32>> =
        Mutex::new(std::collections::BTreeMap::new());
    CREATED.lock().unwrap_or_else(|p| p.into_inner())
}

/// `err`, from opening the pipe at `endpoint` as a client, in words for the
/// user. Windows refuses with "Access is denied" alone, for a pipe of another
/// account and for one of an elevated deck of ours (`own_sddl` in
/// `platform/fsperm/windows.rs`), and does not say which; so this names what
/// the user can do about each. Any other error is returned as it is.
pub fn explain_refusal(err: io::Error, endpoint: &Path) -> io::Error {
    if err.raw_os_error() != Some(ERROR_ACCESS_DENIED as i32) {
        return err;
    }
    let elevated = crate::platform::fsperm::runs_elevated().unwrap_or(false);
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        refusal_message(endpoint, elevated),
    )
}

/// [`explain_refusal`]'s words, for a program that is `elevated` or not.
fn refusal_message(endpoint: &Path, elevated: bool) -> String {
    let pipe = endpoint.display();
    if elevated {
        format!(
            "Windows refused access to the deck at {pipe}: it belongs to another user. Start \
             this program as the user the deck runs as"
        )
    } else {
        format!(
            "Windows refused access to the deck at {pipe}: it runs as administrator, or belongs \
             to another user. If it is yours, either start this program as administrator too, or \
             stop the deck from an administrator terminal with `dot-agent-deck daemon stop` and \
             start it again without administrator rights"
        )
    }
}

/// A pipe at `endpoint` that is there and refuses every client.
#[cfg(test)]
pub(crate) fn pipe_nobody_may_open(endpoint: &Path) -> io::Result<NamedPipeServer> {
    let descriptor = crate::platform::fsperm::security_descriptor_from_sddl("D:P(D;;GA;;;WD)")?;
    let mut attrs = descriptor.security_attributes();
    // SAFETY: as in `create_secured_instance`: `attrs` points at `descriptor`,
    // which outlives the call, and neither is retained.
    unsafe {
        ServerOptions::new()
            .pipe_mode(PipeMode::Byte)
            .first_pipe_instance(true)
            .create_with_security_attributes_raw(
                endpoint,
                (&raw mut attrs).cast::<std::ffi::c_void>(),
            )
    }
}

/// Run the client-side owner-SID check on a freshly-opened pipe handle, turning a
/// failure into a `PermissionDenied` error that names the endpoint.
fn verify_server_owner(handle: RawHandle, endpoint: &Path) -> io::Result<()> {
    verify_object_owner_is_current_user(handle as HANDLE).map_err(|reason| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "refusing to talk to the named pipe {}: {reason}",
                endpoint.display()
            ),
        )
    })
}

/// Blocking single-shot IPC client for the sync hook/ui paths.
///
/// Windows backend: the pipe is opened with `FILE_FLAG_OVERLAPPED` and each read
/// and write is an overlapped operation reaped through `GetOverlappedResultEx`
/// with a millisecond deadline. That is what gives the synchronous TUI request
/// path (`ui::send_daemon_request_blocking`) the read/write deadline Unix gets
/// from `SO_RCVTIMEO`/`SO_SNDTIMEO`; a plain `std::fs::File` on a pipe honours no
/// timeout at all, so a wedged daemon used to hang the TUI key path outright
/// (PRD #163 M4).
pub struct IpcClient {
    /// The pipe, opened overlapped. `OwnedHandle` gives RAII close plus `Send` +
    /// `Sync`, matching the Unix backend's `UnixStream`.
    handle: OwnedHandle,
    /// Manual-reset event the OVERLAPPED waits on. One per client, reused (and
    /// reset) per operation — the client is strictly one-operation-at-a-time.
    event: OwnedHandle,
    /// Current deadline in milliseconds, or [`INFINITE`]. Atomic because
    /// `set_timeouts` takes `&self` (the Unix signature).
    timeout_ms: AtomicU32,
}

impl IpcClient {
    /// Connect synchronously by opening the pipe for read+write. Retries
    /// briefly on `ERROR_PIPE_BUSY` (mirrors the async client).
    ///
    /// **PRD #163 M4:** the server's owner SID is verified before this returns, so
    /// the hook client — which is *not* daemon-gated and would otherwise write
    /// hook payloads into, and accept replies from, whatever holds the predictable
    /// per-user pipe name — cannot talk to a foreign-squatted pipe.
    /// `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` additionally denies a
    /// hostile server the ability to impersonate us in the window before the
    /// check — stated explicitly on the async side too
    /// ([`IpcStream::connect`]) rather than inherited from a `tokio` default.
    pub fn connect(endpoint: &Path) -> io::Result<Self> {
        Self::connect_within(endpoint, CONNECT_RETRY_BUDGET)
    }

    /// Connect bounded by `timeout` — the Windows half of issue #435's
    /// `connect_timeout` seam, so the two synchronous callers can state one
    /// deadline that actually covers the connect step on both platforms.
    ///
    /// Windows was never able to hang here: a named-pipe connect either
    /// succeeds, fails outright, or reports `ERROR_PIPE_BUSY` (all instances
    /// taken, the next not yet created — the analogue of a momentarily-full
    /// Unix accept queue), and that last case has always been bounded by
    /// [`CONNECT_RETRY_BUDGET`]. What it could not do is honour a budget
    /// *shorter* than that: the 250 ms hint path in
    /// `ui::send_daemon_request_blocking_with_timeout` would still spend two
    /// seconds retrying. Taking the smaller of the two therefore tightens this
    /// path and can never loosen it.
    pub fn connect_timeout(endpoint: &Path, timeout: Duration) -> io::Result<Self> {
        Self::connect_within(endpoint, timeout.min(CONNECT_RETRY_BUDGET))
    }

    fn connect_within(endpoint: &Path, retry_budget: Duration) -> io::Result<Self> {
        let wide = wide_nul(endpoint.as_os_str());
        let mut waited = Duration::ZERO;
        let raw = loop {
            // SAFETY: `wide` is a NUL-terminated UTF-16 pipe name that outlives
            // the call; the null security-attributes and template-file arguments
            // are the documented "defaults" form. The returned handle is owned by
            // us and closed exactly once, by `OwnedHandle`.
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    ptr::null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
                break handle;
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && waited < retry_budget {
                std::thread::sleep(CONNECT_RETRY_INTERVAL.min(retry_budget - waited));
                waited += CONNECT_RETRY_INTERVAL;
                continue;
            }
            return Err(err);
        };
        // SAFETY: `raw` is a valid, non-null, exclusively-owned handle from the
        // successful `CreateFileW` above and is not used again after this point.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw as RawHandle) };

        verify_server_owner(handle.as_raw_handle(), endpoint)?;

        Ok(Self {
            handle,
            event: create_manual_reset_event()?,
            timeout_ms: AtomicU32::new(duration_to_ms(SYNC_CLIENT_DEFAULT_TIMEOUT)),
        })
    }

    /// Read+write deadline, the Windows counterpart of the Unix
    /// `SO_RCVTIMEO`/`SO_SNDTIMEO` pair. Applies to every subsequent operation on
    /// this client; a timed-out read or write reports
    /// [`io::ErrorKind::TimedOut`] (Unix reports `WouldBlock` for the same
    /// condition — callers treat either as "the daemon did not answer").
    pub fn set_timeouts(&self, timeout: std::time::Duration) -> io::Result<()> {
        self.timeout_ms
            .store(duration_to_ms(timeout), Ordering::Relaxed);
        Ok(())
    }

    /// Issue #2075: let reads block for as long as they take, for a hold that
    /// has no deadline. A named pipe client keeps one deadline for reads and
    /// writes alike, so this lifts both.
    pub fn clear_read_timeout(&self) -> io::Result<()> {
        self.timeout_ms.store(INFINITE, Ordering::Relaxed);
        Ok(())
    }

    /// Half-close the write side (Unix `shutdown(Shutdown::Write)`). A named pipe
    /// has no half-close primitive, so this stays a no-op.
    ///
    /// Nothing depends on it any more: `hook::request_from_socket` used to read to
    /// EOF, which on Windows would have deadlocked (the daemon keeps its side open
    /// reading further lines, and we can never send it an EOF while we still want
    /// its reply), so PRD #163 M4 changed it to read exactly the one reply *line*
    /// the daemon writes. That is EOF-independent, identical in result on Unix,
    /// and the reason this can remain honest about doing nothing.
    pub fn shutdown_write(&self) -> io::Result<()> {
        Ok(())
    }

    /// This connection as a stream read on one thread while another writes
    /// it (PRD #2828), with no deadline set.
    pub fn into_duplex(self) -> io::Result<Duplex> {
        Duplex::from_handle(self.handle)
    }

    fn raw(&self) -> HANDLE {
        self.handle.as_raw_handle() as HANDLE
    }

    /// A zeroed `OVERLAPPED` bound to this client's (freshly reset) event.
    fn fresh_overlapped(&self) -> io::Result<OVERLAPPED> {
        let event = self.event.as_raw_handle() as HANDLE;
        // SAFETY: `event` is this client's live manual-reset event handle.
        if unsafe { ResetEvent(event) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `OVERLAPPED` is a plain C struct (its only non-scalar member is
        // a union of integers/pointer), for which all-zero is the documented
        // "fresh operation" initial state.
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = event;
        Ok(overlapped)
    }

    /// Wait for `overlapped` to complete, bounded by the current deadline, and
    /// return the transferred byte count.
    ///
    /// On timeout the operation is cancelled **and then reaped with a blocking
    /// `GetOverlappedResult`** before returning. That second wait is not optional:
    /// `CancelIoEx` only *requests* cancellation, and until the operation actually
    /// completes the kernel may still write into the `OVERLAPPED` and into the
    /// caller's buffer — both of which are about to go out of scope.
    ///
    /// A cancelled operation that had already moved bytes before the cancel took
    /// effect is reported as `Ok(n)`, not folded into the timeout error (PR #1232
    /// review, issue #434). A `WriteFile` larger than the pipe's kernel buffer can
    /// still be pending when our deadline fires, and `CancelIoEx` does not undo
    /// what the kernel already accepted — the post-cancel `GetOverlappedResult`
    /// byte count can be nonzero. The version of this function that threw that
    /// count away violated `Write::write`'s own contract ("if this returns an
    /// error, no bytes were written"), which is exactly the gap
    /// [`SocketReply::Unreachable`](crate::hook::SocketReply::Unreachable) exists
    /// to close: that variant tells a caller a request is safe to retry because
    /// **provably** nothing left this process, and a discarded nonzero count here
    /// reopened precisely that misclassification on Windows, on the transport
    /// [`crate::hook`]'s write classifier depends on. `Ok(n)` for `n > 0` costs
    /// nothing at either call site: a short write is what a `Write::write` caller
    /// already has to expect and retry, and a short read is ordinary for
    /// `Read::read`. Only a cancellation that moved zero bytes — the common case
    /// — still reports `TimedOut`; before this fix every cancellation did,
    /// whatever its count. `GetOverlappedResult`'s own return value is not
    /// consulted: on failure it leaves `discarded` at zero, which lands in that
    /// same `TimedOut` arm.
    fn wait_overlapped(&self, overlapped: &mut OVERLAPPED) -> io::Result<u32> {
        let handle = self.raw();
        let mut transferred: u32 = 0;
        let timeout = self.timeout_ms.load(Ordering::Relaxed);
        // SAFETY: `handle` is our live pipe handle and `overlapped` describes an
        // operation we started on it whose buffer is still borrowed by the caller.
        // Returns immediately if the operation already completed synchronously.
        if unsafe { GetOverlappedResultEx(handle, overlapped, &mut transferred, timeout, 0) } != 0 {
            return Ok(transferred);
        }

        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(WAIT_TIMEOUT as i32) {
            return Err(err);
        }

        // SAFETY: same handle/operation as above; cancelling is safe at any point
        // and only affects I/O this thread issued for this `OVERLAPPED`.
        unsafe { CancelIoEx(handle, overlapped) };
        let mut discarded: u32 = 0;
        // SAFETY: `bWait = TRUE` blocks until the cancelled operation has really
        // finished, after which the kernel is done with `overlapped` and with the
        // caller's buffer. The byte count decides the return below — it is no
        // longer thrown away (issue #434 review).
        unsafe { GetOverlappedResult(handle, overlapped, &mut discarded, 1) };
        classify_cancelled_transfer(discarded, timeout)
    }
}

/// The decision [`IpcClient::wait_overlapped`] makes once a cancelled overlapped
/// operation has been reaped: a nonzero `transferred` is a short read/write, not
/// a failure, because bytes the kernel already accepted cannot be recalled by
/// `CancelIoEx`. Pulled out as a pure function so the branch that fixes issue
/// #434's Windows corner (PR #1232 review) is unit-testable without an OVERLAPPED
/// I/O to drive — `wait_overlapped` itself needs a live pipe handle and cannot
/// run outside a Windows process.
fn classify_cancelled_transfer(transferred: u32, timeout_ms: u32) -> io::Result<u32> {
    if transferred > 0 {
        return Ok(transferred);
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!("named-pipe I/O timed out after {timeout_ms}ms"),
    ))
}

impl std::io::Read for IpcClient {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let handle = self.raw();
        let mut overlapped = self.fresh_overlapped()?;
        let len = buf.len().min(u32::MAX as usize) as u32;
        // SAFETY: `handle` is our live pipe handle; `buf` is valid for `len`
        // writable bytes and stays borrowed for the whole function; `overlapped`
        // is a fresh operation bound to our event. Every path below reaps the
        // operation before returning, so the kernel never touches `buf` or
        // `overlapped` after this function ends. The null byte-count pointer is
        // required for overlapped reads.
        let started = unsafe {
            ReadFile(
                handle,
                buf.as_mut_ptr(),
                len,
                ptr::null_mut(),
                &mut overlapped,
            )
        };
        if started == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return eof_or_err(err);
            }
        }
        match self.wait_overlapped(&mut overlapped) {
            Ok(n) => Ok(n as usize),
            Err(err) => eof_or_err(err),
        }
    }
}

impl std::io::Write for IpcClient {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let handle = self.raw();
        let mut overlapped = self.fresh_overlapped()?;
        let len = buf.len().min(u32::MAX as usize) as u32;
        // SAFETY: as in `read`, with `buf` read-only. The operation is always
        // reaped before returning, so the kernel is finished with `buf` and
        // `overlapped` by then.
        let started =
            unsafe { WriteFile(handle, buf.as_ptr(), len, ptr::null_mut(), &mut overlapped) };
        if started == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(err);
            }
        }
        self.wait_overlapped(&mut overlapped).map(|n| n as usize)
    }

    /// No-op: an overlapped `WriteFile` that has been reaped is already in the
    /// pipe's kernel buffer, and there is no user-space buffering to push. The
    /// obvious candidate, `FlushFileBuffers`, is *not* the right call here — on a
    /// named pipe it blocks until the peer has drained everything written, which
    /// would turn `flush()` into an unbounded wait on the daemon's read loop.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// EOF mapping shared by the read paths: a broken pipe (the peer closed) is the
/// named-pipe spelling of a zero-length read, not an error. The sync callers
/// (`hook`, `ui`) rely on this to see a clean end of stream.
fn eof_or_err(err: io::Error) -> io::Result<usize> {
    match err.raw_os_error().map(|code| code as u32) {
        Some(ERROR_BROKEN_PIPE) | Some(ERROR_HANDLE_EOF) => Ok(0),
        _ => Err(err),
    }
}

/// Create the manual-reset, initially-unsignalled event used by the overlapped
/// operations. Manual reset (not auto) so `GetOverlappedResult`'s second wait on
/// the cancellation path still sees the completion.
fn create_manual_reset_event() -> io::Result<OwnedHandle> {
    // SAFETY: null attributes/name are the documented "unnamed, default security"
    // form; the two BOOLs are `bManualReset = TRUE`, `bInitialState = FALSE`.
    let handle = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `handle` is a valid, exclusively-owned event handle, closed exactly
    // once by the returned `OwnedHandle`.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) })
}

/// NUL-terminated UTF-16 copy of an `OsStr`, for the `…W` Win32 entry points.
fn wide_nul(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Milliseconds for the Win32 wait APIs. Saturates at `INFINITE - 1` so an
/// absurdly long caller-supplied timeout can never be mistaken for "wait forever",
/// and rounds a sub-millisecond timeout up to 1ms so it stays a deadline rather
/// than becoming a non-blocking poll.
fn duration_to_ms(timeout: Duration) -> u32 {
    let ms = timeout.as_millis();
    if ms == 0 {
        return 1;
    }
    u32::try_from(ms).unwrap_or(INFINITE - 1).min(INFINITE - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pipe name no other test or daemon uses.
    fn unique_pipe() -> std::path::PathBuf {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        std::path::PathBuf::from(format!(
            r"\\.\pipe\dot-agent-deck-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ))
    }

    /// Accept one client on `listener`, connecting it from another task.
    async fn accept_one(listener: &IpcListener, endpoint: &Path) -> io::Result<IpcStream> {
        let endpoint = endpoint.to_path_buf();
        let client = tokio::spawn(async move { IpcStream::connect(&endpoint).await });
        let accepted = listener.accept().await;
        let client = client.await.expect("the client task ran");
        if accepted.is_ok() {
            client.expect("the client connected");
        }
        accepted
    }

    /// PRD #164 (finding a): a replacement instance that cannot be created no
    /// longer leaves the listener failing every later accept. The client that
    /// connected is still served, and the next accept creates the instance.
    #[tokio::test]
    async fn a_failed_replacement_instance_is_created_again_on_the_next_accept() {
        let endpoint = unique_pipe();
        let listener = IpcListener::bind(&endpoint).expect("bind");
        listener.fail_next_creates.store(1, Ordering::SeqCst);

        accept_one(&listener, &endpoint)
            .await
            .expect("the connected client is served although its replacement failed");
        assert!(
            listener.pending.lock().unwrap().is_none(),
            "the failed replacement left no pending instance"
        );
        accept_one(&listener, &endpoint)
            .await
            .expect("the next accept creates the missing instance and serves a client");
        assert!(listener.pending.lock().unwrap().is_some());
    }

    /// PRD #164 (finding a): while the instance still cannot be created, an
    /// accept fails at once with that creation's error, for the caller's
    /// backoff to pace, and succeeds once creating it works again.
    #[tokio::test]
    async fn an_accept_reports_a_creation_that_fails_again_and_recovers_after() {
        let endpoint = unique_pipe();
        let listener = IpcListener::bind(&endpoint).expect("bind");
        listener.fail_next_creates.store(1, Ordering::SeqCst);
        accept_one(&listener, &endpoint)
            .await
            .expect("first accept");

        listener.fail_next_creates.store(2, Ordering::SeqCst);
        for _ in 0..2 {
            let err = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await
                .expect("a failed creation fails the accept at once")
                .err()
                .expect("no instance, no accept");
            assert!(err.to_string().contains("injected"), "{err}");
        }
        accept_one(&listener, &endpoint)
            .await
            .expect("creating the instance works again, so does accepting");
    }

    /// Millisecond conversion is pure data; the interesting cases are the two
    /// ends, where getting it wrong turns a deadline into "wait forever" (the
    /// exact hang this milestone removes) or into a non-blocking poll.
    #[test]
    fn timeout_conversion_never_degenerates_to_infinite_or_zero() {
        assert_eq!(duration_to_ms(Duration::from_secs(5)), 5_000);
        assert_eq!(duration_to_ms(Duration::from_micros(1)), 1);
        assert_eq!(duration_to_ms(Duration::ZERO), 1);
        assert_ne!(
            duration_to_ms(Duration::from_secs(u64::MAX / 1000)),
            INFINITE
        );
        assert!(duration_to_ms(Duration::from_secs(u64::MAX / 1000)) < INFINITE);
    }

    /// Issue #434's Windows corner (PR #1232 review): a cancelled overlapped
    /// operation that had already moved bytes must be reported as a short
    /// read/write, not folded into `TimedOut` — the fold is what let a partially
    /// delivered write come back as [`SocketReply::Unreachable`]
    /// (`crate::hook::SocketReply::Unreachable`), telling a caller a resend was
    /// safe when the daemon may already hold an actionable prefix of the line.
    #[test]
    fn classify_cancelled_transfer_reports_a_nonzero_count_as_a_short_operation_not_a_timeout() {
        let ok = classify_cancelled_transfer(7, 300).expect("nonzero transfer is not an error");
        assert_eq!(ok, 7);
    }

    /// The one case that still means "nothing to salvage": the cancel reaped the
    /// operation before it moved a single byte, so there is nothing a caller
    /// could treat as a short read/write.
    #[test]
    fn classify_cancelled_transfer_reports_zero_as_timed_out() {
        let err = classify_cancelled_transfer(0, 300).expect_err("zero transfer is a real timeout");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(err.to_string().contains("300ms"));
    }

    /// Access rights `CreateFileW` is asked for one at a time below: reading
    /// or writing the pipe, and reading or changing who may open it.
    const ACCESS_RIGHTS: [(&str, u32); 4] = [
        ("read", GENERIC_READ),
        ("write", GENERIC_WRITE),
        ("read its permissions", 0x0002_0000),   // READ_CONTROL
        ("change its permissions", 0x0004_0000), // WRITE_DAC
    ];

    /// Open `pipe` for `access` alone, with none of the deck's own checks.
    fn open_raw(pipe: &Path, access: u32) -> io::Result<std::fs::File> {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().access_mode(access).open(pipe)
    }

    /// Create one more server instance of `pipe`, as the deck creates its own
    /// but with the caller's default permissions. Needs a tokio runtime.
    fn create_instance(pipe: &Path, first: bool) -> io::Result<NamedPipeServer> {
        ServerOptions::new()
            .pipe_mode(PipeMode::Byte)
            .first_pipe_instance(first)
            .create(pipe)
    }

    /// Create `pipe` open to everyone, owned by `owner`, which must be the
    /// calling thread's account. Named, as the deck names it: an elevated
    /// administrator's pipe otherwise belongs to the Administrators group.
    fn create_open_to_everyone(pipe: &Path, owner: &str) -> io::Result<NamedPipeServer> {
        let descriptor = crate::platform::fsperm::security_descriptor_from_sddl(&format!(
            "O:{owner}D:(A;;GA;;;WD)"
        ))?;
        let mut attrs = descriptor.security_attributes();
        // SAFETY: as in `create_secured_instance`: `attrs` points at
        // `descriptor`, which outlives the call, and neither is retained.
        unsafe {
            ServerOptions::new()
                .pipe_mode(PipeMode::Byte)
                .first_pipe_instance(true)
                .create_with_security_attributes_raw(
                    pipe,
                    (&raw mut attrs).cast::<std::ffi::c_void>(),
                )
        }
    }

    /// PRD #2828: an ordinary program is told that the deck may run as
    /// administrator and how to stop it; one that runs as administrator is
    /// not sent to an administrator terminal.
    #[test]
    fn a_refused_program_is_told_what_to_do() {
        let pipe = Path::new(r"\\.\pipe\some-deck");
        let ordinary = refusal_message(pipe, false);
        for part in [
            "it runs as administrator",
            "from an administrator terminal with `dot-agent-deck daemon stop`",
        ] {
            assert!(ordinary.contains(part), "{ordinary}");
        }
        let elevated = refusal_message(pipe, true);
        assert!(!elevated.contains("administrator"), "{elevated}");
        assert!(elevated.contains("another user"), "{elevated}");
    }

    fn assert_access_denied<T>(what: &str, result: io::Result<T>) {
        let Err(err) = result else {
            panic!("{what}: was allowed");
        };
        eprintln!("{what}: {err}");
        assert_eq!(
            err.raw_os_error(),
            Some(ERROR_ACCESS_DENIED as i32),
            "{what}: {err}"
        );
    }

    /// Wait, as whoever calls, until `pipe` exists: until opening it fails with
    /// anything but "no such pipe", or succeeds.
    fn wait_until_served(pipe: &Path, daemon: &tokio::task::JoinHandle<()>) {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while let Err(err) = open_raw(pipe, GENERIC_READ)
            && err.raw_os_error()
                == Some(windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND as i32)
        {
            assert!(!daemon.is_finished(), "the daemon stopped");
            assert!(
                std::time::Instant::now() < deadline,
                "nothing serves {}",
                pipe.display()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// How many instances of `pipe` the deck has created in this process.
    fn created(pipe: &Path) -> u32 {
        instances_created()
            .get(pipe.as_os_str())
            .copied()
            .unwrap_or_default()
    }

    /// PRD #164: with the daemon running, its user opens each of its three
    /// pipes and an ordinary second account is refused on every one: by the
    /// deck's own client, for reading, writing and permissions taken alone,
    /// and as another server of the same pipe. Both the instance the daemon
    /// created first and the one that replaces it after a client are tried:
    /// the second round starts once the daemon has created that replacement,
    /// by when the first instance is the client's and no longer listening.
    #[test]
    fn another_user_cannot_open_a_running_daemons_pipes_second_account() {
        let Some(other) = crate::platform::second_account::SecondAccount::create() else {
            return;
        };
        // Read, and cached, before anything runs as the other account.
        let ours = crate::platform::paths::current_user_sid().expect("our SID");
        let theirs = other.sid();
        assert_ne!(ours, theirs);

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let _runtime = runtime.enter();
        let handle = runtime.handle().clone();

        // The second account can open a pipe that lets it, with the same calls.
        let control = unique_pipe();
        for access in ACCESS_RIGHTS.iter().take(3) {
            let server = create_open_to_everyone(&control, &ours).expect("a pipe open to everyone");
            other
                .run(|| open_raw(&control, access.1))
                .unwrap_or_else(|err| panic!("the control, {}: {err}", access.0));
            drop(server);
        }
        let server = create_open_to_everyone(&control, &ours).expect("a pipe open to everyone");
        other
            .run(|| IpcClient::connect(&control).map(drop))
            .expect("the control, with the deck's client");
        drop(server);

        let dir = crate::test_temp::tempdir().expect("tempdir");
        let hook = unique_pipe();
        let attach = unique_pipe();
        let agent = runtime
            .block_on(crate::control_plane::resolve_agent_endpoint(&attach))
            .expect("the agents' pipe");
        // A pipe nobody serves is a different error, which the checks below
        // therefore cannot mistake for a refusal.
        let missing = other.run(|| open_raw(&hook, GENERIC_READ)).unwrap_err();
        assert_eq!(
            missing.raw_os_error(),
            Some(windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND as i32)
        );

        // What `dot-agent-deck daemon serve` runs, on pipes of this test's own.
        let state =
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let daemon = crate::daemon::Daemon::with_attach(state, attach.clone())
            .with_idle_shutdown(None)
            .with_lock_dir_override(Some(dir.path().join("locks")))
            .with_state_dir_override(Some(dir.path().join("state")));
        let serving = {
            let hook = hook.clone();
            runtime.spawn(async move {
                if let Err(err) = crate::daemon::run_daemon_with(&hook, daemon).await {
                    eprintln!("the daemon stopped: {err}");
                }
            })
        };

        for (name, pipe) in [("hook", &hook), ("attach", &attach), ("agent", &agent)] {
            // The second account waits for the pipe, so the instance it is
            // refused on is the one the daemon created at startup.
            other.run(|| wait_until_served(pipe, &serving));
            for (instance, number) in [("first", 1), ("replacement", 2)] {
                assert_eq!(created(pipe), number, "{name} pipe, {instance} instance");
                let what = |action: &str| {
                    format!("second account, {name} pipe, {instance} instance, {action}")
                };
                assert_access_denied(
                    &what("the deck's client"),
                    other.run(|| IpcClient::connect(pipe).map(drop)),
                );
                for (action, access) in ACCESS_RIGHTS {
                    assert_access_denied(&what(action), other.run(|| open_raw(pipe, access)));
                }
                assert_access_denied(
                    &what("serve it too"),
                    other.run(|| {
                        let _runtime = handle.enter();
                        create_instance(pipe, false).map(drop)
                    }),
                );
                assert_eq!(
                    created(pipe),
                    number,
                    "{name} pipe: the {instance} instance was still the one listening"
                );
                // The daemon's own user opens it, which makes the daemon
                // replace the instance.
                IpcClient::connect(pipe).unwrap_or_else(|err| {
                    panic!("the daemon's own user, {name} pipe, {instance} instance: {err}")
                });
                eprintln!("the daemon's own user, {name} pipe, {instance} instance: opened");
                let deadline = std::time::Instant::now() + Duration::from_secs(60);
                while created(pipe) == number {
                    assert!(!serving.is_finished(), "the daemon stopped");
                    assert!(
                        std::time::Instant::now() < deadline,
                        "{name} pipe: the {instance} instance was not replaced"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            create_instance(pipe, false)
                .map(drop)
                .unwrap_or_else(|err| panic!("the daemon's own user, {name} pipe, serve: {err}"));
        }
        assert!(!serving.is_finished(), "the daemon stopped");
        serving.abort();
        runtime.shutdown_timeout(Duration::from_secs(10));
    }

    /// PRD #164: a second account that creates the pipe's name first cannot
    /// make it look like ours, and both of the deck's clients refuse it,
    /// naming who owns it and sending nothing. A daemon that finds its name
    /// taken does not start.
    #[test]
    fn a_pipe_another_user_created_first_is_refused_second_account() {
        use windows_sys::Win32::Foundation::ERROR_INVALID_OWNER;

        let Some(other) = crate::platform::second_account::SecondAccount::create() else {
            return;
        };
        // Read, and cached, before anything runs as the other account.
        let ours = crate::platform::paths::current_user_sid().expect("our SID");
        let theirs = other.sid();
        assert_ne!(ours, theirs);

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("runtime");
        let handle = runtime.handle().clone();
        let _runtime = runtime.enter();

        // Naming us as the owner is refused by Windows.
        let forged = unique_pipe();
        let err = other
            .run(|| {
                let _runtime = handle.enter();
                create_secured_instance(forged.as_os_str(), true).map(drop)
            })
            .expect_err("another account created a pipe owned by us");
        eprintln!("second account, a pipe owned by us: {err}");
        assert_eq!(
            err.raw_os_error(),
            Some(ERROR_INVALID_OWNER as i32),
            "{err}"
        );

        let squat = || {
            let pipe = unique_pipe();
            let server = other
                .run(|| {
                    let _runtime = handle.enter();
                    create_open_to_everyone(&pipe, &theirs)
                })
                .expect("the second account creates the pipe first");
            (pipe, server)
        };
        // The pipe can be opened: what follows is the deck refusing it.
        let (pipe, server) = squat();
        open_raw(&pipe, GENERIC_READ | GENERIC_WRITE).expect("the squatted pipe opens");
        drop(server);

        for client in ["IpcClient", "IpcStream"] {
            let (pipe, server) = squat();
            let result = if client == "IpcClient" {
                IpcClient::connect(&pipe).map(drop)
            } else {
                runtime.block_on(IpcStream::connect(&pipe)).map(drop)
            };
            let err = result.expect_err("the client accepted another user's pipe");
            eprintln!("{client}: {err}");
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
            assert_eq!(
                err.raw_os_error(),
                None,
                "refused by the deck, not by Windows: {err}"
            );
            let message = err.to_string();
            for part in [
                format!("refusing to talk to the named pipe {}", pipe.display()),
                format!("owned by SID {theirs} (expected {ours})"),
            ] {
                assert!(message.contains(&part), "{message:?} lacks {part:?}");
            }
            let mut received = [0u8; 16];
            let read = runtime.block_on(async {
                let _ = tokio::time::timeout(Duration::from_secs(1), server.connect()).await;
                tokio::time::timeout(Duration::from_secs(1), server.readable())
                    .await
                    .map(|_| server.try_read(&mut received))
            });
            assert!(
                !matches!(read, Ok(Ok(1..))),
                "the second account received bytes: {read:?}"
            );

            // The daemon cannot take the name either, and says why.
            let err = IpcListener::bind(&pipe)
                .err()
                .expect("a daemon bound a name another user holds");
            eprintln!("the daemon, the same name: {err}");
            assert_eq!(err.kind(), io::ErrorKind::AddrInUse, "{err}");
        }
        runtime.shutdown_timeout(Duration::from_secs(10));
    }
}
