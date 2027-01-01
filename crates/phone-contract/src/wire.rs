//! Messages on a session: JSON after a 4-byte big-endian length.

use std::io;

use serde::Serialize;

use crate::refusal::Code;

/// The longest message a phone sends.
pub const MAX_FROM_PHONE: usize = 64 * 1024;
/// The longest first message of a phone that is not paired.
pub const MAX_FROM_STRANGER: usize = 1024;
/// The longest message a deck sends.
pub const MAX_FROM_DECK: usize = 512 * 1024;

/// `message` with its length in front. Writing stops at `max`, so a message
/// that is far too long is never built.
pub fn encode(message: &impl Serialize, max: usize) -> Result<Vec<u8>, Code> {
    struct Limited {
        out: Vec<u8>,
        left: usize,
        full: bool,
    }
    impl io::Write for Limited {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let Some(left) = self.left.checked_sub(bytes.len()) else {
                self.full = true;
                return Err(io::ErrorKind::FileTooLarge.into());
            };
            self.left = left;
            self.out.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut limited = Limited {
        out: vec![0; 4],
        left: max,
        full: false,
    };
    let written = serde_json::to_writer(&mut limited, message);
    if limited.full {
        return Err(Code::TooLarge);
    }
    written.map_err(|_| Code::RequestInvalid)?;
    let mut out = limited.out;
    let length = out.len() - 4;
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
