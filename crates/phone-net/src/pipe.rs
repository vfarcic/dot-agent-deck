//! What goes through the two pipes between the daemon and `phone-net`.
//!
//! A frame is a kind (`u8`), a stream (`u32`), the length of the payload
//! (`u32`), and the payload; numbers are big-endian. Each side treats what it
//! reads as hostile: the length is checked before anything is allocated for
//! it, and a frame that is not exactly as described here is an error, after
//! which nothing more can be read.
//!
//! The daemon first sends [`Lockdown`], which holds no secret: it is read
//! before the process is locked down. [`Start`], with the key, waits in the
//! pipe until after it. These are JSON, and an unknown, missing or repeated
//! field is an error. What the process sends back has numbers, a fixed set of
//! values and the bytes of a stream, and no text.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::{Applied, Tcp};

/// The longest payload.
pub const MAX_PAYLOAD: usize = 16 * 1024;
/// Streams at one time.
pub const MAX_STREAMS: usize = 32;
/// Those of them for somebody who is not paired, while a code is open.
pub const MAX_CANDIDATE_STREAMS: usize = 1;
/// Bytes of a stream, each way, that the other side has not taken yet.
pub const MAX_UNACKNOWLEDGED: u32 = 256 * 1024;
/// Entries in each list of [`Start`].
pub const MAX_RELAYS: usize = 4;
pub const MAX_ADDRESSES: usize = 16;
/// As many fit into one frame.
pub const MAX_PHONES: usize = 200;

const HEADER: usize = 9;

#[derive(Debug, thiserror::Error)]
pub enum PipeError {
    /// The other side is gone. This is how the daemon ends `phone-net`.
    #[error("the pipe was closed")]
    Closed,
    #[error("the pipe failed: {0}")]
    Io(io::Error),
    /// Not one of the frames that this side may get.
    #[error("a frame that is not allowed")]
    Malformed,
}

impl From<io::Error> for PipeError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            ErrorKind::UnexpectedEof | ErrorKind::BrokenPipe => Self::Closed,
            _ => Self::Io(error),
        }
    }
}

/// What the process has to know for its lockdown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lockdown {
    /// The deck's state directory. The self-check tries to open it.
    pub state_dir: PathBuf,
    /// The relay's TCP port. `None` is direct mode, which needs no TCP.
    #[serde(deserialize_with = "present")]
    pub relay_port: Option<u16>,
}

/// An iroh id or key: 32 bytes, and 64 hexadecimal digits in the frame.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Id(pub [u8; 32]);

/// The secret half of the deck's iroh key. It is not printed.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Key(Id);

/// What the process does once it is locked down.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub key: Key,
    pub network: Network,
    pub admit: Admit,
}

/// How phones reach this computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum Network {
    Relay {
        /// Each at the TCP port that [`Lockdown`] named.
        relays: Vec<Relay>,
        /// This computer's own addresses, for a direct path beside the relay.
        /// The locked-down process cannot ask the system for them.
        local: Vec<IpAddr>,
    },
    /// No relay. It listens at these and at nothing else.
    Direct { listen: Vec<SocketAddr> },
}

/// The daemon looks the name up, because the locked-down process reads no
/// configuration of the system and follows none of its changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relay {
    /// `https://name` or `https://name:port`. Without TLS it is `http`, for
    /// the relay that tests start.
    pub url: String,
    /// Empty while the name cannot be looked up, as without a network.
    pub addresses: Vec<IpAddr>,
}

/// What a changed network means for [`Network::Relay`]: both lists in full, as
/// they are now. The daemon has to watch for it, because iroh cannot: its
/// route monitor is refused, and the list of interfaces is always empty here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Moved {
    /// Those of `Start`, with the addresses that their names have now.
    pub relays: Vec<Relay>,
    pub local: Vec<IpAddr>,
}

/// Who may connect. It decides nothing but that: the daemon goes by the key
/// that a phone proves inside TLS.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Admit {
    /// The iroh ids of the phones, revoked and ended ones too, so that they
    /// can be told.
    pub phones: Vec<Id>,
    /// Whether a pairing code is open, and so a stranger may connect.
    pub code_open: bool,
}

/// From the daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToChild {
    /// The first frame, and only that.
    Lockdown(Lockdown),
    /// The second frame, and only that.
    Start(Start),
    /// At any time after `Start`. It replaces the one before.
    Admit(Admit),
    /// This computer's network changed. Only in relay mode: one without a
    /// relay listens at chosen addresses, and starts again where those change.
    Moved(Moved),
    Data {
        stream: u32,
        bytes: Vec<u8>,
    },
    Close {
        stream: u32,
        why: Close,
    },
    /// So many bytes of the stream were taken, and as many more may come.
    Credit {
        stream: u32,
        bytes: u32,
    },
}

/// From `phone-net`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FromChild {
    /// It is locked down, has checked that, and can be reached.
    Ready(Applied),
    /// A phone opened a stream. The number is new.
    Open {
        stream: u32,
    },
    Data {
        stream: u32,
        bytes: Vec<u8>,
    },
    Close {
        stream: u32,
        why: Close,
    },
    Credit {
        stream: u32,
        bytes: u32,
    },
    Stats(Stats),
}

/// Why a stream ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Close {
    /// Everything was sent.
    Finished = 1,
    /// The connection or the stream broke off.
    Broken = 2,
    /// It went over one of the limits.
    Limit = 3,
    /// Something took too long.
    Timeout = 4,
}

/// How the process is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Whether a relay is connected. False without one.
    pub relay_connected: bool,
    /// Connections whose bytes go straight to the phone now.
    pub direct: u16,
    /// Connections whose bytes go through the relay now.
    pub relayed: u16,
}

mod kind {
    pub const LOCKDOWN: u8 = 1;
    pub const START: u8 = 2;
    pub const ADMIT: u8 = 3;
    pub const MOVED: u8 = 4;
    pub const READY: u8 = 5;
    pub const OPEN: u8 = 6;
    pub const DATA: u8 = 7;
    pub const CLOSE: u8 = 8;
    pub const CREDIT: u8 = 9;
    pub const STATS: u8 = 10;
}

/// One direction: [`ToChild`] or [`FromChild`].
pub trait Frame: Sized + sealed::Parts {}
impl Frame for ToChild {}
impl Frame for FromChild {}

mod sealed {
    use super::PipeError;

    pub trait Parts: Sized {
        /// The kind, the stream and the payload.
        fn parts(&self) -> Result<(u8, u32, Vec<u8>), PipeError>;
        /// The shortest and the longest payload of a kind.
        fn sizes(kind: u8) -> Option<(usize, usize)>;
        fn read(kind: u8, stream: u32, payload: Vec<u8>) -> Option<Self>;
    }
}

/// Reads one frame and not a byte more.
pub fn read<F: Frame>(from: &mut impl Read) -> Result<F, PipeError> {
    let mut header = [0; HEADER];
    from.read_exact(&mut header)?;
    let (kind, stream, length) = checked::<F>(header)?;
    let mut payload = vec![0; length];
    from.read_exact(&mut payload)?;
    F::read(kind, stream, payload).ok_or(PipeError::Malformed)
}

/// As [`read`]. When it is dropped before it is done, part of a frame is lost,
/// so it must not be a branch of a `select!`.
pub async fn read_async<F: Frame>(from: &mut (impl AsyncRead + Unpin)) -> Result<F, PipeError> {
    let mut header = [0; HEADER];
    from.read_exact(&mut header).await?;
    let (kind, stream, length) = checked::<F>(header)?;
    let mut payload = vec![0; length];
    from.read_exact(&mut payload).await?;
    F::read(kind, stream, payload).ok_or(PipeError::Malformed)
}

/// A frame over a limit is [`PipeError::Malformed`], and nothing is written.
pub fn write<F: Frame>(to: &mut impl Write, frame: &F) -> Result<(), PipeError> {
    Ok(to.write_all(&bytes(frame)?)?)
}

/// As [`write`], and as [`read_async`] when it is dropped early.
pub async fn write_async<F: Frame>(
    to: &mut (impl AsyncWrite + Unpin),
    frame: &F,
) -> Result<(), PipeError> {
    Ok(to.write_all(&bytes(frame)?).await?)
}

/// What the header announces, if such a frame is allowed.
fn checked<F: Frame>(header: [u8; HEADER]) -> Result<(u8, u32, usize), PipeError> {
    let number = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().expect("4 bytes"));
    let (kind, stream, length) = (header[0], number(1), number(5) as usize);
    let (least, most) = F::sizes(kind).ok_or(PipeError::Malformed)?;
    let of_a_stream = matches!(kind, kind::OPEN | kind::DATA | kind::CLOSE | kind::CREDIT);
    if length < least || length > most || of_a_stream != (stream != 0) {
        return Err(PipeError::Malformed);
    }
    Ok((kind, stream, length))
}

/// Checked as the other side will, so that a mistake shows here.
fn bytes<F: Frame>(frame: &F) -> Result<Vec<u8>, PipeError> {
    let (kind, stream, payload) = frame.parts()?;
    let length = u32::try_from(payload.len()).map_err(|_| PipeError::Malformed)?;
    let mut all = Vec::with_capacity(HEADER + payload.len());
    all.push(kind);
    all.extend(stream.to_be_bytes());
    all.extend(length.to_be_bytes());
    checked::<F>(all[..].try_into().expect("the header"))?;
    all.extend(&payload);
    F::read(kind, stream, payload).ok_or(PipeError::Malformed)?;
    Ok(all)
}

impl sealed::Parts for ToChild {
    fn parts(&self) -> Result<(u8, u32, Vec<u8>), PipeError> {
        Ok(match self {
            Self::Lockdown(lockdown) => (kind::LOCKDOWN, 0, json(lockdown)?),
            Self::Start(start) => (kind::START, 0, json(start)?),
            Self::Admit(admit) => (kind::ADMIT, 0, json(admit)?),
            Self::Moved(moved) => (kind::MOVED, 0, json(moved)?),
            Self::Data { stream, bytes } => (kind::DATA, *stream, bytes.clone()),
            Self::Close { stream, why } => (kind::CLOSE, *stream, vec![*why as u8]),
            Self::Credit { stream, bytes } => (kind::CREDIT, *stream, bytes.to_be_bytes().into()),
        })
    }

    fn sizes(kind: u8) -> Option<(usize, usize)> {
        match kind {
            kind::LOCKDOWN | kind::START | kind::ADMIT | kind::MOVED => Some((2, MAX_PAYLOAD)),
            _ => of_both(kind),
        }
    }

    fn read(kind: u8, stream: u32, payload: Vec<u8>) -> Option<Self> {
        Some(match kind {
            kind::LOCKDOWN => Self::Lockdown(from_json(&payload)?),
            kind::START => {
                let start: Start = from_json(&payload)?;
                let fits = match &start.network {
                    Network::Relay { relays, local } => {
                        relays_fit(relays) && local.len() <= MAX_ADDRESSES
                    }
                    Network::Direct { listen } => (1..=MAX_ADDRESSES).contains(&listen.len()),
                };
                (fits && start.admit.fits()).then_some(Self::Start(start))?
            }
            kind::ADMIT => {
                let admit: Admit = from_json(&payload)?;
                admit.fits().then_some(Self::Admit(admit))?
            }
            kind::MOVED => {
                let moved: Moved = from_json(&payload)?;
                let fits = relays_fit(&moved.relays) && moved.local.len() <= MAX_ADDRESSES;
                fits.then_some(Self::Moved(moved))?
            }
            kind::DATA => Self::Data {
                stream,
                bytes: payload,
            },
            kind::CLOSE => Self::Close {
                stream,
                why: Close::read(&payload)?,
            },
            kind::CREDIT => Self::Credit {
                stream,
                bytes: credit(&payload)?,
            },
            _ => return None,
        })
    }
}

impl sealed::Parts for FromChild {
    fn parts(&self) -> Result<(u8, u32, Vec<u8>), PipeError> {
        Ok(match self {
            Self::Ready(Applied { landlock, tcp }) => {
                let tcp = match tcp {
                    Tcp::Refused => 1,
                    Tcp::RelayPort => 2,
                    Tcp::AnyPort => 3,
                };
                (kind::READY, 0, vec![*landlock, tcp])
            }
            Self::Open { stream } => (kind::OPEN, *stream, vec![]),
            Self::Data { stream, bytes } => (kind::DATA, *stream, bytes.clone()),
            Self::Close { stream, why } => (kind::CLOSE, *stream, vec![*why as u8]),
            Self::Credit { stream, bytes } => (kind::CREDIT, *stream, bytes.to_be_bytes().into()),
            Self::Stats(stats) => {
                let mut payload = vec![stats.relay_connected.into()];
                payload.extend(stats.direct.to_be_bytes());
                payload.extend(stats.relayed.to_be_bytes());
                (kind::STATS, 0, payload)
            }
        })
    }

    fn sizes(kind: u8) -> Option<(usize, usize)> {
        match kind {
            kind::READY => Some((2, 2)),
            kind::OPEN => Some((0, 0)),
            kind::STATS => Some((5, 5)),
            _ => of_both(kind),
        }
    }

    fn read(kind: u8, stream: u32, payload: Vec<u8>) -> Option<Self> {
        Some(match (kind, &payload[..]) {
            (kind::READY, [landlock, tcp]) => Self::Ready(Applied {
                landlock: *landlock,
                tcp: match tcp {
                    1 => Tcp::Refused,
                    2 => Tcp::RelayPort,
                    3 => Tcp::AnyPort,
                    _ => return None,
                },
            }),
            (kind::OPEN, []) => Self::Open { stream },
            (kind::DATA, _) => Self::Data {
                stream,
                bytes: payload,
            },
            (kind::CLOSE, why) => Self::Close {
                stream,
                why: Close::read(why)?,
            },
            (kind::CREDIT, bytes) => Self::Credit {
                stream,
                bytes: credit(bytes)?,
            },
            (kind::STATS, [connected @ 0..=1, a, b, c, d]) => Self::Stats(Stats {
                relay_connected: *connected == 1,
                direct: u16::from_be_bytes([*a, *b]),
                relayed: u16::from_be_bytes([*c, *d]),
            }),
            _ => return None,
        })
    }
}

/// The kinds that go both ways.
fn of_both(kind: u8) -> Option<(usize, usize)> {
    match kind {
        kind::DATA => Some((1, MAX_PAYLOAD)),
        kind::CLOSE => Some((1, 1)),
        kind::CREDIT => Some((4, 4)),
        _ => None,
    }
}

fn credit(payload: &[u8]) -> Option<u32> {
    let bytes = u32::from_be_bytes(payload.try_into().ok()?);
    (1..=MAX_UNACKNOWLEDGED).contains(&bytes).then_some(bytes)
}

fn relays_fit(relays: &[Relay]) -> bool {
    (1..=MAX_RELAYS).contains(&relays.len())
        && relays.iter().all(|r| r.addresses.len() <= MAX_ADDRESSES)
}

fn json(value: &impl Serialize) -> Result<Vec<u8>, PipeError> {
    serde_json::to_vec(value).map_err(|_| PipeError::Malformed)
}

fn from_json<'a, T: Deserialize<'a>>(payload: &'a [u8]) -> Option<T> {
    serde_json::from_slice(payload).ok()
}

/// serde takes an `Option` that is not there for `None`.
fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    from: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(from)
}

impl Admit {
    fn fits(&self) -> bool {
        self.phones.len() <= MAX_PHONES
    }
}

impl Close {
    fn read(payload: &[u8]) -> Option<Self> {
        [Self::Finished, Self::Broken, Self::Limit, Self::Timeout]
            .into_iter()
            .find(|why| payload == [*why as u8])
    }
}

impl Key {
    pub fn new(bytes: [u8; 32]) -> Self {
        Self(Id(bytes))
    }

    pub(crate) fn bytes(&self) -> &[u8; 32] {
        &self.0.0
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key")
    }
}

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl std::fmt::Debug for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self}")
    }
}

impl Serialize for Id {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        // The error must not hold the text, which can be the key.
        let wrong = || serde::de::Error::custom("not 64 lower-case hexadecimal digits");
        let text = <std::borrow::Cow<'_, str>>::deserialize(from)?;
        let digit = |digit: u8| match digit {
            b'0'..=b'9' => Some(digit - b'0'),
            b'a'..=b'f' => Some(digit - b'a' + 10),
            _ => None,
        };
        let mut bytes = [0; 32];
        if text.len() != 64 {
            return Err(wrong());
        }
        for (byte, pair) in bytes.iter_mut().zip(text.as_bytes().as_chunks::<2>().0) {
            let both = digit(pair[0]).zip(digit(pair[1]));
            let (high, low) = both.ok_or_else(wrong)?;
            *byte = high << 4 | low;
        }
        Ok(Self(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relay() -> Relay {
        Relay {
            url: "https://relay.example".to_owned(),
            addresses: vec!["192.0.2.1".parse().unwrap()],
        }
    }

    fn start() -> Start {
        Start {
            key: Key::new([7; 32]),
            network: Network::Relay {
                relays: vec![relay()],
                local: vec!["2001:db8::1".parse().unwrap()],
            },
            admit: Admit {
                phones: vec![Id([0xab; 32])],
                code_open: true,
            },
        }
    }

    fn to_child() -> Vec<ToChild> {
        vec![
            ToChild::Lockdown(Lockdown {
                state_dir: "/a b/c".into(),
                relay_port: Some(443),
            }),
            ToChild::Lockdown(Lockdown {
                state_dir: "/a".into(),
                relay_port: None,
            }),
            ToChild::Start(start()),
            ToChild::Start(Start {
                network: Network::Direct {
                    listen: vec!["10.0.0.1:47821".parse().unwrap()],
                },
                ..start()
            }),
            ToChild::Admit(Admit::default()),
            ToChild::Moved(Moved {
                relays: vec![relay()],
                local: vec![],
            }),
            ToChild::Data {
                stream: 1,
                bytes: vec![9; MAX_PAYLOAD],
            },
            ToChild::Close {
                stream: u32::MAX,
                why: Close::Timeout,
            },
            ToChild::Credit {
                stream: 2,
                bytes: MAX_UNACKNOWLEDGED,
            },
        ]
    }

    fn from_child() -> Vec<FromChild> {
        vec![
            FromChild::Ready(Applied {
                landlock: 8,
                tcp: Tcp::RelayPort,
            }),
            FromChild::Open { stream: 1 },
            FromChild::Data {
                stream: 1,
                bytes: b"\x1b]0;".to_vec(),
            },
            FromChild::Close {
                stream: 1,
                why: Close::Finished,
            },
            FromChild::Credit {
                stream: 1,
                bytes: 1,
            },
            FromChild::Stats(Stats {
                relay_connected: true,
                direct: 1,
                relayed: 0x0203,
            }),
        ]
    }

    /// Each frame comes back as it was, one at a time from one pipe.
    fn round_trip<F: Frame + PartialEq + std::fmt::Debug>(frames: &[F]) {
        let (mut from, mut to) = io::pipe().unwrap();
        for pair in frames.windows(2) {
            write(&mut to, &pair[0]).unwrap();
            write(&mut to, &pair[1]).unwrap();
            assert_eq!(&read::<F>(&mut from).unwrap(), &pair[0]);
            assert_eq!(&read::<F>(&mut from).unwrap(), &pair[1]);
        }
        drop(to);
        assert!(matches!(read::<F>(&mut from), Err(PipeError::Closed)));
    }

    #[test]
    fn every_frame_reads_back() {
        round_trip(&to_child());
        round_trip(&from_child());
    }

    /// The secret must still be in the pipe when the process is locked down.
    #[test]
    fn reading_one_frame_leaves_the_next_one_in_the_pipe() {
        let (mut from, mut to) = io::pipe().unwrap();
        write(&mut to, &to_child()[0]).unwrap();
        let second = bytes(&ToChild::Start(start())).unwrap();
        to.write_all(&second).unwrap();
        read::<ToChild>(&mut from).unwrap();
        drop(to);
        let mut left = Vec::new();
        from.read_to_end(&mut left).unwrap();
        assert_eq!(left, second);
    }

    fn framed(kind: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
        let length = (payload.len() as u32).to_be_bytes();
        [&[kind][..], &stream.to_be_bytes(), &length, payload].concat()
    }

    fn refused<F: Frame + std::fmt::Debug>(bytes: &[u8], what: &str) {
        let got = read::<F>(&mut &bytes[..]);
        assert!(matches!(got, Err(PipeError::Malformed)), "{what}: {got:?}");
    }

    /// A reader that gives the header and fails the test when more is asked
    /// for: the length is refused before there is room for it.
    struct HeaderOnly(Option<[u8; HEADER]>);

    impl Read for HeaderOnly {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            let header = self.0.take().expect("the payload was asked for");
            into.copy_from_slice(&header);
            Ok(HEADER)
        }
    }

    #[test]
    fn a_length_over_the_limit_is_refused_before_the_payload() {
        for (kind, stream, length) in [
            (kind::LOCKDOWN, 0, MAX_PAYLOAD + 1),
            (kind::START, 0, u32::MAX as usize),
            (kind::DATA, 1, MAX_PAYLOAD + 1),
            (kind::DATA, 1, 0),
            (kind::CLOSE, 1, 2),
            (kind::CREDIT, 1, 5),
        ] {
            let mut header = framed(kind, stream, &[]);
            header[5..].copy_from_slice(&(length as u32).to_be_bytes());
            let mut from = HeaderOnly(Some(header.try_into().unwrap()));
            let got = read::<ToChild>(&mut from);
            assert!(matches!(got, Err(PipeError::Malformed)), "{kind}, {length}");
        }
        for (kind, length) in [(kind::READY, 3), (kind::STATS, 6), (kind::OPEN, 1)] {
            let stream = u32::from(kind == kind::OPEN);
            let mut header = framed(kind, stream, &[]);
            header[5..].copy_from_slice(&(length as u32).to_be_bytes());
            let mut from = HeaderOnly(Some(header.try_into().unwrap()));
            let got = read::<FromChild>(&mut from);
            assert!(matches!(got, Err(PipeError::Malformed)), "{kind}, {length}");
        }
    }

    #[test]
    fn a_frame_that_is_not_as_described_is_refused() {
        for kind in [0, kind::READY, kind::OPEN, kind::STATS, 11, 255] {
            refused::<ToChild>(&framed(kind, 0, b"{}"), "a kind for the daemon");
        }
        for kind in [0, kind::LOCKDOWN, kind::START, kind::ADMIT, kind::MOVED, 11] {
            refused::<FromChild>(&framed(kind, 0, b"{}"), "a kind for the process");
        }
        refused::<FromChild>(&framed(kind::READY, 1, &[1, 1]), "ready of a stream");
        refused::<FromChild>(&framed(kind::READY, 0, &[1, 4]), "another kind of TCP");
        refused::<FromChild>(&framed(kind::DATA, 0, b"a"), "data of no stream");
        refused::<FromChild>(&framed(kind::CLOSE, 1, &[0]), "no reason");
        refused::<FromChild>(&framed(kind::CLOSE, 1, &[5]), "another reason");
        refused::<FromChild>(&framed(kind::CREDIT, 1, &[0; 4]), "no credit");
        let more = (MAX_UNACKNOWLEDGED + 1).to_be_bytes();
        refused::<FromChild>(&framed(kind::CREDIT, 1, &more), "too much credit");
        refused::<FromChild>(&framed(kind::STATS, 0, &[2, 0, 0, 0, 0]), "not a truth");
        // And none of them can be written either.
        let too_long = ToChild::Data {
            stream: 1,
            bytes: vec![0; MAX_PAYLOAD + 1],
        };
        let mut nothing = Vec::new();
        assert!(write(&mut nothing, &too_long).is_err());
        assert!(nothing.is_empty());
    }

    /// Each place in each of the daemon's frames, with a field that is not
    /// known. The names are those of the lockdown's test controls.
    #[test]
    fn an_unknown_field_is_refused() {
        const CONTROLS: [&str; 7] = [
            "sandbox",
            "check",
            "rules",
            "landlock",
            "seccomp",
            "hole",
            "landlock_at_most",
        ];
        let mut places = 0;
        for frame in to_child() {
            let (kind, _, payload) = sealed::Parts::parts(&frame).unwrap();
            let Ok(text) = String::from_utf8(payload) else {
                continue;
            };
            if kind > kind::MOVED {
                continue;
            }
            for (at, _) in text.match_indices('{') {
                places += 1;
                let empty = text[at + 1..].starts_with('}');
                for name in CONTROLS {
                    for value in ["true", "null", "\"\"", "{}"] {
                        let comma = if empty { "" } else { "," };
                        let (before, after) = text.split_at(at + 1);
                        let changed = format!("{before}\"{name}\":{value}{comma}{after}");
                        refused::<ToChild>(&framed(kind, 0, changed.as_bytes()), &changed);
                    }
                }
            }
        }
        assert!(places >= 10, "only {places} places");
    }

    #[test]
    fn a_value_that_is_not_known_is_refused() {
        let frame = |frame: &ToChild| {
            let (kind, _, payload) = sealed::Parts::parts(frame).unwrap();
            (kind, String::from_utf8(payload).unwrap())
        };
        let lockdown = frame(&to_child()[0]);
        let start = frame(&to_child()[2]);
        let direct = frame(&to_child()[3]);
        let many = |item: &str, count: usize| vec![item; count].join(",");
        for ((kind, text), from, to) in [
            (&lockdown, ",\"relay_port\":443", String::new()),
            (&lockdown, "443", "65536".into()),
            (&lockdown, "443", "\"443\"".into()),
            (&lockdown, "443", "443,\"relay_port\":null".into()),
            (&lockdown, "}", "} {}".into()),
            (&start, "\"relay\":", "\"direct\":".into()),
            (&start, "\"relay\":", "\"anywhere\":".into()),
            (&start, "true", "1".into()),
            (&start, "0707", "07".into()),
            (&start, "0707", "g707".into()),
            (&start, "abab", "ABAB".into()),
            (&start, "192.0.2.1", "relay.example".into()),
            (
                &start,
                "\"192.0.2.1\"",
                many("\"192.0.2.1\"", MAX_ADDRESSES + 1),
            ),
            (
                &start,
                "\"2001:db8::1\"",
                many("\"::1\"", MAX_ADDRESSES + 1),
            ),
            (&direct, "\"10.0.0.1:47821\"", String::new()),
            (&direct, "10.0.0.1:47821", "10.0.0.1".into()),
        ] {
            assert_eq!(text.matches(from).count().min(1), 1, "{from} in {text}");
            let changed = text.replacen(from, &to, 1);
            refused::<ToChild>(&framed(*kind, 0, changed.as_bytes()), &changed);
        }
        refused::<ToChild>(
            &framed(kind::MOVED, 0, br#"{"relays":[],"local":[]}"#),
            "no relay",
        );
        let phones = vec![Id([1; 32]); MAX_PHONES + 1];
        let admit = ToChild::Admit(Admit {
            phones,
            code_open: false,
        });
        assert!(write(&mut Vec::new(), &admit).is_err());
    }

    #[test]
    fn the_largest_lists_fit_into_one_frame() {
        let admit = Admit {
            phones: vec![Id([1; 32]); MAX_PHONES],
            code_open: false,
        };
        write(&mut Vec::new(), &ToChild::Admit(admit.clone())).unwrap();
        let long = "2001:db8:1111:2222:3333:4444:5555:6666".parse().unwrap();
        let relay = Relay {
            url: format!("https://{}", "a".repeat(253)),
            addresses: vec![long; MAX_ADDRESSES],
        };
        // Not both at their largest: then it is an error when it is written.
        let start = Start {
            network: Network::Relay {
                relays: vec![relay; MAX_RELAYS],
                local: vec![long; MAX_ADDRESSES],
            },
            admit: Admit {
                phones: vec![Id([1; 32]); 100],
                code_open: true,
            },
            ..start()
        };
        write(&mut Vec::new(), &ToChild::Start(start)).unwrap();
    }

    #[test]
    fn the_key_is_not_printed() {
        let text = format!("{:?}", ToChild::Start(start()));
        assert!(text.contains("Key") && !text.contains("0707"), "{text}");
        let wrong = format!("\"{}\"", "7".repeat(63));
        let error = serde_json::from_str::<Key>(&wrong).unwrap_err().to_string();
        assert!(!error.contains("777"), "{error}");
    }
}
