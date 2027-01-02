//! `dot-agent-deck daemon proxy-stdio` (PRD #164, decision D4-a): connect to
//! this host's daemon at its attach endpoint, and copy bytes both ways between
//! that connection and this process's stdin and stdout.
//!
//! It exists so `ssh <host> dot-agent-deck daemon proxy-stdio` is a transport
//! to a remote daemon whatever the two operating systems are: the ssh child's
//! stdin and stdout carry the attach protocol unchanged, and the remote end
//! reaches its endpoint (a Unix socket, or a named pipe on Windows) through
//! the same client code every local client uses. It adds no listener and no
//! access control to the daemon, and it puts nothing new on the wire: the bytes
//! it relays are the attach protocol's own frames, so it owes no
//! `PROTOCOL_VERSION` bump (CLAUDE.md rule 12).
//!
//! # What it promises
//!
//! - **stdout carries only the daemon's bytes**, never a banner or a log line;
//!   diagnostics go to stderr.
//! - **It never starts a daemon.** No daemon at the endpoint is an error, with
//!   the endpoint named on stderr.
//! - **The endpoint is resolved as `daemon endpoint` resolves it**
//!   ([`crate::endpoint_resolve::served_attach_endpoint`]), and on Unix it must
//!   pass [`crate::platform::fsperm::verify_endpoint_trusted`] before anything
//!   is written to it. On Windows that check is part of
//!   [`IpcStream::connect`], which refuses a pipe another user created.
//! - **The daemon closing ends the run with status 0**, also while stdin is
//!   still open.
//! - **End of stdin closes only the direction toward the daemon** on Unix: the
//!   socket's write half is shut down (`SHUT_WR`), and the daemon's remaining
//!   bytes are still relayed until it closes. See [`relay`] for what a named
//!   pipe, which has no half-close, does instead.
//!
//! # Exit status
//!
//! The same split `daemon endpoint` makes, so a caller over ssh can tell them
//! apart from clap's `2` (an older binary without the subcommand):
//!
//! - `0`: the session ran and the daemon closed it, or stdin ended with
//!   nothing pending;
//! - [`UNTRUSTED`] (`1`): something is at the endpoint and it failed the trust
//!   check;
//! - [`UNREACHABLE`] (`3`): nothing is at the endpoint, or nothing answered;
//! - [`RELAY_FAILED`] (`4`): the connection was made and copying failed.

use std::io;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::platform::ipc::IpcStream;

/// Something is at the endpoint and it is not one this user may trust.
pub const UNTRUSTED: u8 = 1;
/// Nothing is at the endpoint, or nothing accepted the connection.
pub const UNREACHABLE: u8 = 3;
/// Connected, and then copying failed in a way that was not the daemon closing.
pub const RELAY_FAILED: u8 = 4;

/// The size of one read from either side.
const CHUNK: usize = 16 * 1024;

/// Entry point for `dot-agent-deck daemon proxy-stdio`.
///
/// Builds its own runtime and shuts it down in the background rather than
/// dropping it: the stdin read runs on a blocking thread, and when the daemon
/// closes first that read is still waiting, so a runtime drop would wait for it
/// and keep the process alive until stdin ends.
pub fn run_cli() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("daemon proxy-stdio: cannot start: {error}");
            return ExitCode::from(RELAY_FAILED);
        }
    };
    let endpoint = crate::endpoint_resolve::served_attach_endpoint().into_path();
    let code = runtime.block_on(async {
        let stream = match connect(&endpoint).await {
            Ok(stream) => stream,
            Err((code, message)) => {
                eprintln!("daemon proxy-stdio: {message}");
                return code;
            }
        };
        let (from_daemon, to_daemon) = stream.into_split();
        match relay(
            from_daemon,
            to_daemon,
            tokio::io::stdin(),
            tokio::io::stdout(),
        )
        .await
        {
            Ok(()) => 0,
            Err(error) => {
                eprintln!(
                    "daemon proxy-stdio: relaying to the daemon at {} failed: {error}",
                    endpoint.display()
                );
                RELAY_FAILED
            }
        }
    });
    runtime.shutdown_background();
    ExitCode::from(code)
}

/// Connect to the daemon at `endpoint`, or say why not, with the exit status
/// that goes with it. Never starts a daemon.
pub async fn connect(endpoint: &Path) -> Result<IpcStream, (u8, String)> {
    let shown = endpoint.display();
    #[cfg(unix)]
    {
        if let Err(error) = std::fs::symlink_metadata(endpoint) {
            return Err((
                UNREACHABLE,
                format!("no daemon is listening at {shown}: {error}"),
            ));
        }
        if let Err(reason) = crate::platform::fsperm::verify_endpoint_trusted(endpoint) {
            return Err((
                UNTRUSTED,
                format!("{shown} is not a trusted daemon endpoint: {reason}"),
            ));
        }
    }
    match IpcStream::connect(endpoint).await {
        Ok(stream) => Ok(stream),
        // Windows: the pipe exists and belongs to another user.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Err((
            UNTRUSTED,
            format!(
                "{shown} is not a trusted daemon endpoint: {}",
                crate::platform::ipc::explain_refusal(error, endpoint)
            ),
        )),
        Err(error) => Err((
            UNREACHABLE,
            format!("no daemon is listening at {shown}: {error}"),
        )),
    }
}

/// Copy `stdin` to the daemon and the daemon to `stdout` until the daemon
/// closes the connection.
///
/// - **The daemon closing** (end of `from_daemon`) ends the relay with `Ok`
///   once `stdout` is flushed, whatever stdin is doing.
/// - **End of `stdin`** drops `to_daemon`. On Unix that is the socket's
///   `SHUT_WR` (the platform's [`crate::platform::ipc::IpcWriteHalf`] does it on
///   drop), so the daemon sees end of input after the last request, answers
///   what it has, and closes; its bytes keep flowing to `stdout` until then.
/// - **A named pipe has no half-close** (Windows): dropping one half closes
///   nothing, and the daemon sees end of input only when the whole connection
///   closes. So there, end of stdin before any byte was sent closes the
///   connection and ends the relay at once, as the daemon would after a Unix
///   half-close with no request; end of stdin after bytes were sent keeps the
///   connection open and keeps relaying the daemon's replies until it closes,
///   which it does after answering a request that asks for no follow-on. A
///   pending reply is therefore delivered on both platforms. It keeps relaying
///   for at most [`DRAIN_WITHOUT_HALF_CLOSE`]: an event stream or a terminal
///   attach never closes by itself, and a client that crashed would otherwise
///   stay attached to the daemon for as long as the host runs (PRD #2829).
/// - **A write to the daemon that fails** (it went away mid-request) is not
///   reported by itself: the read side then reaches the daemon's end and
///   decides. A failed read of stdin or write to stdout is an error.
pub async fn relay<R, W, I, O>(from_daemon: R, to_daemon: W, stdin: I, stdout: O) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    I: AsyncRead + Unpin,
    O: AsyncWrite + Unpin,
{
    let drain = (!HALF_CLOSE).then_some(DRAIN_WITHOUT_HALF_CLOSE);
    relay_draining(from_daemon, to_daemon, stdin, stdout, drain).await
}

/// [`relay`] for an endpoint that has a half-close (`drain` is `None`) or has
/// none and is given `drain` to finish in.
async fn relay_draining<R, W, I, O>(
    mut from_daemon: R,
    to_daemon: W,
    mut stdin: I,
    mut stdout: O,
    drain: Option<Duration>,
) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    I: AsyncRead + Unpin,
    O: AsyncWrite + Unpin,
{
    let upstream = async move {
        let mut to_daemon = Some(to_daemon);
        let mut sent = 0usize;
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = stdin.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            if let Some(writer) = to_daemon.as_mut() {
                let wrote = async {
                    writer.write_all(&buf[..n]).await?;
                    writer.flush().await
                }
                .await;
                match wrote {
                    Ok(()) => sent += n,
                    // The daemon stopped reading; its side of the connection
                    // decides how the run ends. Keep draining stdin so the
                    // writer at the other end is never blocked by us.
                    Err(_) => to_daemon = None,
                }
            }
        }
        drop(to_daemon);
        Ok::<usize, io::Error>(sent)
    };
    let downstream = async move {
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = from_daemon.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            stdout.write_all(&buf[..n]).await?;
            stdout.flush().await?;
        }
        stdout.flush().await
    };
    tokio::pin!(upstream, downstream);
    tokio::select! {
        finished = &mut downstream => return finished,
        ended = &mut upstream => {
            let sent = ended?;
            if let Some(drain) = drain {
                if sent == 0 {
                    return Ok(());
                }
                return tokio::time::timeout(drain, downstream)
                    .await
                    .unwrap_or(Ok(()));
            }
        }
    }
    downstream.await
}

/// How long the daemon's bytes are still relayed after stdin ended, where the
/// daemon cannot be told that it did. Longer than a client waits for a reply.
const DRAIN_WITHOUT_HALF_CLOSE: Duration = Duration::from_secs(30);

/// Whether dropping the write half closes only the direction toward the daemon.
const HALF_CLOSE: bool = cfg!(unix);

#[cfg(test)]
mod tests {
    use super::*;

    /// The daemon closing ends the relay while stdin stays open, and only the
    /// daemon's bytes reach stdout.
    #[tokio::test]
    async fn the_daemon_closing_ends_the_relay_while_stdin_is_open() {
        let (mut daemon_side, proxy_side) = tokio::io::duplex(1024);
        let (from_daemon, to_daemon) = tokio::io::split(proxy_side);
        let (_stdin_keep, stdin) = tokio::io::duplex(1024);
        daemon_side.write_all(b"reply").await.unwrap();
        // The daemon closes its side; `daemon_side` stays alive, so only the
        // close (not a dropped peer) can end the relay.
        daemon_side.shutdown().await.unwrap();
        let mut out = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            relay(from_daemon, to_daemon, stdin, &mut out),
        )
        .await
        .expect("the relay ends when the daemon closes")
        .expect("no error");
        assert_eq!(out, b"reply");
    }

    /// PRD #2829: where the daemon cannot see that stdin ended, a stream it
    /// never closes ends anyway once the drain runs out, and what the daemon
    /// sent meanwhile is still delivered.
    #[tokio::test(start_paused = true)]
    async fn without_a_half_close_an_endless_stream_ends_after_the_drain() {
        let (mut daemon_side, proxy_side) = tokio::io::duplex(1024);
        let (from_daemon, to_daemon) = tokio::io::split(proxy_side);
        let mut out = Vec::new();
        let started = tokio::time::Instant::now();
        let drain = Duration::from_secs(30);
        let relayed = relay_draining(
            from_daemon,
            to_daemon,
            &b"attach"[..],
            &mut out,
            Some(drain),
        );
        let daemon = async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            daemon_side.write_all(b"late output").await.unwrap();
            // Still attached: the daemon closes nothing by itself.
            daemon_side
        };
        let (relayed, _daemon_side) = tokio::join!(relayed, daemon);
        relayed.expect("running out of drain is not an error");
        assert_eq!(out, b"late output");
        assert_eq!(started.elapsed(), drain);
    }

    /// A stdin read that fails is an error, not a clean end.
    #[tokio::test]
    async fn a_failed_stdin_read_is_an_error() {
        struct Broken;
        impl AsyncRead for Broken {
            fn poll_read(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
                _: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<io::Result<()>> {
                std::task::Poll::Ready(Err(io::Error::other("broken stdin")))
            }
        }
        let (_daemon_side, proxy_side) = tokio::io::duplex(1024);
        let (from_daemon, to_daemon) = tokio::io::split(proxy_side);
        let error = relay(from_daemon, to_daemon, Broken, Vec::new())
            .await
            .expect_err("a broken stdin is reported");
        assert_eq!(error.to_string(), "broken stdin");
    }
}

/// The named-pipe half (PRD #164): the relay over a real pipe endpoint, through
/// the same [`connect`] the command uses. Runs in `build-windows`.
#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use crate::daemon_protocol::{AttachRequest, AttachResponse, KIND_REQ, KIND_RESP};
    use crate::platform::ipc::IpcListener;

    fn pipe_name() -> std::path::PathBuf {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).expect("random bytes");
        let hex: String = random.iter().map(|b| format!("{b:02x}")).collect();
        std::path::PathBuf::from(format!(r"\\.\pipe\dad-proxy-stdio-test-{hex}"))
    }

    fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![kind];
        bytes.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }

    async fn read_frame(stream: &mut IpcStream) -> io::Result<(u8, Vec<u8>)> {
        let mut head = [0u8; 5];
        stream.read_exact(&mut head).await?;
        let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload).await?;
        Ok((head[0], payload))
    }

    /// stdin carries a Hello frame and then ends. A named pipe cannot pass that
    /// end on by itself, so the connection stays open, the pipe server reads the
    /// Hello, answers, and closes, and the full reply still reaches stdout.
    #[tokio::test]
    async fn proxy_stdio_relays_a_hello_over_a_named_pipe_after_stdin_ends() {
        let name = pipe_name();
        let listener = IpcListener::bind(&name).expect("bind a test pipe");
        let reply = serde_json::to_vec(&AttachResponse::hello(
            crate::daemon_protocol::PROTOCOL_VERSION,
        ))
        .unwrap();
        let expected = frame(KIND_RESP, &reply);
        let server = tokio::spawn(async move {
            let mut stream = listener.accept().await.expect("accept the proxy");
            let (kind, payload) = read_frame(&mut stream).await.expect("read the Hello");
            assert_eq!(kind, KIND_REQ);
            let request: AttachRequest = serde_json::from_slice(&payload).expect("a request");
            assert!(
                matches!(request, AttachRequest::Hello { .. }),
                "{request:?}"
            );
            stream.write_all(&frame(KIND_RESP, &reply)).await.unwrap();
            stream.flush().await.unwrap();
        });

        let hello = serde_json::to_vec(&AttachRequest::Hello {
            client_version: crate::daemon_protocol::PROTOCOL_VERSION,
            client_build_version: None,
            follow_on: false,
        })
        .unwrap();
        let stdin = std::io::Cursor::new(frame(KIND_REQ, &hello));
        let stream = connect(&name).await.expect("connect to the test pipe");
        let (from_daemon, to_daemon) = stream.into_split();
        let mut out = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(15),
            relay(from_daemon, to_daemon, stdin, &mut out),
        )
        .await
        .expect("the relay ends when the pipe server closes")
        .expect("no relay error");
        server.await.expect("the pipe server");
        assert_eq!(out, expected, "stdout carries exactly the server's reply");
    }

    /// stdin ends before anything was sent: the relay closes the pipe and ends
    /// at once, and the server reads end of input.
    #[tokio::test]
    async fn proxy_stdio_closes_the_pipe_when_stdin_ends_with_nothing_sent() {
        let name = pipe_name();
        let listener = IpcListener::bind(&name).expect("bind a test pipe");
        let server = tokio::spawn(async move {
            let mut stream = listener.accept().await.expect("accept the proxy");
            let mut rest = Vec::new();
            stream.read_to_end(&mut rest).await.map(|_| rest)
        });
        let stream = connect(&name).await.expect("connect to the test pipe");
        let (from_daemon, to_daemon) = stream.into_split();
        let mut out = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(15),
            relay(from_daemon, to_daemon, tokio::io::empty(), &mut out),
        )
        .await
        .expect("the relay ends with stdin")
        .expect("no relay error");
        assert!(out.is_empty());
        let read = tokio::time::timeout(std::time::Duration::from_secs(15), server)
            .await
            .expect("the server sees the connection close")
            .expect("the pipe server");
        // A closed client reads as end of input or as a broken pipe.
        match read {
            Ok(rest) => assert!(rest.is_empty(), "{rest:?}"),
            Err(error) => assert_eq!(error.raw_os_error(), Some(109), "{error}"),
        }
    }

    /// No pipe at the endpoint: refused as unreachable, naming the endpoint,
    /// without creating one.
    #[tokio::test]
    async fn proxy_stdio_names_the_pipe_when_no_daemon_listens() {
        let name = pipe_name();
        let (code, message) = connect(&name).await.expect_err("nothing listens");
        assert_eq!(code, UNREACHABLE);
        assert!(message.contains(&name.display().to_string()), "{message}");
        assert!(
            IpcListener::bind(&name).is_ok(),
            "the name is still free: nothing was started at it"
        );
    }
}
