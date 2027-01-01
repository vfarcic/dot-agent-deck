//! Messages on a connection, and the first one.

use std::io;
use std::time::Duration;

use dot_agent_deck_phone_contract::message::{
    FromDeck, Hello, HelloAnswer, read_answer, write_request,
};
use dot_agent_deck_phone_contract::refusal::Refusal;
use dot_agent_deck_phone_contract::value::{Invalid, Number};
use dot_agent_deck_phone_contract::wire;
use serde_json::value::RawValue;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// How long the deck may take to answer hello.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("the connection ended: {0}")]
    Io(#[from] io::Error),
    /// A message longer than the contract allows. Nothing after it can be
    /// read, so the session is over.
    #[error("a message that is too long")]
    TooLarge,
    #[error("the deck sent something this app cannot read: {0}")]
    Invalid(#[from] Invalid),
    #[error("the deck refused: {0:?}")]
    Refused(Refusal),
    #[error("the deck chose version {0}, which this phone did not offer")]
    VersionNotOffered(u32),
}

/// Reads one message. `max` is one of [`wire`]'s limits.
pub async fn read(
    stream: &mut (impl AsyncRead + Unpin),
    max: usize,
) -> Result<Vec<u8>, SessionError> {
    let mut header = [0; 4];
    stream.read_exact(&mut header).await?;
    let length = wire::length(header, max).map_err(|_| SessionError::TooLarge)?;
    let mut message = vec![0; length];
    stream.read_exact(&mut message).await?;
    Ok(message)
}

/// Writes one message, as the `write_*` functions of the contract return it.
pub async fn write(stream: &mut (impl AsyncWrite + Unpin), message: &[u8]) -> io::Result<()> {
    stream.write_all(message).await?;
    stream.flush().await
}

/// Says hello, which has to come first. When this fails, which it also does
/// after [`HELLO_TIMEOUT`], the session is over and the caller drops `stream`.
pub async fn hello(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    hello: &Hello,
) -> Result<HelloAnswer, SessionError> {
    hello_within(HELLO_TIMEOUT, stream, hello).await
}

pub(crate) async fn hello_within(
    limit: Duration,
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    hello: &Hello,
) -> Result<HelloAnswer, SessionError> {
    let id = Number::from(1);
    let request = write_request(id, hello).map_err(|code| SessionError::Refused(code.into()))?;
    let exchange = async {
        write(stream, &request).await?;
        read(stream, wire::MAX_FROM_DECK).await
    };
    let message = tokio::time::timeout(limit, exchange)
        .await
        .map_err(io::Error::from)??;
    match FromDeck::read(&message)? {
        FromDeck::Answer { id: of, result } if of == id => {
            let answer = result.map_err(SessionError::Refused)?;
            // Before anything else in it is looked at: only the version's
            // place is the same in every version.
            let version = version(&answer)?;
            if !hello.versions.contains(&version) {
                return Err(SessionError::VersionNotOffered(version));
            }
            Ok(read_answer(&answer)?)
        }
        _ => Err(Invalid("something else than the answer to hello").into()),
    }
}

fn version(answer: &RawValue) -> Result<u32, Invalid> {
    #[derive(serde::Deserialize)]
    struct Only {
        version: u32,
    }
    serde_json::from_str::<Only>(answer.get())
        .map(|only| only.version)
        .map_err(|_| Invalid("an answer without a version"))
}
