//! How the phone reaches the deck: through a relay or directly, over iroh.
//! What it opens is a [`Stream`] of bytes, and the session with the deck
//! ([`crate::tls`], [`crate::session`]) goes on top of that. iroh's own
//! encryption ends in the deck's `phone-net` process, which is not trusted.
//!
//! Only the shape is here so far: [`Dialer::new`], [`Dialer::connect`] and
//! [`Connection::open`] answer [`DialError::NotBuilt`].

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};

use iroh::endpoint::{RecvStream, SendStream};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// The same as in `phone-net`.
pub const ALPN: &[u8] = b"dot-deck-phone-net/1";

#[derive(Debug, thiserror::Error)]
pub enum DialError {
    #[error("this part is not built yet")]
    NotBuilt,
    /// Neither the relay nor an address answered.
    #[error("the deck cannot be reached")]
    Unreachable,
    /// The deck answered, and does not let this phone in.
    #[error("the deck refused the connection")]
    Refused,
    /// The connection is gone. [`Dialer::connect`] makes a new one.
    #[error("the connection ended")]
    Ended,
    #[error("the address of the deck or of its relay cannot be read")]
    Address,
}

/// Where the deck is, as its pairing code says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deck {
    /// The public half of the key that the deck's `phone-net` got.
    pub id: [u8; 32],
    pub reach: Reach,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reach {
    /// The relay's address, such as `https://relay.example`.
    Relay(String),
    /// The deck has no relay and listens at these.
    Direct(Vec<SocketAddr>),
}

/// Which ways a dialer may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paths {
    /// A relay to start with, and a direct way as soon as one is found.
    All,
    /// Nothing but the relay, so that a test knows which way the bytes went.
    RelayOnly,
}

/// Which way the bytes of a connection go now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Path {
    Relay,
    Direct,
}

/// The phone's end of every connection. One for the life of the app.
#[derive(Debug)]
pub struct Dialer(#[expect(dead_code, reason = "not built yet")] iroh::Endpoint);

impl Dialer {
    /// `key` is the phone's iroh key, which only says who may connect.
    pub async fn new(_key: [u8; 32], _paths: Paths) -> Result<Self, DialError> {
        Err(DialError::NotBuilt)
    }

    /// The iroh id that belongs to this phone's key. The deck has to admit it.
    pub fn id_of(key: [u8; 32]) -> [u8; 32] {
        *iroh::SecretKey::from_bytes(&key).public().as_bytes()
    }

    /// A new connection. Also after one ended: the phone stays paired.
    pub async fn connect(&self, _deck: &Deck) -> Result<Connection, DialError> {
        Err(DialError::NotBuilt)
    }
}

/// A connection to one deck.
#[derive(Debug)]
pub struct Connection(iroh::endpoint::Connection);

impl Connection {
    /// A new stream. The deck learns of it with its first bytes.
    pub async fn open(&self) -> Result<Stream, DialError> {
        Err(DialError::NotBuilt)
    }

    /// `None` while no way is settled.
    pub fn path(&self) -> Option<Path> {
        None
    }

    /// Waits until the connection is gone.
    pub async fn ended(&self) {
        self.0.closed().await;
    }
}

/// Bytes to the deck and from it. Shutting it down says that no more come.
#[derive(Debug)]
pub struct Stream {
    to_deck: SendStream,
    from_deck: RecvStream,
}

impl AsyncRead for Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        into: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        AsyncRead::poll_read(Pin::new(&mut self.from_deck), cx, into)
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(Pin::new(&mut self.to_deck), cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_flush(Pin::new(&mut self.to_deck), cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_shutdown(Pin::new(&mut self.to_deck), cx)
    }
}
