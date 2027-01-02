//! The encrypted block of a notification: 1,024 bytes, whatever it says, so
//! the push service and Apple or Google learn nothing from its length.
//!
//! In the clear are the format's version, the id of the key and the nonce.
//! AES-256-GCM covers them too, as associated data.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};

use crate::put;
use crate::value::{AgentToken, Bytes, DeckKey, KeyId, MessageId, Number, PhoneId, Secret};

pub const ENVELOPE_BYTES: usize = 1024;
pub const ENVELOPE_VERSION: u8 = 1;
/// A longer name is cut, between two characters.
pub const MAX_DECK_NAME_BYTES: usize = 200;
/// As [`MAX_DECK_NAME_BYTES`].
pub const MAX_AGENT_NAME_BYTES: usize = 320;

const HEADER: usize = 1 + 16 + NONCE;
const NONCE: usize = 12;
const TAG: usize = 16;
const PLAIN: usize = ENVELOPE_BYTES - HEADER - TAG;

/// What a notification says. `Debug` leaves the names out.
#[derive(Clone, PartialEq, Eq)]
pub struct Notice {
    pub generation: Number,
    pub phone: PhoneId,
    pub deck_key: DeckKey,
    pub agent: AgentToken,
    /// New and random for each message.
    pub message: MessageId,
    /// Seconds since 1970.
    pub expires: u64,
    /// Empty when the person switched names off, as `agent_name`.
    pub deck_name: String,
    pub agent_name: String,
}

impl std::fmt::Debug for Notice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Notice")
            .field("agent", &self.agent)
            .field("message", &self.message)
            .field("expires", &self.expires)
            .finish_non_exhaustive()
    }
}

/// A key the phone keeps, with the pairing it belongs to.
#[derive(Debug, Clone)]
pub struct KeyRecord {
    pub key: Secret<32>,
    pub generation: Number,
    pub phone: PhoneId,
    pub deck_key: DeckKey,
}

/// Why a block was not opened. Each one means: show no names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OpenError {
    #[error("not a block of a version this app knows")]
    Form,
    #[error("no such key")]
    UnknownKey,
    #[error("the block was changed, or made with another key")]
    Forged,
    #[error("the block's fields are damaged")]
    Fields,
    #[error("the block is for another pairing")]
    OtherPairing,
    #[error("the message has expired")]
    Expired,
}

/// The system gave no random bytes, so nothing was sealed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("no random bytes from the system")]
pub struct NoRandomness;

/// The block for `notice`. The nonce is new and random each time and is not
/// the caller's to choose: two messages under one key and nonce would give
/// both away.
pub fn seal(
    key: &Secret<32>,
    key_id: &KeyId,
    notice: &Notice,
) -> Result<[u8; ENVELOPE_BYTES], NoRandomness> {
    let mut nonce = [0; NONCE];
    getrandom::fill(&mut nonce).map_err(|_| NoRandomness)?;
    Ok(seal_with(key, key_id, notice, nonce))
}

/// For this crate's tests, which need a known nonce.
pub(crate) fn seal_with(
    key: &Secret<32>,
    key_id: &KeyId,
    notice: &Notice,
    nonce: [u8; NONCE],
) -> [u8; ENVELOPE_BYTES] {
    let mut plain = Vec::with_capacity(PLAIN);
    put(&mut plain, &notice.generation.get().to_be_bytes());
    put(&mut plain, &notice.phone.0);
    put(&mut plain, &notice.deck_key.0);
    put(&mut plain, notice.agent.as_str().as_bytes());
    put(&mut plain, &notice.message.0);
    put(&mut plain, &notice.expires.to_be_bytes());
    put(&mut plain, cut(&notice.deck_name, MAX_DECK_NAME_BYTES));
    put(&mut plain, cut(&notice.agent_name, MAX_AGENT_NAME_BYTES));
    seal_plain(key, key_id, plain, nonce)
}

pub(crate) fn seal_plain(
    key: &Secret<32>,
    key_id: &KeyId,
    mut plain: Vec<u8>,
    nonce: [u8; NONCE],
) -> [u8; ENVELOPE_BYTES] {
    assert!(plain.len() <= PLAIN, "each field is limited, so they fit");
    plain.resize(PLAIN, 0);
    let mut out = vec![ENVELOPE_VERSION];
    out.extend_from_slice(&key_id.0);
    out.extend_from_slice(&nonce);
    let sealed = cipher(key)
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: &plain,
                aad: &out,
            },
        )
        .expect("a block is far below the cipher's limit");
    out.extend_from_slice(&sealed);
    out.try_into().expect("header, text and tag fill the block")
}

/// Reads a block. `find` gives the key an id leads to, the current or the
/// previous one; `now` is seconds since 1970.
///
/// One step is left to the caller, who has the storage: insert
/// [`Notice::message`] in one atomic step that fails if it is there, and show
/// names only when that succeeds.
pub fn open(
    block: &[u8],
    now: u64,
    find: impl FnOnce(&KeyId) -> Option<KeyRecord>,
) -> Result<Notice, OpenError> {
    let block: &[u8; ENVELOPE_BYTES] = block.try_into().map_err(|_| OpenError::Form)?;
    let (header, sealed) = block.split_at(HEADER);
    if header[0] != ENVELOPE_VERSION {
        return Err(OpenError::Form);
    }
    let key_id = Bytes(header[1..17].try_into().expect("16 bytes"));
    let nonce: [u8; NONCE] = header[17..].try_into().expect("12 bytes");
    let record = find(&key_id).ok_or(OpenError::UnknownKey)?;
    let plain = cipher(&record.key)
        .decrypt(
            &Nonce::from(nonce),
            Payload {
                msg: sealed,
                aad: header,
            },
        )
        .map_err(|_| OpenError::Forged)?;
    let notice = read_plain(&plain).ok_or(OpenError::Fields)?;
    if notice.generation != record.generation
        || notice.phone != record.phone
        || notice.deck_key != record.deck_key
    {
        return Err(OpenError::OtherPairing);
    }
    if notice.expires <= now {
        return Err(OpenError::Expired);
    }
    Ok(notice)
}

fn cipher(key: &Secret<32>) -> Aes256Gcm {
    Aes256Gcm::new(&Key::<Aes256Gcm>::from(*key.expose()))
}

fn read_plain(mut rest: &[u8]) -> Option<Notice> {
    let rest = &mut rest;
    let notice = Notice {
        generation: Number::new(u64::from_be_bytes(take_exact(rest)?)).ok()?,
        phone: Bytes(take_exact(rest)?),
        deck_key: Bytes(take_exact(rest)?),
        agent: AgentToken::new(take_text(rest, 64)?).ok()?,
        message: Bytes(take_exact(rest)?),
        expires: u64::from_be_bytes(take_exact(rest)?),
        deck_name: take_text(rest, MAX_DECK_NAME_BYTES)?,
        agent_name: take_text(rest, MAX_AGENT_NAME_BYTES)?,
    };
    rest.iter().all(|byte| *byte == 0).then_some(notice)
}

fn take<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (length, after) = rest.split_first_chunk()?;
    let length = usize::try_from(u32::from_be_bytes(*length)).ok()?;
    let (field, after) = after.split_at_checked(length)?;
    *rest = after;
    Some(field)
}

fn take_exact<const N: usize>(rest: &mut &[u8]) -> Option<[u8; N]> {
    take(rest)?.try_into().ok()
}

fn take_text(rest: &mut &[u8], max: usize) -> Option<String> {
    let text = take(rest)?;
    if text.len() > max {
        return None;
    }
    String::from_utf8(text.to_vec()).ok()
}

fn cut(text: &str, max: usize) -> &[u8] {
    &text.as_bytes()[..text.floor_char_boundary(max)]
}
