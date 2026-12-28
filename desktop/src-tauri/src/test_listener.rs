//! The endpoints and listeners the scripted and in-process daemons of this
//! crate's tests serve on: a Unix socket in a scratch directory, or a named pipe
//! on Windows, so that one test covers the connect path on both.
//!
//! **Binding touches no process-wide state (issue #1078).**
//! `bind_attach_listener` — and `IpcListener::bind` under it — creates a Unix
//! socket's inode owner-only by flipping the **process** umask to `0o177` around
//! `bind(2)`. Under `cargo nextest` every test owns its process and that is
//! invisible; under a plain `cargo test --lib` the whole crate shares one, and a
//! sibling test's `create_dir_all` or `tempdir` landing inside the flip made a
//! directory with no execute bit, so its next `bind` failed `EACCES`. That was
//! one of the causes that kept `cargo test --lib` red.
//!
//! So on Unix the tests bind through `IpcListener::bind_in_owner_only_dir`,
//! which makes the socket's directory owner-only first and then binds at the
//! ambient umask. The inode the client's trust check sees is the same — this
//! user's socket at exactly `0o600` — and the scratch directory it sits in is
//! tightened to `0o700`. On Windows `IpcListener::bind` gives each pipe instance
//! an owner-only access list and flips nothing.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use dot_agent_deck::platform::ipc::{IpcListener, IpcStream};

/// An attach listener at `socket`, owner-only, bound without the umask flip.
///
/// Unlike `bind_attach_listener` it does not clear a stale inode first: every
/// caller binds at a fresh [`endpoint_in`], where there is none.
pub(crate) fn bind_owner_only(socket: &Path) -> std::io::Result<IpcListener> {
    #[cfg(unix)]
    {
        IpcListener::bind_in_owner_only_dir(socket)
    }
    #[cfg(windows)]
    {
        IpcListener::bind(socket)
    }
}

/// The next client that has something to say.
///
/// On Windows `verify_endpoint_trusted` asks who owns a pipe by connecting to it
/// and closing the connection again, where on Unix it looks at the socket's
/// inode. A scripted daemon that answers its connections in order would take
/// that one for the first request, and one that counts them would count it.
pub(crate) async fn accept_client(listener: &IpcListener) -> std::io::Result<IpcStream> {
    let stream = listener.accept().await?;
    #[cfg(windows)]
    let stream = {
        let mut stream = stream;
        while !sends_something(&stream).await? {
            stream = listener.accept().await?;
        }
        stream
    };
    Ok(stream)
}

/// Whether the client at the other end of `stream` has sent something, which
/// stays there to be read, rather than closed the connection without.
#[cfg(windows)]
async fn sends_something(stream: &IpcStream) -> std::io::Result<bool> {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::System::Pipes::PeekNamedPipe;
    loop {
        let mut waiting = 0;
        // SAFETY: the stream keeps its handle open for the whole call, the
        // buffer is absent as its length of 0 says, and the count is an
        // out-parameter.
        let open = unsafe {
            PeekNamedPipe(
                stream.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut waiting,
                std::ptr::null_mut(),
            )
        };
        if open == 0 {
            return Ok(false);
        }
        if waiting > 0 {
            return Ok(true);
        }
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
}

/// The address a test daemon with the scratch directory `dir` listens at: `s`
/// inside it, short because a Unix socket path is capped near 100 bytes, or a
/// pipe named after it, since a pipe has no place in the file system.
pub(crate) fn endpoint_in(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        let unique = dir.file_name().expect("a scratch directory has a name");
        PathBuf::from(format!(r"\\.\pipe\{}", unique.to_string_lossy()))
    } else {
        dir.join("s")
    }
}

/// An [`endpoint_in`] a fresh temp directory, plus the directory itself so the
/// caller can clean it up. Keep `tag` short: macOS's temp folder is about 50
/// bytes long and a socket's path must stay under its 104, or the bind fails.
pub(crate) fn scratch_socket(tag: &str) -> (PathBuf, PathBuf) {
    // The clock alone can give two calls in a row one name on Windows.
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("dad-{tag}-{}-{unique}-{call}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create the scratch dir");
    let socket = endpoint_in(&dir);
    (dir, socket)
}

/// A command that reads its terminal and waits, so an agent started with it
/// stays alive for as long as a test needs.
pub(crate) const IDLE_COMMAND: &str = if cfg!(windows) { "cmd.exe" } else { "cat" };
