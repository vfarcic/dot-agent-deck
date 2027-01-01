//! The values messages are made of. Each refuses, while it is read, what the
//! contract does not allow.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::value::RawValue;

/// A value the contract does not allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Invalid(pub &'static str);

/// Base64url without padding. The engine refuses padding and a last character
/// with bits that stand for nothing, so each value has one spelling.
fn decode(text: &str) -> Result<Vec<u8>, Invalid> {
    URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|_| Invalid("not base64url without padding"))
}

fn decode_exact<const N: usize>(text: &str) -> Result<[u8; N], Invalid> {
    decode(text)?
        .try_into()
        .map_err(|_| Invalid("a wrong number of bytes"))
}

/// Exactly `N` bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Bytes<const N: usize>(pub [u8; N]);

pub type SessionId = Bytes<32>;
pub type Challenge = Bytes<32>;
pub type Digest = Bytes<32>;
pub type PhoneId = Bytes<16>;
pub type KeyId = Bytes<16>;
pub type MessageId = Bytes<16>;
/// A bare Ed25519 public key.
pub type DeckKey = Bytes<32>;
pub type EndpointId = Bytes<32>;

impl<const N: usize> fmt::Debug for Bytes<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&URL_SAFE_NO_PAD.encode(self.0))
    }
}

impl<const N: usize> Serialize for Bytes<N> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&URL_SAFE_NO_PAD.encode(self.0))
    }
}

impl<'de, const N: usize> Deserialize<'de> for Bytes<N> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        decode_exact(&text).map(Self).map_err(de::Error::custom)
    }
}

/// `N` bytes that whoever holds them can use: the code's one-time secret, a
/// notification key, the push service's capabilities. `Debug` does not show
/// them, and there is no `==`: compare them in constant time.
#[derive(Clone)]
pub struct Secret<const N: usize>([u8; N]);

impl<const N: usize> Secret<N> {
    pub fn new(bytes: [u8; N]) -> Self {
        Self(bytes)
    }

    pub fn expose(&self) -> &[u8; N] {
        &self.0
    }
}

impl<const N: usize> fmt::Debug for Secret<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("(secret)")
    }
}

impl<const N: usize> Serialize for Secret<N> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        Bytes(self.0).serialize(s)
    }
}

impl<'de, const N: usize> Deserialize<'de> for Secret<N> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Bytes::deserialize(d).map(|bytes| Self(bytes.0))
    }
}

/// A P-256 public key as an uncompressed point. This checks only the form;
/// whether the point is on the curve is checked by whoever verifies a
/// signature with it, and nothing else may be done with an unverified one.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Point([u8; 65]);

impl Point {
    pub fn new(bytes: [u8; 65]) -> Result<Self, Invalid> {
        if bytes[0] == 4 {
            Ok(Self(bytes))
        } else {
            Err(Invalid("not an uncompressed point"))
        }
    }

    pub fn as_bytes(&self) -> &[u8; 65] {
        &self.0
    }
}

impl fmt::Debug for Point {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&Bytes(self.0), f)
    }
}

impl Serialize for Point {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        Bytes(self.0).serialize(s)
    }
}

impl<'de> Deserialize<'de> for Point {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::new(Bytes::deserialize(d)?.0).map_err(de::Error::custom)
    }
}

/// An ECDSA signature over P-256 in DER, at most 72 bytes. Whether it is DER
/// and right is checked by verifying it. A signature can be rewritten into a
/// second valid one, so never recognise a repeat by these bytes.
#[derive(Clone)]
pub struct Signature(Vec<u8>);

impl Signature {
    pub const MAX_BYTES: usize = 72;

    pub fn new(der: Vec<u8>) -> Result<Self, Invalid> {
        if (1..=Self::MAX_BYTES).contains(&der.len()) {
            Ok(Self(der))
        } else {
            Err(Invalid("not the length of a signature"))
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&URL_SAFE_NO_PAD.encode(&self.0))
    }
}

impl Serialize for Signature {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&URL_SAFE_NO_PAD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Signature {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        decode(&text).and_then(Self::new).map_err(de::Error::custom)
    }
}

/// A whole number of at most 2^53, which JavaScript can hold exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Number(u64);

impl Number {
    pub const MAX: u64 = 1 << 53;

    pub fn new(value: u64) -> Result<Self, Invalid> {
        if value <= Self::MAX {
            Ok(Self(value))
        } else {
            Err(Invalid("a number above 2^53"))
        }
    }

    pub fn get(self) -> u64 {
        self.0
    }
}

impl From<u32> for Number {
    fn from(value: u32) -> Self {
        Self(value.into())
    }
}

impl Serialize for Number {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for Number {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::new(u64::deserialize(d)?).map_err(de::Error::custom)
    }
}

macro_rules! text {
    ($(#[$doc:meta])* $name:ident, $min:ident, $max:ident, $fits:expr) => {
        $(#[$doc])*
        #[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name<const $min: usize, const $max: usize>(String);

        impl<const $min: usize, const $max: usize> $name<$min, $max> {
            pub fn new(text: impl Into<String>) -> Result<Self, Invalid> {
                let text = text.into();
                let fits: fn(&str) -> usize = $fits;
                if ($min..=$max).contains(&fits(&text)) {
                    Ok(Self(text))
                } else {
                    Err(Invalid("a text that is too short or too long"))
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        /// Only how long it is: a log is no place for what a person wrote or an
        /// agent said.
        impl<const $min: usize, const $max: usize> fmt::Debug for $name<$min, $max> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "(text, {} bytes)", self.0.len())
            }
        }

        impl<'de, const $min: usize, const $max: usize> Deserialize<'de> for $name<$min, $max> {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                Self::new(String::deserialize(d)?).map_err(de::Error::custom)
            }
        }
    };
}

text!(
    /// A text of `MIN` to `MAX` characters.
    Chars,
    MIN,
    MAX,
    |text| text.chars().count()
);
text!(
    /// A text of `MIN` to `MAX` bytes of UTF-8.
    Utf8,
    MIN,
    MAX,
    str::len
);

/// The daemon's own id, new at each start.
pub type Instance = Utf8<1, 128>;

macro_rules! ascii {
    ($(#[$doc:meta])* $name:ident, $length:expr, $allowed:expr) => {
        $(#[$doc])*
        #[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn new(text: impl Into<String>) -> Result<Self, Invalid> {
                let text = text.into();
                let allowed: fn(&u8) -> bool = $allowed;
                if ($length).contains(&text.len()) && text.as_bytes().iter().all(allowed) {
                    Ok(Self(text))
                } else {
                    Err(Invalid("not an id"))
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                Self::new(String::deserialize(d)?).map_err(de::Error::custom)
            }
        }
    };
}

ascii!(
    /// Names one agent instance. Opaque to the phone.
    AgentToken,
    1..=64,
    u8::is_ascii_graphic
);
ascii!(
    /// Names one pending question.
    QuestionId,
    1..=128,
    |c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')
);
ascii!(
    /// The six digits both sides show while pairing.
    Digits,
    6..=6,
    u8::is_ascii_digit
);

impl fmt::Debug for AgentToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for QuestionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Whoever reads them could pass for the phone that is pairing.
impl fmt::Debug for Digits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("(digits)")
    }
}

impl AgentToken {
    /// The token of the agent that `agent_id` names in the pane `pane_id` of
    /// the daemon `instance`: another agent in the same pane, or the same one
    /// after a restart of the daemon, has another.
    pub fn of(instance: &str, pane_id: &str, agent_id: &str) -> Self {
        use sha2::Digest as _;
        let mut bytes = Vec::new();
        for part in ["dot-deck phone agent v1", instance, pane_id, agent_id] {
            crate::put(&mut bytes, part.as_bytes());
        }
        Self(URL_SAFE_NO_PAD.encode(&sha2::Sha256::digest(&bytes)[..16]))
    }
}

/// For an optional field: what is there has to be a value, so `null` is
/// refused. A missing field is `None` through `#[serde(default)]`.
pub(crate) fn present<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(d).map(Some)
}

/// At most `MAX` entries, whether it was read or made here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct List<const MAX: usize, T>(Vec<T>);

impl<const MAX: usize, T> List<MAX, T> {
    pub fn new(entries: Vec<T>) -> Result<Self, Invalid> {
        if entries.len() <= MAX {
            Ok(Self(entries))
        } else {
            Err(Invalid("too many entries"))
        }
    }
}

impl<const MAX: usize, T> std::ops::Deref for List<MAX, T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.0
    }
}

/// Changes entries, never how many there are.
impl<const MAX: usize, T> std::ops::DerefMut for List<MAX, T> {
    fn deref_mut(&mut self) -> &mut [T] {
        &mut self.0
    }
}

impl<'de, const MAX: usize, T: Deserialize<'de>> Deserialize<'de> for List<MAX, T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Entries<const MAX: usize, T>(std::marker::PhantomData<T>);

        impl<'de, const MAX: usize, T: Deserialize<'de>> de::Visitor<'de> for Entries<MAX, T> {
            type Value = Vec<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "at most {MAX} entries")
            }

            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = seq.next_element()? {
                    // Before the next one is read.
                    if entries.len() == MAX {
                        return Err(de::Error::invalid_length(MAX + 1, &self));
                    }
                    entries.push(entry);
                }
                Ok(entries)
            }
        }

        d.deserialize_seq(Entries::<MAX, T>(std::marker::PhantomData))
            .map(Self)
    }
}

/// JSON that passes through unread, whatever is in it. `Debug` shows only how
/// long it is.
#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Raw(pub Box<RawValue>);

impl fmt::Debug for Raw {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "(JSON, {} bytes)", self.0.get().len())
    }
}

pub(crate) fn is_false(value: &bool) -> bool {
    !value
}
