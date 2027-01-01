//! Version 1 of the contract between DOT Deck's daemon and its phone app
//! (PRD #3113): the messages, and every byte string that one side builds and
//! the other checks. Both ends link this crate, so they cannot disagree.
//!
//! It reads no clock, opens no connection and makes no signature.

pub mod action;
#[cfg(feature = "envelope")]
pub mod envelope;
pub mod message;
pub mod qr;
pub mod refusal;
pub mod signing;
pub mod value;
pub mod version;
pub mod wire;

/// A string as the digest and the signed strings hold it: a 4-byte big-endian
/// length, then the bytes.
pub(crate) fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    put_count(out, bytes.len());
    out.extend_from_slice(bytes);
}

pub(crate) fn put_count(out: &mut Vec<u8>, count: usize) {
    let count = u32::try_from(count).expect("the contract's values are far below 4 GiB");
    out.extend_from_slice(&count.to_be_bytes());
}

#[cfg(test)]
mod tests;
