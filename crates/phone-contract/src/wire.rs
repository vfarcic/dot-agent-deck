//! Messages on a session: JSON after a 4-byte big-endian length.

use serde::Serialize;

use crate::refusal::Code;

/// The longest message a phone sends.
pub const MAX_FROM_PHONE: usize = 64 * 1024;
/// The longest first message of a phone that is not paired.
pub const MAX_FROM_STRANGER: usize = 1024;
/// The longest message a deck sends.
pub const MAX_FROM_DECK: usize = 512 * 1024;

/// `message` with its length in front.
pub fn encode(message: &impl Serialize, max: usize) -> Result<Vec<u8>, Code> {
    let mut out = vec![0; 4];
    serde_json::to_writer(&mut out, message).map_err(|_| Code::RequestInvalid)?;
    let length = out.len() - 4;
    if length > max {
        return Err(Code::TooLarge);
    }
    let length = u32::try_from(length).map_err(|_| Code::TooLarge)?;
    out[..4].copy_from_slice(&length.to_be_bytes());
    Ok(out)
}

/// How many bytes follow `header`. Ask before making room for them.
pub fn length(header: [u8; 4], max: usize) -> Result<usize, Code> {
    usize::try_from(u32::from_be_bytes(header))
        .ok()
        .filter(|length| *length <= max)
        .ok_or(Code::TooLarge)
}
