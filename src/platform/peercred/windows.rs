//! Windows peer-PID discovery (PRD #163 M3): `GetNamedPipeServerProcessId` /
//! `GetNamedPipeClientProcessId` on the connected pipe handle.
//!
//! Named pipes expose the two directions as two separate calls, so — unlike the
//! symmetric Unix `getsockopt(SO_PEERCRED)` — the backend has to know which end
//! of the pipe it is holding to answer "who is on the *other* side". [`IpcStream`]
//! already tracks that (`Client` from `IpcStream::connect`, `Server` from
//! `IpcListener::accept`), so we dispatch on it:
//!
//! | this end | peer | call |
//! |---|---|---|
//! | `Client` | the daemon (server) | `GetNamedPipeServerProcessId` |
//! | `Server` | the connected client | `GetNamedPipeClientProcessId` |
//!
//! Getting this wrong is silent and dangerous rather than loud: asking for the
//! *server* pid from the server end returns the caller's **own** pid, and the
//! consumer of `peer_pid` is `daemon stop`, which then terminates that pid — i.e.
//! a daemon that answers a stop request would kill itself instead of the process
//! it was asked about. Hence the explicit dispatch, even though today's callers
//! ([`crate::daemon_stop`], [`crate::build_version_handshake`]) only ever hold
//! the client end.
//!
//! Like the Unix `getsockopt` path this exchanges **zero protocol bytes**, so it
//! works against any daemon version — the property that lets `daemon stop` drive
//! a stale daemon that predates every new protocol surface.
//!
//! Written and `cargo check`'d against `x86_64-pc-windows-msvc`; validated at
//! runtime on a Windows runner per PRD #42's testability split.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::{RevertToSelf, TOKEN_QUERY};
use windows_sys::Win32::System::Pipes::{
    GetNamedPipeClientProcessId, GetNamedPipeServerProcessId, ImpersonateNamedPipeClient,
};
use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};

use crate::platform::ipc::IpcStream;

/// Which Win32 query answers "who is on the *other* end" for the end of the pipe
/// we are holding.
///
/// Split out of [`peer_pid`] so the direction — the one part of this backend that
/// fails **silently** when it is wrong (module docs: a daemon would terminate
/// itself) — is a value a test can assert on, instead of a `match` arm buried
/// behind two Win32 calls that both answer "our own pid" in a single-process test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PeerQuery {
    /// We hold the client end, so the peer is the pipe *server* (the daemon).
    ServerProcessId,
    /// We hold the server end, so the peer is the connected *client*.
    ClientProcessId,
}

/// The dispatch table from the table in the module docs, as code.
pub(super) fn peer_query_for(stream: &IpcStream) -> PeerQuery {
    match stream {
        IpcStream::Client(_) => PeerQuery::ServerProcessId,
        IpcStream::Server(_) => PeerQuery::ClientProcessId,
    }
}

/// PRD #1666 part 3 (R-1), PRD #2828: whether the client on the other end of
/// `stream`, which must be this process's server end, runs as this process's
/// user; `None` when that cannot be read. The daemon's inbox admits a holder of
/// a pane's capability on this, as on Unix.
///
/// The account is the one the kernel recorded for the pipe's client, which the
/// client cannot choose. It is the account only: an elevated and an ordinary
/// process of one user are the same here.
pub fn peer_is_same_user(stream: &IpcStream) -> Option<bool> {
    if peer_query_for(stream) != PeerQuery::ClientProcessId {
        return None;
    }
    // Read before anything is impersonated, so it is certainly this process's.
    let own = crate::platform::paths::current_user_sid().ok()?;
    let client = client_sid(stream.as_raw_handle() as HANDLE);
    if let Err(error) = &client {
        tracing::debug!(%error, "cannot read which account a pipe client runs as");
    }
    super::same_user(&own, client)
}

/// The SID of the account at the client end of `pipe`, a server end.
///
/// The thread takes the client's identity for as long as it takes to open the
/// token that comes with it. Meanwhile it opens no file, logs nothing and
/// awaits nothing: any of those would run as the client.
fn client_sid(pipe: HANDLE) -> std::io::Result<String> {
    struct AsClient;
    impl Drop for AsClient {
        fn drop(&mut self) {
            // SAFETY: takes nothing, and acts on this thread.
            if unsafe { RevertToSelf() } == 0 {
                // Everything this thread did next would run as the client.
                std::process::abort();
            }
        }
    }
    let mut token: HANDLE = std::ptr::null_mut();
    let opened = {
        // SAFETY: `pipe` is an open server end for the call.
        if unsafe { ImpersonateNamedPipeClient(pipe) } == 0 {
            // The thread is still itself. A token read now would be the
            // daemon's own, which would pass for the client's.
            return Err(std::io::Error::last_os_error());
        }
        let _as_client = AsClient;
        // `1`: checked against the process's own rights, because the client
        // lets this end identify it and nothing more. The process's token is
        // never looked at instead.
        // SAFETY: the pseudo-handle needs no closing; `token` is a stack value
        // the call writes.
        let ok = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) };
        (ok != 0)
            .then_some(())
            // An error number, with nothing allocated.
            .ok_or_else(std::io::Error::last_os_error)
    };
    opened?;
    // SAFETY: the call above opened it for this function, which owns it once.
    let token = unsafe { OwnedHandle::from_raw_handle(token as RawHandle) };
    crate::platform::paths::user_sid_in_token(token.as_raw_handle() as HANDLE)
}

/// Return the PID of the process holding the *other* end of `stream`.
pub fn peer_pid(stream: &IpcStream) -> std::io::Result<u32> {
    let mut pid: u32 = 0;
    let handle = stream.as_raw_handle() as HANDLE;
    // SAFETY (both arms): `handle` is a valid, open named-pipe handle owned by
    // `stream` for the duration of this call; `pid` is a stack-allocated `u32`
    // that outlives the call and is the only thing the API writes to. Each
    // function returns a BOOL (nonzero on success) and retains neither argument.
    let rc = match peer_query_for(stream) {
        PeerQuery::ServerProcessId => unsafe { GetNamedPipeServerProcessId(handle, &mut pid) },
        PeerQuery::ClientProcessId => unsafe { GetNamedPipeClientProcessId(handle, &mut pid) },
    };
    if rc == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(pid)
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
