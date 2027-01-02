//! `phone-net` from its start to its end.
//!
//! What is not here yet: carrying streams between phones and the pipe, the
//! limits on them, and the relay's state. Until then every connection is
//! refused.

use std::io::PipeReader;
use std::os::fd::OwnedFd;

use tokio::net::unix::pipe;

use crate::endpoint::Endpoint;
use crate::pipe::{self as frames, FromChild, PipeError, ToChild};
use crate::{Confined, Refusal, prepare};

/// What the deck's binary does as `phone-net`. It ends with exit code 0 when
/// the daemon closes the pipe, and otherwise with that of a [`Refusal`].
///
/// # Safety
///
/// As [`prepare`].
pub unsafe fn run() -> ! {
    // SAFETY: the caller's promise is the same.
    let ended = unsafe { start() }.and_then(|(confined, start)| serve(confined, start));
    match ended {
        Ok(()) => std::process::exit(0),
        Err(refusal) => refusal.exit(),
    }
}

/// # Safety
///
/// As [`prepare`].
unsafe fn start() -> Result<(Confined, frames::Start), Refusal> {
    // SAFETY: the caller's promise is the same.
    let prepared = unsafe { prepare()? };
    let lockdown = match read(prepared.from_daemon())? {
        ToChild::Lockdown(lockdown) => lockdown,
        _ => return Err(Refusal::Start),
    };
    let confined = prepared.confine(&lockdown)?;
    // The first secret. On macOS a copy of this process was split off before.
    match read(confined.from_daemon())? {
        ToChild::Start(start) => Ok((confined, start)),
        _ => Err(Refusal::Start),
    }
}

fn read(mut from: &PipeReader) -> Result<ToChild, Refusal> {
    frames::read(&mut from).map_err(|_| Refusal::Start)
}

fn serve(confined: Confined, start: frames::Start) -> Result<(), Refusal> {
    let applied = confined.applied();
    let opened = Endpoint::open(&confined, &start);
    let endpoint = confined.runtime().block_on(opened)?;
    // iroh has its own copy of the key.
    drop(start);
    let (runtime, from_daemon, to_daemon) = confined.into_parts();
    runtime.block_on(async {
        let wrong = |_| Refusal::Pipe;
        let from = pipe::Receiver::from_owned_fd(OwnedFd::from(from_daemon)).map_err(wrong)?;
        let mut to = pipe::Sender::from_owned_fd(OwnedFd::from(to_daemon)).map_err(wrong)?;
        let ready = FromChild::Ready(applied);
        if let Err(error) = frames::write_async(&mut to, &ready).await {
            return ended(error);
        }
        // The one place where a lost part of a frame does no harm: whichever
        // branch ends first, the process ends with it.
        tokio::select! {
            error = listen_to_daemon(from, &endpoint) => ended(error),
            () = refuse_everybody(&endpoint) => Err(Refusal::Endpoint),
        }
    })
}

/// Until something is wrong, or the pipe is closed.
async fn listen_to_daemon(mut from: pipe::Receiver, endpoint: &Endpoint) -> PipeError {
    loop {
        match frames::read_async(&mut from).await {
            Ok(ToChild::Moved(moved)) => endpoint.moved(&moved).await,
            // Nobody is let in yet, whoever is on the list.
            Ok(ToChild::Admit(_)) => (),
            // There is no stream yet, and the other two come once.
            Ok(
                ToChild::Lockdown(_)
                | ToChild::Start(_)
                | ToChild::Data { .. }
                | ToChild::Close { .. }
                | ToChild::Credit { .. },
            ) => return PipeError::Malformed,
            Err(error) => return error,
        }
    }
}

/// Until the endpoint is closed, which nobody does.
async fn refuse_everybody(endpoint: &Endpoint) {
    while let Some(incoming) = endpoint.iroh().accept().await {
        incoming.refuse();
    }
}

/// The daemon ends this process by closing the pipe.
fn ended(error: PipeError) -> Result<(), Refusal> {
    match error {
        PipeError::Closed => Ok(()),
        PipeError::Io(_) | PipeError::Malformed => Err(Refusal::Pipe),
    }
}
