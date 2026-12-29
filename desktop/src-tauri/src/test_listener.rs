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
    #[cfg(unix)]
    {
        listener.accept().await
    }
    #[cfg(windows)]
    loop {
        use windows_sys::Win32::Foundation::ERROR_NO_DATA;
        match listener.accept().await {
            Ok(stream) if sends_something(&stream).await? => return Ok(stream),
            Ok(_closed) => {}
            // It was gone before its connection was taken.
            Err(error) if error.raw_os_error() == Some(ERROR_NO_DATA as i32) => {}
            Err(error) => return Err(error),
        }
    }
}

/// Whether the client at the other end of `stream` sent something, which stays
/// there to be read, rather than closed the connection without. One that sends
/// something and closes the connection without waiting for the answer counts as
/// the second, and no client here does that.
#[cfg(windows)]
async fn sends_something(stream: &IpcStream) -> std::io::Result<bool> {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::System::Pipes::PeekNamedPipe;
    // Tokio reads ahead, so what the client sent may have left the pipe
    // already: the pipe is asked only whether it is still open.
    match stream {
        IpcStream::Server(pipe) => pipe.readable().await?,
        IpcStream::Client(pipe) => pipe.readable().await?,
    }
    // SAFETY: the stream keeps its handle open for the whole call, and every
    // pointer is absent, which the call allows.
    let open = unsafe {
        PeekNamedPipe(
            stream.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    Ok(open != 0)
}

/// Take the address of a daemon that has ended away. A pipe's name goes with
/// its last open end, so on Windows there is nothing to do.
pub(crate) fn remove_endpoint(socket: &Path) {
    if cfg!(unix) {
        std::fs::remove_file(socket).expect("remove the endpoint");
    }
}

/// The listener of the daemon that comes after the one at `socket`, whose
/// connections the caller has closed: a pipe's name is taken until they are.
pub(crate) async fn bind_successor(socket: &Path) -> IpcListener {
    remove_endpoint(socket);
    let mut tries = 0;
    loop {
        match bind_owner_only(socket) {
            Ok(listener) => return listener,
            // Windows closes a pipe's ends a moment after their owners let go.
            Err(_) if cfg!(windows) && tries < 100 => tries += 1,
            Err(error) => panic!("bind the next daemon at {}: {error}", socket.display()),
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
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

/// The longest name a scratch directory may have. A Unix socket's path must stay
/// under 104 bytes on macOS, whose temp folder takes 49 of them and `/s` two.
/// Checked on every platform, because Linux has room to spare and would let a
/// name through that fails to bind on macOS only.
const MAX_SCRATCH_NAME: usize = 52;

/// An [`endpoint_in`] a fresh temp directory, plus the directory itself so the
/// caller can clean it up. `tag` may take up to 25 bytes ([`MAX_SCRATCH_NAME`]).
pub(crate) fn scratch_socket(tag: &str) -> (PathBuf, PathBuf) {
    // The process and the call tell this directory from the others in use. The
    // clock tells it from one that an earlier process with this id left behind.
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    let clock = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos() as u32;
    let name = format!("dad-{tag}-{:x}-{call:x}-{clock:x}", std::process::id());
    assert!(
        name.len() <= MAX_SCRATCH_NAME,
        "{name} is too long for a socket's directory on macOS: shorten the tag"
    );
    let dir = std::env::temp_dir().join(name);
    std::fs::create_dir_all(&dir).expect("create the scratch dir");
    let socket = endpoint_in(&dir);
    (dir, socket)
}

/// A command that reads its terminal and waits, so an agent started with it
/// stays alive for as long as a test needs.
pub(crate) const IDLE_COMMAND: &str = if cfg!(windows) { "cmd.exe" } else { "cat" };
