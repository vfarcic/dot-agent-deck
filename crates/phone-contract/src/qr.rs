//! The text of the code a phone scans to pair.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::value::{DeckKey, EndpointId, Secret};

const START: &str = "DOTDECK1:";
const RELAY: u8 = 1;
const DIRECT: u8 = 2;

/// Everything before the relay's address, or the port and the addresses.
const FIXED_BYTES: usize = 1 + 32 + 32 + 16;
/// The longest relay address a code can carry.
pub const MAX_RELAY_BYTES: usize = 120;
/// What the drawn size (version 6, level L) leaves for the relay's address, or
/// for the port and the addresses.
pub const MAX_DRAWN_BYTES: usize = 43;
pub const MAX_ADDRESSES: usize = 4;

#[derive(Debug, Clone)]
pub struct PairingCode {
    pub deck_key: DeckKey,
    pub endpoint: EndpointId,
    pub secret: Secret<16>,
    pub reach: Reach,
}

/// Where the phone finds the deck.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reach {
    Relay(String),
    Direct { port: u16, addresses: Vec<IpAddr> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum QrError {
    #[error("this is not a pairing code of DOT Deck")]
    NotACode,
    #[error("the code is damaged or not whole")]
    Damaged,
    /// A kind a newer deck makes.
    #[error("update DOT Deck on this phone")]
    UpdateApp,
    #[error("the address does not fit a code")]
    Address,
}

impl PairingCode {
    pub fn to_text(&self) -> Result<String, QrError> {
        let (kind, reach) = match &self.reach {
            Reach::Relay(relay) if relay_ok(relay.as_bytes()) => {
                (RELAY, relay.clone().into_bytes())
            }
            Reach::Direct { port, addresses } if *port != 0 => {
                let bytes = direct_bytes(*port, addresses);
                if addresses.is_empty()
                    || addresses.len() > MAX_ADDRESSES
                    || bytes.len() > MAX_DRAWN_BYTES
                {
                    return Err(QrError::Address);
                }
                (DIRECT, bytes)
            }
            _ => return Err(QrError::Address),
        };
        let mut bytes = vec![kind];
        bytes.extend_from_slice(&self.deck_key.0);
        bytes.extend_from_slice(&self.endpoint.0);
        bytes.extend_from_slice(self.secret.expose());
        bytes.extend_from_slice(&reach);
        Ok(format!("{START}{}", base45_encode(&bytes)))
    }

    pub fn from_text(text: &str) -> Result<Self, QrError> {
        let text = text.strip_prefix(START).ok_or(QrError::NotACode)?;
        let text = text.as_bytes();
        // The kind alone first: a newer one may be longer than what follows
        // allows, and the answer to it is to update the app.
        let first = base45_decode(&text[..text.len().min(3)]).ok_or(QrError::Damaged)?;
        let longest = match first.first() {
            Some(&RELAY) => MAX_RELAY_BYTES,
            Some(&DIRECT) => MAX_DRAWN_BYTES,
            Some(_) => return Err(QrError::UpdateApp),
            None => return Err(QrError::Damaged),
        };
        // Two bytes are three characters, and a last single one is two.
        if text.len() > (FIXED_BYTES + longest).div_ceil(2) * 3 {
            return Err(QrError::Damaged);
        }
        let bytes = base45_decode(text).ok_or(QrError::Damaged)?;
        let mut rest = bytes.as_slice();
        let [kind] = take(&mut rest)?;
        Ok(Self {
            deck_key: crate::value::Bytes(take(&mut rest)?),
            endpoint: crate::value::Bytes(take(&mut rest)?),
            secret: Secret::new(take(&mut rest)?),
            reach: if kind == RELAY {
                if !relay_ok(rest) {
                    return Err(QrError::Damaged);
                }
                let relay = String::from_utf8(rest.to_vec()).map_err(|_| QrError::Damaged)?;
                Reach::Relay(relay)
            } else {
                read_direct(rest)?
            },
        })
    }
}

/// The first of `addresses`, in their order, that a code can carry.
pub fn fitting(addresses: &[IpAddr]) -> &[IpAddr] {
    let mut count = addresses.len().min(MAX_ADDRESSES);
    while direct_bytes(0, &addresses[..count]).len() > MAX_DRAWN_BYTES {
        count -= 1;
    }
    &addresses[..count]
}

fn relay_ok(relay: &[u8]) -> bool {
    (1..=MAX_RELAY_BYTES).contains(&relay.len()) && relay.iter().all(u8::is_ascii_graphic)
}

fn direct_bytes(port: u16, addresses: &[IpAddr]) -> Vec<u8> {
    let mut out = port.to_be_bytes().to_vec();
    for address in addresses {
        match address {
            IpAddr::V4(v4) => {
                out.push(4);
                out.extend_from_slice(&v4.octets());
            }
            IpAddr::V6(v6) => {
                out.push(6);
                out.extend_from_slice(&v6.octets());
            }
        }
    }
    out
}

fn read_direct(mut rest: &[u8]) -> Result<Reach, QrError> {
    if rest.len() > MAX_DRAWN_BYTES {
        return Err(QrError::Damaged);
    }
    let port = u16::from_be_bytes(take(&mut rest)?);
    let mut addresses = Vec::new();
    while !rest.is_empty() {
        addresses.push(match take(&mut rest)? {
            [4] => IpAddr::from(Ipv4Addr::from(take::<4>(&mut rest)?)),
            [6] => IpAddr::from(Ipv6Addr::from(take::<16>(&mut rest)?)),
            _ => return Err(QrError::Damaged),
        });
    }
    if port == 0 || addresses.is_empty() || addresses.len() > MAX_ADDRESSES {
        return Err(QrError::Damaged);
    }
    Ok(Reach::Direct { port, addresses })
}

fn take<const N: usize>(rest: &mut &[u8]) -> Result<[u8; N], QrError> {
    let (first, after) = rest.split_first_chunk().ok_or(QrError::Damaged)?;
    *rest = after;
    Ok(*first)
}

/// RFC 9285, table 1.
const ALPHABET: &[u8; 45] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";

/// RFC 9285, section 4: two bytes in three characters, the lowest first, and a
/// last single byte in two.
pub(crate) fn base45_encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    for pair in bytes.chunks(2) {
        let (mut number, characters) = match *pair {
            [a, b] => (usize::from(a) * 256 + usize::from(b), 3),
            [a] => (usize::from(a), 2),
            _ => unreachable!("chunks(2) gives one or two"),
        };
        for _ in 0..characters {
            out.push(char::from(ALPHABET[number % 45]));
            number /= 45;
        }
    }
    out
}

/// `None` for a character outside the alphabet, a single last character, or a
/// group above what its bytes can hold (RFC 9285, section 6).
pub(crate) fn base45_decode(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for group in text.chunks(3) {
        let mut number = 0;
        for character in group.iter().rev() {
            number = number * 45 + ALPHABET.iter().position(|a| a == character)?;
        }
        match group.len() {
            3 => out.extend_from_slice(&u16::try_from(number).ok()?.to_be_bytes()),
            2 => out.push(u8::try_from(number).ok()?),
            _ => return None,
        }
    }
    Some(out)
}
