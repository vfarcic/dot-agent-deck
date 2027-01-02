//! The session between DOT Deck's phone app and its daemon (PRD #3113): TLS
//! 1.3 with raw public keys on both sides, ending inside the app and inside
//! the daemon, whatever carries the bytes between them.
//!
//! With the feature `iroh`, `dial` reaches the deck. [`signer`] holds the phone's keys, [`tls`] both ends of the handshake, and
//! [`session`] the messages on top.

#[cfg(feature = "iroh")]
pub mod dial;
pub mod session;
pub mod signer;
#[cfg(feature = "test-keys")]
pub mod test_keys;
pub mod tls;

#[cfg(test)]
mod tests;
