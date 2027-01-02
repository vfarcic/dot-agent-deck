//! PRD #741 M5 — the remote transport: an app-managed `ssh -N -L` tunnel.
//!
//! DECISION 1 landed on **1A**: shell out to the system `ssh` and let the app
//! own a long-lived `-N -L` child, rather than link an in-process SSH client.
//! The measurement behind that is in the PRD and is not re-litigated here; what
//! matters for reading this file is the consequence. A remote deck is reached
//! through a **forwarded Unix socket on this filesystem**, and that socket is
//! the transport's private implementation detail:
//!
//! 1. It never becomes a [`crate::daemon_client::LocalEndpoint`]. That type is
//!    what `run_daemon_stop` takes, and over a forwarded socket the
//!    `SO_PEERCRED` pid is the local `ssh` client's — so a "stop the daemon"
//!    that reached it would tear the tunnel down and report that it had stopped
//!    a daemon. [`RemoteTunnel::connect_address`] returns a bare `&Path` for
//!    exactly the reason [`crate::daemon_client::Endpoint::connect_address`]
//!    does, and `grep -rn 'LocalEndpoint::at' src/` is the check that keeps it
//!    true.
//! 2. The local uid+mode trust check is never run against it. A `0o600` inode
//!    owned by us says only that the local `ssh` client created it; it says
//!    nothing about who answers on the far end. What decides whether the far
//!    end is the deck the user asked for is the **ssh host key** and **ssh user
//!    authentication** — and the part this module controls is that the host-key
//!    check is in force at all: `forced_options` pins
//!    `StrictHostKeyChecking=yes` through a generated config that wins on every
//!    hop, so a user's `~/.ssh/config` cannot turn it off underneath us. What
//!    this module does **not** control is which keys the user's `known_hosts`
//!    already trusts, or what their `ProxyCommand`/`Match exec`/`KnownHostsCommand`
//!    does on the way — see `forced_options`'s "what is not here" block for the
//!    enumerated residue.
//! 3. Its presence is never read as health. The socket exists because *we*
//!    created the tunnel, so `Path::exists` would answer "yes" for a tunnel
//!    whose far-end daemon died an hour ago. [`RemoteTunnel::health`] asks the
//!    **child process**, which is the only thing here that can go away on its
//!    own; and every socket name is unique per [`RemoteTunnel::open`], so no run
//!    ever adopts a socket some earlier run left behind.
//!
//! # Layout
//!
//! - **Validated ssh arguments** — [`Hostname`], [`SshUser`], [`KeyPath`],
//!   [`HostAlias`], [`RemoteSocketPath`]. Pure, cross-platform, and the shape
//!   [`crate::daemon_client::RemoteEndpoint`] is built from.
//! - **[`SshProgram`]** — the `ssh` binary, resolved by absolute path.
//! - **The tunnel** — Unix only, for the reason DECISION 1A already states:
//!   `-L` with a Unix socket on both ends has no Windows equivalent. The gap is
//!   a **compile-time absence** rather than a runtime refusal: there is no
//!   `RemoteTunnel` on Windows and no error variant standing in for one, because
//!   a variant nothing can construct is a claim the code does not keep. The
//!   `proxy-stdio` option (1B) is the Windows answer: its remote half is
//!   `dot-agent-deck daemon proxy-stdio` ([`crate::daemon_proxy_stdio`], PRD
//!   #164), and `remote test` ([`crate::remote_test`]) and the desktop app
//!   ([`crate::proxy_transport`]) use it when either end is Windows
//!   ([`proxy_command_args`]).

use std::fmt;
use std::num::NonZeroU16;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

// ---------------------------------------------------------------------------
// Validated ssh arguments
// ---------------------------------------------------------------------------

/// Shell metacharacters refused in **every** ssh argument this module accepts.
///
/// # Why this exists when `--` and `Command::arg` already protect the argv
///
/// They protect a different thing. `--` stops a value beginning with `-` being
/// read as an *option*, and `Command::arg` puts the value in `argv` without a
/// shell in between — both existing ssh call sites already do this correctly
/// ([`crate::remote::SystemSshExecutor::build_command`],
/// [`crate::connect::build_connect_command`]). Neither stops the value reaching
/// the user's own `~/.ssh/config`, where `ProxyCommand` and `LocalCommand`
/// interpolate `%h` (host) and `%r` (remote user) into a string that OpenSSH
/// then hands to a **local shell**. CVE-2023-51385 is that class, fixed in
/// OpenSSH 9.6 — and a bundled desktop app runs against whatever OpenSSH the
/// user has, which is not a version we choose. Refusing the bytes at the
/// boundary is independent of their OpenSSH version, which is the only property
/// available to us.
///
/// This list is belt-and-braces rather than the primary defence: every type
/// below validates against a **positive** charset, so a metacharacter is
/// already excluded by not being on the allow list. What the explicit list buys
/// is a *named* refusal — "shell metacharacter `$`" rather than "character not
/// allowed" — which is the difference between a user fixing their input and a
/// user filing a bug.
const SHELL_METACHARACTERS: &[u8] = br#"`$;&|<>()'"\"#;

/// Conservative upper bound on a Unix-domain socket path, in bytes.
///
/// `sun_path` is 108 bytes on Linux and **104** on macOS/BSD, in both cases
/// including the terminating NUL. 104 is the smaller of the two and is applied
/// to both ends of the forward: the local side because that is the address this
/// machine binds, and the remote side because we do not know the far host's OS
/// and a refusal here is worth far more than a `bind` failure buried in ssh's
/// stderr twenty seconds later.
pub const MAX_UNIX_SOCKET_PATH_BYTES: usize = 104;

/// Why a stored ssh argument was refused.
///
/// Every variant names the field, so a settings form can point at the row that
/// is wrong. No variant echoes a non-printable byte back at the reader: a
/// control byte or a non-ASCII byte is reported in hex, and only bytes that are
/// printable ASCII are quoted verbatim. An error message about hostile input
/// that renders the hostile input is not an improvement.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SshArgumentError {
    #[error("{field} must not be empty")]
    Empty { field: &'static str },
    #[error("{field} must not start with '-': ssh would read it as an option rather than a value")]
    LeadingDash { field: &'static str },
    #[error("{field} is {actual} bytes, over the {max}-byte limit")]
    TooLong {
        field: &'static str,
        actual: usize,
        max: usize,
    },
    #[error("{field} contains {what} at byte {offset}")]
    ForbiddenByte {
        field: &'static str,
        offset: usize,
        what: String,
    },
    #[error("{field} must be an absolute path starting with '/'")]
    NotAbsolute { field: &'static str },
    #[error(
        "{field} must be an absolute path ('/…', or 'C:\\…' on a Windows client) or a \
         home-relative path ('~/…')"
    )]
    NotAbsoluteOrTilde { field: &'static str },
    #[error("{field} opens with '[' so it must be a bracketed IPv6 literal ending in ']'")]
    UnclosedBracket { field: &'static str },
    #[error("{field} may only use ':' or '%' inside a bracketed IPv6 literal")]
    BareIpv6Separator { field: &'static str },
    #[error(
        "{field} has an empty part beside an '@': the UPN spelling is user@realm and both halves \
         must be present"
    )]
    EmptyAtSeparatedPart { field: &'static str },
    #[error(
        "{field} opens with '\\\\', so it must be a Windows named pipe: \\\\.\\pipe\\ and a name"
    )]
    NotANamedPipe { field: &'static str },
    #[error(
        "{field} is a named pipe whose name holds {what}: use printable ASCII without '\"', '%', \
         '!', '$', '`', '/' or a further '\\'"
    )]
    PipeNameByte { field: &'static str, what: String },
    /// The one value a `u16` can hold and a TCP port cannot. Its own variant
    /// rather than a `ForbiddenByte`, because [`SshPort`] validates a number
    /// and the other variants all describe bytes of text.
    #[error("the port must be between 1 and 65535: ssh refuses '-p 0'")]
    PortZero,
}

/// How one argument type is validated. Implemented per newtype so the rules are
/// readable as data rather than buried in a parser.
trait SshArgumentRules {
    /// The name this field is called in a refusal. Reads as a noun phrase.
    const FIELD: &'static str;
    /// Byte bound, applied before the value is scanned.
    const MAX_BYTES: usize;
    /// The **positive** charset. Everything not named here is refused.
    fn byte_allowed(byte: u8) -> bool;
    /// Structural rules the charset cannot express.
    fn check_shape(_value: &str) -> Result<(), SshArgumentError> {
        Ok(())
    }
    /// A byte of [`SHELL_METACHARACTERS`] this field takes anyway, because it
    /// is the field's own syntax rather than shell syntax. Only [`KeyPath`] on
    /// a Windows client has one: `\`, the separator of a native path.
    fn metacharacter_allowed(_byte: u8) -> bool {
        false
    }
}

/// Describe one refused byte without letting it reach the reader's terminal.
/// `pub(crate)` so [`crate::deck_list`]'s key-path check names a byte the same
/// way every other field's refusal does.
pub(crate) fn describe_byte(byte: u8) -> String {
    match byte {
        0 => "a NUL byte".to_string(),
        b if b.is_ascii_whitespace() => format!("ASCII whitespace (0x{b:02x})"),
        b if b.is_ascii_control() || b == 0x7f => format!("a control byte (0x{b:02x})"),
        b if !b.is_ascii() => format!("a non-ASCII byte (0x{b:02x})"),
        b if SHELL_METACHARACTERS.contains(&b) => {
            format!("the shell metacharacter '{}'", b as char)
        }
        b => format!(
            "the character '{}', which this field does not accept",
            b as char
        ),
    }
}

/// The whole validation, in the order the checks must run.
///
/// Length is checked **before** the byte scan so a pathological value costs a
/// comparison rather than a walk; the leading-`-` check is separate from the
/// charset because `-` is legal *inside* a hostname and illegal at the front,
/// and collapsing the two would either reject `build-box` or accept
/// `-oProxyCommand=…`.
fn validate<R: SshArgumentRules>(raw: &str) -> Result<(), SshArgumentError> {
    if raw.is_empty() {
        return Err(SshArgumentError::Empty { field: R::FIELD });
    }
    if raw.len() > R::MAX_BYTES {
        return Err(SshArgumentError::TooLong {
            field: R::FIELD,
            actual: raw.len(),
            max: R::MAX_BYTES,
        });
    }
    if raw.starts_with('-') {
        return Err(SshArgumentError::LeadingDash { field: R::FIELD });
    }
    for (offset, byte) in raw.bytes().enumerate() {
        // The universal refusals come first so they produce the *specific*
        // message even for a type whose charset would have refused the byte
        // anyway.
        //
        // Two of these terms are **redundant and kept for legibility**, which is
        // worth saying rather than implying each pulls its weight: Rust's
        // `is_ascii_control` is `0x00..=0x1F | 0x7F`, so it already covers both
        // `byte == 0` and `byte == 0x7f`. Measured — deleting the `byte == 0`
        // term changes no test's outcome. What NUL does have of its own is the
        // message: `describe_byte` names it, because a NUL is the byte that
        // truncates a C string rather than merely looking odd in a log.
        let universally_forbidden = byte == 0
            || !byte.is_ascii()
            || byte.is_ascii_control()
            || byte == 0x7f
            || byte.is_ascii_whitespace()
            || (SHELL_METACHARACTERS.contains(&byte) && !R::metacharacter_allowed(byte));
        if universally_forbidden || !R::byte_allowed(byte) {
            return Err(SshArgumentError::ForbiddenByte {
                field: R::FIELD,
                offset,
                what: describe_byte(byte),
            });
        }
    }
    R::check_shape(raw)
}

/// Generate one validating newtype over `String`.
///
/// Each expands to the same five surfaces: [`parse`](Hostname::parse), an
/// `as_str`, `Display`, `Serialize` and a `Deserialize` that runs the same
/// validation the constructor does — so a hand-edited `desktop.toml` cannot
/// smuggle past a check that a settings form applies (PRD #741 M6).
macro_rules! ssh_argument {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            /// Validate `raw` and wrap it. The only constructor: there is no
            /// `From<String>`, deliberately, so no call site can skip the check
            /// by reaching for a cheaper conversion.
            pub fn parse(raw: &str) -> Result<Self, SshArgumentError> {
                validate::<Self>(raw)?;
                Ok(Self(raw.to_string()))
            }

            /// The validated value.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            /// Deserialize through `String` and then validate.
            ///
            /// The intermediate `String` is unbounded at this layer, which is
            /// fine **because of where this is read from**: PRD #803's
            /// `read_document` caps the settings file at 256 KiB before any
            /// deserializer sees a byte. It is not fine anywhere that bound is
            /// absent, so do not reuse these types to parse a stream.
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let raw = String::deserialize(deserializer)?;
                Self::parse(&raw).map_err(serde::de::Error::custom)
            }
        }
    };
}

ssh_argument! {
    /// The host `ssh` connects to: a DNS name, an IPv4 literal, or a
    /// **bracketed** IPv6 literal (`[2001:db8::1]`).
    ///
    /// Brackets are required for IPv6 because `-L local:remote` and the
    /// `host:port` forms ssh accepts both use `:` as a separator; an unbracketed
    /// `::1` is ambiguous to ssh's own parser, not only to ours.
    Hostname
}

ssh_argument! {
    /// The remote login name.
    ///
    /// `@` is accepted because a UPN-style login (`user@realm`) is ordinary on
    /// Kerberos and cloud-managed hosts. `\` is **not**, so `DOMAIN\user` is
    /// refused: it is a shell metacharacter, and the Windows-domain spelling is
    /// not what OpenSSH wants on the `user@host` destination anyway.
    SshUser
}

ssh_argument! {
    /// Path to a private key file, for `ssh -i`.
    ///
    /// A key **path**, never key material and never a passphrase — the storage
    /// policy PRD #741 inherits from `remotes.toml`. `~` is accepted because
    /// OpenSSH tilde-expands `-i` itself; it is not passed through a shell.
    ///
    /// Whitespace is refused, so a key under a directory with a space in its
    /// name cannot be named here. That is a real limitation and it is the
    /// deliberate side of the trade: a space is the first thing that goes wrong
    /// when a value is interpolated into a `ProxyCommand`.
    KeyPath
}

ssh_argument! {
    /// A `Host` block name from the user's `~/.ssh/config`, used for
    /// `ssh -J <alias>`.
    ///
    /// A *name*, so the jump host's own address, port, key and user stay in the
    /// user's ssh config where they already are. Wildcards are not accepted:
    /// `*` and `?` are not on the charset, because a jump *target* is one host.
    HostAlias
}

ssh_argument! {
    /// The daemon's attach socket path **on the remote host**.
    ///
    /// Required rather than derived, and the reason is OpenSSH's: the remote
    /// side of `-L` is a literal, with no `~` expansion and no environment
    /// substitution, so `$XDG_RUNTIME_DIR/dot-agent-deck-attach.sock` cannot be
    /// written here and cannot be resolved locally either — the far host's
    /// `XDG_RUNTIME_DIR` and uid are not knowable from this side without a
    /// second ssh round trip. Learning it by probing is PRD #741 M10's job
    /// (`Test connection`), which is already making a round trip.
    ///
    /// `:` is not on the charset, and that is load-bearing rather than tidy:
    /// `-L` is parsed by splitting on `:`, so a colon here would silently
    /// re-interpret the forward spec.
    RemoteSocketPath
}

/// Where a daemon on another machine attaches: a Unix socket path, or a named
/// pipe on a Windows host (PRD #2829).
///
/// What a deck-list row's `socket` holds. A path is checked exactly as
/// [`RemoteSocketPath`] checks it, because it becomes one when the deck is
/// reached through `ssh -L`; that type stays strict and never holds a pipe. A
/// pipe is handed to the host's deck inside double quotes on a line written for
/// `cmd.exe`, which another shell reads where the host is not the Windows one its
/// row was taken for. So its name takes printable ASCII without the characters
/// `cmd.exe` (`"`, `%`, `!`) or a POSIX shell or PowerShell (`$`, a backtick)
/// acts on there, and without a path separator.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RemoteAttachAddress(String);

/// How every local named pipe's path opens.
const PIPE_PREFIX: &str = r"\\.\pipe\";

/// Windows' own limit on a whole pipe path, in characters.
const MAX_PIPE_PATH_BYTES: usize = 256;

impl RemoteAttachAddress {
    const FIELD: &'static str = "the daemon socket";

    /// Validate `raw` and wrap it. The only constructor.
    pub fn parse(raw: &str) -> Result<Self, SshArgumentError> {
        if !raw.starts_with('\\') {
            return RemoteSocketPath::parse(raw).map(Self::from);
        }
        if raw.len() > MAX_PIPE_PATH_BYTES {
            return Err(SshArgumentError::TooLong {
                field: Self::FIELD,
                actual: raw.len(),
                max: MAX_PIPE_PATH_BYTES,
            });
        }
        let name = raw
            .get(..PIPE_PREFIX.len())
            .filter(|prefix| prefix.eq_ignore_ascii_case(PIPE_PREFIX))
            .map(|_| &raw[PIPE_PREFIX.len()..])
            .filter(|name| !name.is_empty())
            .ok_or(SshArgumentError::NotANamedPipe { field: Self::FIELD })?;
        let refused = name.bytes().find(|byte| {
            !(byte.is_ascii_graphic() || *byte == b' ')
                || matches!(byte, b'"' | b'%' | b'!' | b'$' | b'`' | b'/' | b'\\')
        });
        match refused {
            Some(byte) => Err(SshArgumentError::PipeNameByte {
                field: Self::FIELD,
                what: describe_byte(byte),
            }),
            None => Ok(Self(raw.to_string())),
        }
    }

    /// The validated value.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether this is a Windows named pipe, which names the host's platform
    /// as surely as a recorded one does.
    pub fn is_pipe(&self) -> bool {
        self.0.starts_with('\\')
    }

    /// The path `ssh -L` can forward to, or `None` for a named pipe.
    pub fn socket_path(&self) -> Option<RemoteSocketPath> {
        RemoteSocketPath::parse(&self.0).ok()
    }
}

impl From<RemoteSocketPath> for RemoteAttachAddress {
    fn from(path: RemoteSocketPath) -> Self {
        Self(path.0)
    }
}

impl fmt::Display for RemoteAttachAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for RemoteAttachAddress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for RemoteAttachAddress {
    /// Deserialize through `String` and then validate, as the macro's types do.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// The TCP port `ssh` connects to, which is never zero.
///
/// The sixth field of a stored deck row, and the one that stayed a bare `u16`
/// while the other five became validating newtypes (PRD #741, Greptile P2 on
/// #1035). A `u16` bounds the value at `0..=65535` and the webview's own
/// predicate at `1..=65535`, so the two disagreed on exactly one value — and
/// that value is not inert: a hand-edited `desktop.toml` carrying `port = 0`
/// deserialized, reached `tunnel_args` and was handed to OpenSSH as `-p 0`,
/// which it refuses. The failure surfaced as an opaque ssh error against a
/// document the app had accepted.
///
/// Backed by [`NonZeroU16`], so the refusal is the *type* rather than a check
/// somebody remembered to write: there is no value of this type that is zero,
/// and [`Self::get`] hands back a `u16` every existing ssh call site already
/// takes.
///
/// It is **not** an [`ssh_argument!`] newtype, because that macro is over
/// `String` and validates a charset; there is no text here for a credential to
/// be, which is what its `ALLOWED_FIELD_TYPES` row records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SshPort(NonZeroU16);

impl SshPort {
    /// The port a deck is reached on when nothing says otherwise.
    pub const DEFAULT: Self = match NonZeroU16::new(crate::remote::DEFAULT_SSH_PORT) {
        Some(port) => Self(port),
        // `DEFAULT_SSH_PORT` is 22. A `const` panic here would be a compile
        // error, which is the right time to find out.
        None => panic!("DEFAULT_SSH_PORT must not be zero"),
    };

    /// Validate `raw` and wrap it. The only constructor: there is no
    /// `From<u16>`, deliberately, so no call site can skip the check by
    /// reaching for a cheaper conversion.
    pub fn parse(raw: u16) -> Result<Self, SshArgumentError> {
        NonZeroU16::new(raw)
            .map(Self)
            .ok_or(SshArgumentError::PortZero)
    }

    /// The validated value, for the ssh call sites that take a `u16`.
    pub fn get(self) -> u16 {
        self.0.get()
    }
}

impl Default for SshPort {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl fmt::Display for SshPort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl Serialize for SshPort {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u16(self.0.get())
    }
}

impl<'de> Deserialize<'de> for SshPort {
    /// Deserialize through `u16` and then validate, exactly as the five string
    /// newtypes do — so a hand-edited document cannot smuggle a value past the
    /// check a settings form applies.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = u16::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}

impl SshArgumentRules for Hostname {
    const FIELD: &'static str = "the host";
    /// RFC 1035's 253-byte presentation limit for a fully qualified name, which
    /// also comfortably clears every IP literal form.
    const MAX_BYTES: usize = 253;
    fn byte_allowed(byte: u8) -> bool {
        byte.is_ascii_alphanumeric()
            || matches!(byte, b'.' | b'-' | b'_' | b'[' | b']' | b':' | b'%')
    }
    fn check_shape(value: &str) -> Result<(), SshArgumentError> {
        let bracketed = value.starts_with('[');
        if bracketed {
            if !value.ends_with(']') || value.len() < 3 {
                return Err(SshArgumentError::UnclosedBracket { field: Self::FIELD });
            }
            let inner = &value[1..value.len() - 1];
            if inner.contains('[') || inner.contains(']') {
                return Err(SshArgumentError::UnclosedBracket { field: Self::FIELD });
            }
            return Ok(());
        }
        // Outside brackets `:` would be read as a port separator and `%` as an
        // IPv6 zone id; neither is meaningful for a DNS name or an IPv4
        // literal, and both are the shape that makes a forward spec ambiguous.
        if value.contains(':') || value.contains('%') || value.contains(']') {
            return Err(SshArgumentError::BareIpv6Separator { field: Self::FIELD });
        }
        Ok(())
    }
}

impl SshArgumentRules for SshUser {
    const FIELD: &'static str = "the ssh user";
    /// Comfortably past POSIX's 32-character `LOGIN_NAME_MAX` convention, which
    /// UPN-style logins routinely exceed, and far short of anything that could
    /// hold a credential-shaped blob.
    const MAX_BYTES: usize = 64;
    fn byte_allowed(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b'@')
    }
    /// Every `@`-separated part must be non-empty, so `@realm`, `user@` and
    /// `user@@realm` are refused while the UPN form `user@realm` — the whole
    /// reason `@` is on the charset — keeps working.
    ///
    /// The charset alone accepted a leading `@`, and what that produced is
    /// worth stating precisely because the audit that found it guessed one step
    /// wrong. [`RemoteEndpoint::user_host`](crate::daemon_client::RemoteEndpoint::user_host)
    /// is `{user}@{host}`, so a stored user of `@` yields `@@host` — **not**
    /// `@host`, which is the value that makes ssh dump its usage. Measured
    /// against OpenSSH 10.2p1: `ssh -G -- @@host` resolves `user @` and
    /// `host host`, because OpenSSH splits the destination on its **last** `@`.
    /// So the real consequence is an authentication attempt as the literal
    /// login `@`, reported to the user as an auth failure, plus a deck named
    /// `@@host` in every message [`Self::describe`](crate::daemon_client::RemoteEndpoint::describe)
    /// builds. Confusing rather than dangerous — and refusable for free.
    fn check_shape(value: &str) -> Result<(), SshArgumentError> {
        if value.split('@').any(str::is_empty) {
            return Err(SshArgumentError::EmptyAtSeparatedPart { field: Self::FIELD });
        }
        Ok(())
    }
}

impl SshArgumentRules for KeyPath {
    const FIELD: &'static str = "the key path";
    /// Linux's `PATH_MAX`. The bound is about refusing a pathological value,
    /// not about pretending a path is short.
    const MAX_BYTES: usize = 4096;
    /// On a Windows client the charset also takes `:` and `\`, so a native
    /// absolute path (`C:\Users\dev\.ssh\id_ed25519`, or `C:/…`) can be
    /// stored: it is the path `remote add --key` records there and Windows'
    /// ssh reads (PRD #164 review R1). [`Self::check_shape`] keeps `:` to the
    /// drive separator. The key path is local to the machine running ssh, so
    /// the platform deciding it is this process's, never the remote host's.
    fn byte_allowed(byte: u8) -> bool {
        byte.is_ascii_alphanumeric()
            || matches!(byte, b'.' | b'-' | b'_' | b'/' | b'~')
            || (cfg!(windows) && matches!(byte, b':' | b'\\'))
    }
    fn metacharacter_allowed(byte: u8) -> bool {
        cfg!(windows) && byte == b'\\'
    }
    fn check_shape(value: &str) -> Result<(), SshArgumentError> {
        // A relative key path resolves against the process's working
        // directory, and a GUI launched from Finder or a `.desktop` entry has
        // one nobody chose. Refusing it is better than silently reading a
        // different file than the user meant. On Windows a drive-relative
        // `C:id` is relative in the same way, so a drive letter must be
        // followed by a separator, and `:` is refused anywhere else.
        let rooted = value.starts_with('/') || value.starts_with("~/");
        let drive_absolute = cfg!(windows) && windows_drive_absolute(value);
        let stray_colon = value
            .char_indices()
            .any(|(at, c)| c == ':' && !(drive_absolute && at == 1));
        if (rooted || drive_absolute) && !stray_colon {
            Ok(())
        } else {
            Err(SshArgumentError::NotAbsoluteOrTilde { field: Self::FIELD })
        }
    }
}

/// Whether `value` opens with a drive letter, a colon and a separator, as an
/// absolute Windows path does (`C:\…`, `C:/…`).
fn windows_drive_absolute(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() > 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

impl SshArgumentRules for HostAlias {
    const FIELD: &'static str = "the jump host";
    const MAX_BYTES: usize = 253;
    fn byte_allowed(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')
    }
}

impl SshArgumentRules for RemoteSocketPath {
    const FIELD: &'static str = "the remote socket path";
    const MAX_BYTES: usize = MAX_UNIX_SOCKET_PATH_BYTES;
    fn byte_allowed(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b'/')
    }
    fn check_shape(value: &str) -> Result<(), SshArgumentError> {
        if value.starts_with('/') {
            Ok(())
        } else {
            Err(SshArgumentError::NotAbsolute { field: Self::FIELD })
        }
    }
}

impl KeyPath {
    /// The value as a path, for `Command::arg`. Safe because the charset is
    /// validated ASCII.
    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }
}

// ---------------------------------------------------------------------------
// Where `ssh` is pointed
// ---------------------------------------------------------------------------

/// Everything `ssh` needs to *reach a host* — and nothing about what is
/// listening once it gets there.
///
/// Split out of [`crate::daemon_client::RemoteEndpoint`] by PRD #741 M10, for a
/// reason that is a design constraint rather than tidiness: a
/// `RemoteEndpoint` requires a [`RemoteSocketPath`], and the whole point of M10
/// is reaching a host whose socket path is **not yet known** in order to
/// discover it. Without this type that probe would have had to invent a
/// placeholder socket and hand it to a type whose invariant is "the daemon's
/// attach socket over there" — a value that would then compile against
/// `RemoteTunnel::open`.
///
/// It is also where `user_host`, the host-key remedy and the unvalidated
/// [`crate::remote::SshTarget`] conversion now live, so a probe and a tunnel
/// cannot describe different endpoints. That is the same defect class M5's
/// audit A5 found, where a remedy built from an `SshTarget` dropped the port
/// and the bastion and told the user to evaluate a host key for a host the
/// tunnel never reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshDestination {
    host: Hostname,
    user: Option<SshUser>,
    port: u16,
    key: Option<KeyPath>,
    jump: Option<HostAlias>,
}

impl SshDestination {
    /// A destination at `host` on the default ssh port.
    pub fn new(host: Hostname) -> Self {
        Self {
            host,
            user: None,
            port: crate::remote::DEFAULT_SSH_PORT,
            key: None,
            jump: None,
        }
    }

    /// All of it at once, for a caller building from a stored row.
    pub fn with_parts(
        host: Hostname,
        user: Option<SshUser>,
        port: u16,
        key: Option<KeyPath>,
        jump: Option<HostAlias>,
    ) -> Self {
        Self {
            host,
            user,
            port,
            key,
            jump,
        }
    }

    pub fn host(&self) -> &Hostname {
        &self.host
    }

    pub fn user(&self) -> Option<&SshUser> {
        self.user.as_ref()
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn key(&self) -> Option<&KeyPath> {
        self.key.as_ref()
    }

    pub fn jump(&self) -> Option<&HostAlias> {
        self.jump.as_ref()
    }

    /// The destination argument ssh wants: `user@host`, or `host` when the ssh
    /// config decides the user.
    pub fn user_host(&self) -> String {
        match &self.user {
            Some(user) => format!("{user}@{}", self.host),
            None => self.host.to_string(),
        }
    }

    /// How this deck is named to a user, and in an error message.
    ///
    /// Derived from the address rather than stored as free text, which is not
    /// only tidiness: a user-chosen label would be exactly the arbitrary
    /// `String` the settings guard refuses, and it would need its own bidi and
    /// control-character handling before being rendered. Every byte of this
    /// string came through a validated ASCII charset, so there is nothing here
    /// to escape.
    pub fn describe(&self) -> String {
        if self.port == crate::remote::DEFAULT_SSH_PORT {
            self.user_host()
        } else {
            format!("{}:{}", self.user_host(), self.port)
        }
    }

    /// The command a user should run in a terminal to evaluate this host's key
    /// themselves, for [`crate::remote::SshError::HostKeyVerificationFailed`].
    ///
    /// The flag order matches [`tunnel_args`]' so the two read as the same
    /// connection. `-i` is omitted for the reason
    /// [`crate::remote::SshTarget::host_key_remedy`] gives.
    pub fn host_key_remedy(&self) -> String {
        let mut command = String::from("ssh");
        if let Some(jump) = &self.jump {
            command.push_str(" -J ");
            command.push_str(jump.as_str());
        }
        if self.port != crate::remote::DEFAULT_SSH_PORT {
            command.push_str(" -p ");
            command.push_str(&self.port.to_string());
        }
        command.push(' ');
        command.push_str(&self.user_host());
        command
    }

    /// The unvalidated [`crate::remote::SshTarget`] the existing ssh helpers
    /// take — built *from* validated parts, so this is the one direction the
    /// conversion may go.
    pub fn ssh_target(&self) -> crate::remote::SshTarget {
        crate::remote::SshTarget {
            host: self.host.to_string(),
            user: self.user.as_ref().map(|user| user.to_string()),
            port: self.port,
            key: self.key.as_ref().map(|key| key.as_path().to_path_buf()),
            jump: self.jump.as_ref().map(|jump| jump.as_str().to_string()),
        }
    }
}

impl fmt::Display for SshDestination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())
    }
}

// ---------------------------------------------------------------------------
// The `ssh` program itself
// ---------------------------------------------------------------------------

/// Absolute paths `ssh` is looked for at, in order.
///
/// # Why not `PATH`
///
/// A desktop app launched from Finder or a `.desktop` entry inherits launchd's
/// or the session manager's environment, not a login shell's — which is the
/// same problem [`crate::login_shell`] exists for, approached from the other
/// side. Worse than a *short* `PATH` is a *hostile* one: any user-writable
/// directory earlier in it substitutes a binary that this app would then run
/// with the user's ssh agent and keys in reach. A fixed list has neither
/// failure mode.
///
/// **What the list guarantees is its ORDER, not that every entry is
/// root-owned.** An earlier draft of this comment said "a fixed list of
/// root-owned system locations", and that is false for two entries on the
/// platforms they exist for: Homebrew chowns `/opt/homebrew` to the installing
/// user on Apple silicon, and `/usr/local/bin` to the installing user on Intel
/// macOS. [`is_executable_file`] checks `is_file()` and the execute bits and
/// **never** the owning uid, so it would accept either. The true claim is the
/// ordering one: `/usr/bin/ssh` is first, it is root-owned on every platform
/// this list targets, and on macOS it is always present and SIP-protected — so
/// resolution never reaches the Homebrew entries there. On Linux `/usr/bin` and
/// `/bin` both precede `/usr/local/bin`, which is root-owned by distribution
/// default anyway. If ownership is ever meant to be a *property* rather than a
/// consequence of the order, it has to be checked in [`is_executable_file`].
///
/// Note what is deliberately absent: `~/.nix-profile/bin`, `~/.local/bin` and
/// every other per-user prefix. They are the *common* place for a
/// user-installed ssh and they are exactly the directories the previous
/// paragraph refuses to trust. A user whose ssh lives only there needs a
/// deliberate, stored choice rather than an ambient one — PRD #741 M6's
/// settings document is where that belongs, because a value in `desktop.toml`
/// is something the user chose once and can see, and an environment variable
/// inherited by a GUI is neither.
#[cfg(unix)]
pub const SSH_PROGRAM_CANDIDATES: &[&str] = &[
    "/usr/bin/ssh",
    "/bin/ssh",
    "/usr/local/bin/ssh",
    // macOS, Homebrew on Apple silicon and on Intel respectively.
    "/opt/homebrew/bin/ssh",
    "/opt/local/bin/ssh",
    // NixOS: the system profile, which is root-owned and not the user's.
    "/run/current-system/sw/bin/ssh",
];

/// Windows locations for the bundled OpenSSH client. Present so the resolution
/// code compiles and is tested on every platform; the tunnel itself is Unix
/// only (see the module docs).
#[cfg(windows)]
pub const SSH_PROGRAM_CANDIDATES: &[&str] = &[
    r"C:\Windows\System32\OpenSSH\ssh.exe",
    r"C:\Program Files\OpenSSH\ssh.exe",
];

/// A resolved, absolute path to the `ssh` program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshProgram(std::path::PathBuf);

impl SshProgram {
    /// Find `ssh` among [`SSH_PROGRAM_CANDIDATES`].
    ///
    /// Fails with [`TunnelError::SshNotFound`] rather than letting the absence
    /// surface later as a connection timeout — a slim container image with no
    /// OpenSSH client is the realistic case, and "no ssh on this machine" and
    /// "that host is unreachable" call for completely different actions from
    /// the user.
    pub fn resolve() -> Result<Self, TunnelError> {
        Self::resolve_among(SSH_PROGRAM_CANDIDATES, &is_executable_file)
    }

    /// [`Self::resolve`] over an explicit candidate list and an explicit
    /// predicate. The whole of the resolution policy lives here as pure data so
    /// a test can drive it without a filesystem that happens to have ssh in the
    /// right place.
    pub fn resolve_among(
        candidates: &[&str],
        is_usable: &dyn Fn(&Path) -> bool,
    ) -> Result<Self, TunnelError> {
        for candidate in candidates {
            let path = Path::new(candidate);
            if is_usable(path) {
                return Ok(Self(path.to_path_buf()));
            }
        }
        Err(TunnelError::SshNotFound {
            searched: candidates.join(", "),
        })
    }

    /// An explicitly chosen `ssh`, which must be absolute.
    ///
    /// The escape hatch, and named as one: nothing verifies that `path` is
    /// OpenSSH. It exists for a stored settings value (M6) and for tests that
    /// point the tunnel at a stand-in script. A relative path is refused
    /// because it would resolve against a working directory a GUI never chose.
    pub fn at(path: impl Into<std::path::PathBuf>) -> Result<Self, TunnelError> {
        let path = path.into();
        if !path.is_absolute() {
            return Err(TunnelError::SshPathNotAbsolute {
                path: path.to_string_lossy().into_owned(),
            });
        }
        Ok(Self(path))
    }

    /// The resolved path.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// Whether `path` is a file this process could execute.
///
/// `metadata` rather than `symlink_metadata`, deliberately: `/usr/bin/ssh` is a
/// symlink into the Nix store on NixOS and into `Cellar` under Homebrew, and
/// refusing to follow it would refuse the two systems this list exists to
/// cover. What matters is that the *link* sits in a root-owned directory, which
/// is what choosing the directory bought.
fn is_executable_file(path: &Path) -> bool {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                metadata.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            {
                true
            }
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why a remote deck could not be reached.
///
/// Each variant is a *distinct named state* rather than one "failed", which is
/// what PRD #741 M10's `Test connection` renders and what M7's panel needs in
/// order to say something actionable.
#[derive(Debug, Error)]
pub enum TunnelError {
    #[error(
        "no `ssh` program was found at any of the standard locations ({searched}). Install an \
         OpenSSH client, or name its absolute path in the deck's settings."
    )]
    SshNotFound { searched: String },
    #[error("the ssh program path {path} is not absolute")]
    SshPathNotAbsolute { path: String },
    #[error("could not prepare the private directory {dir} for the forwarded socket: {source}")]
    SocketDir {
        dir: String,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "the forwarded socket path {path} is {actual} bytes, over the {max}-byte limit the \
         operating system imposes on a Unix socket address"
    )]
    SocketPathTooLong {
        path: String,
        actual: usize,
        max: usize,
    },
    #[error(
        "the forwarded socket path {path} contains ':', which ssh reads as the separator inside \
         its -L forward specification"
    )]
    SocketPathHasColon { path: String },
    #[error(
        "the forwarded socket path {path} contains '%', which ssh expands as a token — both \
         inside its -L forward specification and inside the ProxyCommand that -J synthesises"
    )]
    SocketPathHasPercent { path: String },
    #[error(
        "the forwarded socket path {path} is not valid UTF-8, so the bytes that would reach ssh \
         are not the bytes this directory is named by"
    )]
    SocketPathNotUtf8 { path: String },
    #[error(
        "the forwarded socket path {path} contains {what}, which ssh would hand to /bin/sh \
         unquoted inside the ProxyCommand that -J synthesises"
    )]
    SocketPathShellUnsafe { path: String, what: String },
    #[error("could not write the generated ssh config {path} for the tunnel: {source}")]
    ConfigFile {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "refusing to use {path} for the forwarded socket: it is a symlink, and replacing it would \
         act on whatever it points at"
    )]
    SocketPathIsSymlink { path: String },
    #[error("could not clear the stale forwarded socket at {path}: {source}")]
    SocketPathNotClearable {
        path: String,
        #[source]
        source: std::io::Error,
    },
    /// The deck's route is `daemon proxy-stdio`, which forwards nothing, or
    /// the other way round (PRD #2829). A caller picked the wrong transport.
    #[error("{deck} is not reached this way: its route is {route}")]
    WrongRoute { deck: String, route: &'static str },
    #[error("could not start {program}: {source}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("the ssh tunnel to {deck} exited before the forward was ready: {source}")]
    Ssh {
        deck: String,
        #[source]
        source: crate::remote::SshError,
    },
    #[error(
        "the ssh connection to {deck} succeeded but the forward could not be established: \
         {detail}"
    )]
    ForwardFailed { deck: String, detail: String },
    #[error(
        "the ssh tunnel to {deck} did not produce a forwarded socket within {secs}s; the \
         connection is up but nothing is listening on {remote} over there"
    )]
    ForwardTimeout {
        deck: String,
        secs: u64,
        remote: String,
    },
    /// ssh made the forwarded socket and this machine could not connect to it.
    #[error(
        "this machine could not connect to its own end of the ssh tunnel to {deck}, {path}, \
         within {secs}s: {source}"
    )]
    ForwardNotTaken {
        deck: String,
        secs: u64,
        path: String,
        #[source]
        source: std::io::Error,
    },
}

// ---------------------------------------------------------------------------
// The tunnel
// ---------------------------------------------------------------------------

/// The address half of an `ssh` argv: port, identity and jump host, then
/// `--` and the destination.
///
/// Factored out so [`tunnel_args`] and the one-shot probes
/// ([`resolved_config_args`], [`remote_command_args`]) cannot end up
/// describing different endpoints — which is the same class of defect M5's
/// audit A5 found in the host-key remedy, where a `SshTarget` with no jump
/// field named a host the tunnel never reached. `--` immediately precedes
/// the destination so no value a user stored can be read as an option
/// however it begins.
pub(crate) fn destination_args(destination: &SshDestination) -> Vec<String> {
    let mut args = vec!["-p".to_string(), destination.port().to_string()];
    if let Some(key) = destination.key() {
        args.push("-i".to_string());
        args.push(key.as_str().to_string());
    }
    if let Some(jump) = destination.jump() {
        args.push("-J".to_string());
        args.push(jump.as_str().to_string());
    }
    args.push("--".to_string());
    args.push(destination.user_host());
    args
}

/// The options a `daemon proxy-stdio` probe forces on its `ssh`, from either
/// client, in the `Key=Value` spelling `-o` takes.
///
/// The probe carries one byte stream over ssh's own stdio, so it needs no
/// forward of any kind and hands the far end no capability. Against a user
/// config that asks for the opposite, these keep it that way: no agent, X11
/// or GSSAPI credential is delegated, no shared master is joined or started
/// (a master would outlive the child the probe kills), no `LocalCommand`
/// runs on this machine, `known_hosts` is not rewritten, and the user's
/// `LocalForward`, `RemoteForward` and `DynamicForward` are dropped. The host
/// key is still checked against the user's own known-hosts sources, and the
/// user's config still decides the host name, user, port, identity and jump
/// route.
///
/// Every one of these is first-value-wins in OpenSSH, so given as `-o`, which
/// is parsed before any config file, it beats the user's config on the hop
/// the probe's own `ssh` makes. It does not reach a jump hop: see
/// [`proxy_command_args`] on each platform for how that hop is covered.
pub const PROXY_PROBE_OPTIONS: &[&str] = &[
    "BatchMode=yes",
    "StrictHostKeyChecking=yes",
    "ClearAllForwardings=yes",
    "ControlMaster=no",
    "ControlPath=none",
    "PermitLocalCommand=no",
    "UpdateHostKeys=no",
    "ForwardAgent=no",
    "ForwardX11=no",
    "ForwardX11Trusted=no",
    "GSSAPIDelegateCredentials=no",
    "AddKeysToAgent=no",
    // Shorter than `remote test`'s wait for an answer, so a host that accepts
    // the connection and never speaks ssh is reported as unreachable by ssh
    // itself rather than as a daemon that did not answer. The tunnel forces
    // the same number (`TUNNEL_CONNECT_TIMEOUT_SECS`).
    "ConnectTimeout=10",
];

/// The argv for the `daemon proxy-stdio` probe from a machine with no tunnel
/// module (Windows, PRD #164): every [`PROXY_PROBE_OPTIONS`] entry as `-o`,
/// then the same destination half the tunnel uses, then `command` as one
/// argument.
///
/// **The jump hop.** OpenSSH runs a `ProxyJump` hop as a fresh `ssh` that
/// inherits none of these `-o` options, only `-F`, and on Unix a generated
/// `-F` config carries them there. This client writes no such config, so a
/// probe that would go through a jump host is refused before it runs:
/// [`proxy_jump_check_args`], given the same destination and remote command,
/// and [`resolved_proxy_jump`] find one, whether the deck's row or the user's
/// ssh config names it.
#[cfg(not(unix))]
pub fn proxy_command_args(destination: &SshDestination, command: &str) -> Vec<String> {
    let mut args = Vec::new();
    for option in PROXY_PROBE_OPTIONS {
        args.push("-o".to_string());
        args.push((*option).to_string());
    }
    args.extend(destination_args(destination));
    args.push(command.to_string());
    args
}

/// The argv for `ssh -G` with the proxy probe's options, destination and
/// remote `command`: what the probe's `ssh` running `command` would resolve,
/// printed without connecting anywhere.
///
/// Its `proxyjump` line is the jump route that exec would take, from the
/// row's `-J` or from the user's own config ([`resolved_proxy_jump`]). The
/// command is part of the resolution (PRD #164 SEC-1 residual): OpenSSH's
/// `Match command` and `Match sessiontype` read it, so a config can add a
/// jump for one remote command and not for another, or not for none.
#[cfg_attr(unix, allow(dead_code))]
pub fn proxy_jump_check_args(destination: &SshDestination, command: &str) -> Vec<String> {
    let mut args = vec!["-G".to_string()];
    for option in PROXY_PROBE_OPTIONS {
        args.push("-o".to_string());
        args.push((*option).to_string());
    }
    args.extend(destination_args(destination));
    args.push(command.to_string());
    args
}

/// The jump route an `ssh -G` dump resolves, when it has one.
///
/// OpenSSH prints `proxyjump` only when one is set; a value of `none` is the
/// spelling that switches it off, so it counts as no jump.
pub fn resolved_proxy_jump(dump: &str) -> Option<String> {
    dump.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        (fields.next()? == "proxyjump")
            .then(|| fields.collect::<Vec<_>>().join(" "))
            .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("none"))
    })
}

#[cfg(unix)]
mod tunnel {
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use super::{
        MAX_UNIX_SOCKET_PATH_BYTES, SHELL_METACHARACTERS, SshDestination, SshProgram, TunnelError,
        destination_args,
    };
    use crate::daemon_client::{Endpoint, LocalEndpoint, RemoteEndpoint};
    use crate::remote::SshError;

    /// Seconds ssh may spend on DNS, TCP and the ssh handshake before giving
    /// up. Short, because a GUI has a user watching it.
    const TUNNEL_CONNECT_TIMEOUT_SECS: u64 = 10;

    /// Keepalive cadence. Matched to [`crate::connect`]'s live-session values
    /// rather than the probe path's `ServerAliveCountMax=1`: a tunnel is a
    /// long-lived session, so a 15–30 second network blip must not tear it
    /// down, while a genuinely dead link is still detected in about
    /// `interval × count` — and *detectable* is the whole point. Without it a
    /// dead tunnel is a socket that accepts connections forever and answers
    /// nothing, which is the worst failure shape available.
    const TUNNEL_KEEPALIVE_INTERVAL_SECS: u64 = 15;
    const TUNNEL_KEEPALIVE_COUNT_MAX: u64 = 3;

    /// How long [`RemoteTunnel::open`] waits for the forwarded socket to take
    /// connections. Generous relative to the connect timeout because ssh has to
    /// authenticate first, and authentication can involve a hardware key the
    /// user has to touch.
    pub(super) const FORWARD_READY_TIMEOUT: Duration = Duration::from_secs(30);
    const FORWARD_READY_POLL: Duration = Duration::from_millis(20);

    /// Grace between SIGTERM and SIGKILL when tearing a tunnel down.
    const TEARDOWN_GRACE: Duration = Duration::from_millis(500);
    const TEARDOWN_POLL: Duration = Duration::from_millis(10);

    /// Cap on ssh stderr held in memory for classification.
    ///
    /// The drain thread keeps **reading** past this and simply stops storing,
    /// which is the opposite of what [`crate::remote::run_with_wallclock_kill`]
    /// does and is right for a different reason: that helper kills a bounded
    /// probe at the cap, whereas a tunnel must live, so refusing to drain would
    /// fill the pipe buffer and wedge ssh instead of protecting anything.
    const STDERR_CAPTURE_CAP: usize = 8 * 1024;

    /// Prefix every file this module owns inside the tunnel directory carries.
    const TUNNEL_FILE_PREFIX: &str = "tun-";

    /// How long a read of the capture waits for the drain thread to reach EOF.
    ///
    /// **Bounded rather than a `join`, and the difference is a hang.** The
    /// obvious spelling is to join the drain thread, which ends at EOF — but the
    /// pipe reaches EOF only when *every* write end closes, and the ssh child is
    /// not necessarily the last holder of one: a `ProxyCommand` helper inherits
    /// it, and so does anything that helper spawned. A join would then park the
    /// caller forever, and the callers are `health()` and `close()` — the two
    /// the app calls to find out whether things are all right and to tidy up.
    /// Measured the hard way: a deliberate mutation that stopped `close()`
    /// signalling the child wedged the whole test binary instead of failing a
    /// test, which is the same wedge a real un-killable child would cause.
    const STDERR_SETTLE: Duration = Duration::from_millis(250);
    const STDERR_SETTLE_POLL: Duration = Duration::from_millis(2);

    /// Bounded capture of a child's stderr.
    #[derive(Debug, Default)]
    struct CappedStderr {
        bytes: Vec<u8>,
        truncated: bool,
        /// Set when the drain thread has read to EOF, so a reader can tell
        /// "nothing was written" from "nothing has been read yet".
        at_eof: bool,
    }

    impl CappedStderr {
        fn push(&mut self, chunk: &[u8]) {
            let room = STDERR_CAPTURE_CAP.saturating_sub(self.bytes.len());
            if room == 0 {
                self.truncated = !chunk.is_empty() || self.truncated;
                return;
            }
            if chunk.len() > room {
                self.bytes.extend_from_slice(&chunk[..room]);
                self.truncated = true;
            } else {
                self.bytes.extend_from_slice(chunk);
            }
        }

        fn text(&self) -> String {
            String::from_utf8_lossy(&self.bytes).into_owned()
        }
    }

    /// What the supervising side can say about a tunnel right now.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum TunnelHealth {
        /// The `ssh` child is still running.
        Alive,
        /// The child exited. `detail` is ssh's own stderr, scrubbed.
        Exited { code: Option<i32>, detail: String },
    }

    /// An app-managed `ssh -N -L` child and the forwarded socket it created.
    ///
    /// Owning the child is the work this milestone exists for: both pre-existing
    /// `Command::new("ssh")` sites in this tree block on their child
    /// (`connect.rs` via `status()`, `remote.rs` via `output()`), so nothing
    /// here supervised, reaped or tore down a long-lived one before.
    #[derive(Debug)]
    pub struct RemoteTunnel {
        deck: String,
        remote_socket: String,
        socket: PathBuf,
        sidecar: Option<PathBuf>,
        /// The generated `-F` config. Owned with the same discipline as the
        /// socket — chosen by us, inside the `0700` directory, removed at
        /// teardown and swept on the next open — because it is a file this
        /// module writes and a later `ssh` would read.
        config: PathBuf,
        child: Child,
        stderr: Arc<Mutex<CappedStderr>>,
        closed: bool,
    }

    impl RemoteTunnel {
        /// Open a tunnel to `endpoint`, choosing a fresh forwarded-socket path.
        ///
        /// The path is chosen rather than configured, and it is **never reused**
        /// — the name carries this process's pid and a per-open nonce. That is
        /// the structural half of the orphan answer: a tunnel left behind by a
        /// SIGKILLed app holds a socket whose name no later run will ever
        /// construct, so no later run can mistake it for its own and read it as
        /// a healthy deck.
        pub fn open(ssh: &SshProgram, endpoint: &RemoteEndpoint) -> Result<Self, TunnelError> {
            let dir = tunnel_socket_dir()?;
            // Best effort, and deliberately before we add one of our own: a
            // sweep that runs on the way in bounds how many leftovers can
            // accumulate across crashes without needing a shutdown hook that a
            // SIGKILL would skip anyway.
            let reaped = reap_orphaned_tunnels(&dir);
            if reaped > 0 {
                tracing::info!(reaped, dir = %dir.display(), "reaped orphaned ssh tunnels");
            }
            let socket = dir.join(socket_file_name());
            Self::open_at(ssh, endpoint, socket)
        }

        /// [`Self::open`] against an explicitly chosen socket path.
        ///
        /// Public for tests and for a caller that already owns a private
        /// directory. It returns a [`RemoteTunnel`], never a
        /// [`LocalEndpoint`] — see the module docs for why that distinction is
        /// the one thing here that must not erode.
        pub fn open_at(
            ssh: &SshProgram,
            endpoint: &RemoteEndpoint,
            socket: PathBuf,
        ) -> Result<Self, TunnelError> {
            Self::open_at_within(ssh, endpoint, socket, FORWARD_READY_TIMEOUT)
        }

        /// [`Self::open_at`] with an explicit readiness deadline.
        ///
        /// Exposed so the timeout arm is reachable in under a second rather
        /// than in [`FORWARD_READY_TIMEOUT`]: a path that is only exercised by a
        /// test nobody is willing to wait for is a path nobody exercises.
        pub fn open_at_within(
            ssh: &SshProgram,
            endpoint: &RemoteEndpoint,
            socket: PathBuf,
            ready_timeout: Duration,
        ) -> Result<Self, TunnelError> {
            let crate::daemon_client::RemoteRoute::Tunnel(remote_socket) = endpoint.route() else {
                return Err(TunnelError::WrongRoute {
                    deck: endpoint.describe(),
                    route: "`daemon proxy-stdio` over ssh",
                });
            };
            let remote_socket = remote_socket.as_str().to_string();
            check_socket_path(&socket)?;
            let config = config_path_for(&socket);
            // The config path is the socket path with a different extension, so
            // the charset half of the check above already covers it — but the
            // `-F` value reaches a shell through `-J`'s implicit ProxyCommand
            // and the socket path does not, so the property is asserted here
            // rather than inferred from the two being siblings.
            check_tunnel_file_path(&config)?;
            clear_stale_socket(&socket)?;
            // Written before the spawn and failing closed, because without it
            // `forced_options` reaches only the direct hop: a tunnel that came
            // up anyway would be exactly the silent agent-forward this file
            // exists to prevent.
            write_private_file(
                &config,
                tunnel_config_text(USER_SSH_CONFIG_INCLUDE, SYSTEM_SSH_CONFIG_INCLUDE).as_bytes(),
            )
            .map_err(|source| TunnelError::ConfigFile {
                path: config.to_string_lossy().into_owned(),
                source,
            })?;

            let deck = endpoint.describe();
            let mut command = build_tunnel_command(ssh, endpoint, &socket, &config);
            let mut child = match command.spawn() {
                Ok(child) => child,
                Err(source) => {
                    // The lstat-and-type guard every other deletion in this
                    // module carries (PRD #741 final audit F9). `create_new`
                    // made this file microseconds ago so the window is small,
                    // but "small" is not the property the rest of the module
                    // holds, and a lone bare `remove_file` is what a later
                    // reader copies.
                    remove_if_regular_file(&config);
                    return Err(TunnelError::Spawn {
                        program: ssh.path().to_string_lossy().into_owned(),
                        source,
                    });
                }
            };

            let sidecar = write_sidecar(&socket, child.id());

            let stderr = Arc::new(Mutex::new(CappedStderr::default()));
            if let Some(mut pipe) = child.stderr.take() {
                let sink = Arc::clone(&stderr);
                // Detached deliberately — nothing ever joins it. See
                // [`STDERR_SETTLE`]: a join is what turns an un-killable
                // grandchild holding the write end into an app that hangs. The
                // cost is one thread blocked in `read` per such tunnel, which
                // ends when the last write end closes.
                std::thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    loop {
                        match pipe.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if let Ok(mut guard) = sink.lock() {
                                    guard.push(&buf[..n]);
                                }
                            }
                        }
                    }
                    if let Ok(mut guard) = sink.lock() {
                        guard.at_eof = true;
                    }
                });
            }

            let mut tunnel = Self {
                deck,
                remote_socket,
                socket,
                sidecar,
                config,
                child,
                stderr,
                closed: false,
            };
            tunnel.await_forward(endpoint, ready_timeout)?;
            Ok(tunnel)
        }

        /// Wait until the forwarded socket takes connections, failing fast if
        /// the child dies first.
        fn await_forward(
            &mut self,
            endpoint: &RemoteEndpoint,
            ready_timeout: Duration,
        ) -> Result<(), TunnelError> {
            let socket = self.socket.clone();
            let seen = await_listener(
                ready_timeout,
                || takes_connections(&socket),
                || match self.child.try_wait() {
                    Ok(None) => Ok(()),
                    Ok(Some(status)) => {
                        self.settle_stderr();
                        Err(classify_exit(
                            &self.deck,
                            endpoint,
                            &self.stderr_raw_text(),
                            &self.stderr_text(),
                            status.code(),
                            &self.remote_socket,
                        ))
                    }
                    Err(source) => Err(TunnelError::Spawn {
                        program: "ssh".to_string(),
                        source,
                    }),
                },
            )?;
            let deck = self.deck.clone();
            let secs = ready_timeout.as_secs();
            let error = match seen {
                Ok(true) => return Ok(()),
                Ok(false) => TunnelError::ForwardTimeout {
                    deck,
                    secs,
                    remote: self.remote_socket.clone(),
                },
                Err(source) => TunnelError::ForwardNotTaken {
                    deck,
                    secs,
                    path: socket.to_string_lossy().into_owned(),
                    source,
                },
            };
            self.close();
            Err(error)
        }

        /// The address a client connects to.
        ///
        /// **A bare `&Path`, never a [`LocalEndpoint`]** — the single property
        /// PRD #741 M2 built and this milestone is the one most likely to undo.
        /// Handing this value to `LocalEndpoint::at` would make
        /// `run_daemon_stop` compile against it, and its `SO_PEERCRED` lookup
        /// would then name the local `ssh` client: the tunnel would be torn
        /// down and the user told a daemon had stopped gracefully.
        pub fn connect_address(&self) -> &Path {
            &self.socket
        }

        /// How this deck is named to a user.
        pub fn deck(&self) -> &str {
            &self.deck
        }

        /// The `ssh` child's pid, for logging and for a supervisor that wants
        /// to say which process it is waiting on.
        pub fn child_pid(&self) -> u32 {
            self.child.id()
        }

        /// Ask the **child process** whether the tunnel is still up.
        ///
        /// Never `self.socket.exists()`: the socket is created by the local ssh
        /// client and outlives a dead far end, so its presence answers a
        /// question nobody asked. `ServerAliveInterval`/`ServerAliveCountMax`
        /// are what turn a dead link into a child exit this can see.
        pub fn health(&mut self) -> TunnelHealth {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    let code = status.code();
                    self.settle_stderr();
                    TunnelHealth::Exited {
                        code,
                        detail: self.stderr_text(),
                    }
                }
                Ok(None) => TunnelHealth::Alive,
                // An errored `try_wait` cannot be reported as alive: the honest
                // answer is that we no longer know, and treating "unknown" as
                // healthy is the false-healthy state this milestone exists to
                // avoid.
                Err(error) => TunnelHealth::Exited {
                    code: None,
                    detail: format!("could not query the ssh child: {error}"),
                },
            }
        }

        /// Give the stderr drain a bounded chance to reach EOF.
        ///
        /// Called before every read of the capture that follows a child exit,
        /// and it is not tidiness: `try_wait` observes the exit as soon as the
        /// kernel reaps it, which can be *before* the drain thread has read what
        /// the child wrote on the way out. Classifying an empty capture sends a
        /// host-key failure down the `Other` arm and loses its remedy, and sends
        /// a forward-bind failure to `HostUnreachable` — the exact
        /// misclassification issue #344 fixed once already. Demonstrated by
        /// delaying the drain thread 50 ms and watching
        /// `a_host_key_failure_keeps_its_name_and_its_remedy` go red.
        ///
        /// Bounded rather than joined, for the reason [`STDERR_SETTLE`] gives.
        /// Returning without EOF costs a truncated classification; joining could
        /// cost the app.
        fn settle_stderr(&self) {
            let deadline = Instant::now() + STDERR_SETTLE;
            loop {
                if self.stderr.lock().map(|guard| guard.at_eof).unwrap_or(true) {
                    return;
                }
                if Instant::now() >= deadline {
                    return;
                }
                std::thread::sleep(STDERR_SETTLE_POLL);
            }
        }

        /// ssh's own stderr so far, exactly as ssh wrote it.
        ///
        /// **For classification only, and never for rendering.** The matchers
        /// look for ssh's own fixed phrases, and
        /// [`crate::remote::classify_ssh_error`]'s contract says so in as many
        /// words:
        /// *"Classification matches against the raw stderr while `detail`
        /// carries the `scrub_remote_text` form."* M5 classified the scrubbed
        /// text instead, and the consequence runs in the wrong direction —
        /// stripping only *removes* bytes, so it can only ever **create**
        /// matches the raw text lacked. A remote's login banner reading
        /// `Host key verification fai\x01led.` matches nothing raw and matches
        /// after stripping, and banners precede authentication, so a hostile or
        /// on-path peer could steer which error category the GUI shows. Every
        /// steerable category is advisory text, so the cost was misleading
        /// advice rather than a bypass — but it is exactly the property the
        /// contract sentence exists to protect.
        pub fn stderr_raw_text(&self) -> String {
            self.stderr
                .lock()
                .map(|guard| {
                    let mut text = guard.text();
                    if guard.truncated {
                        text.push_str("\n… (ssh stderr truncated)");
                    }
                    text
                })
                .unwrap_or_default()
        }

        /// ssh's own stderr so far, scrubbed of control and bidi bytes.
        ///
        /// Scrubbed at this boundary for the reason `remote::scrub_remote_text`
        /// records (private, so named rather than linked): the bytes are written
        /// by a host we have not yet decided to trust, and this string reaches
        /// an error message and a log. This is the value that may be
        /// **rendered**; [`Self::stderr_raw_text`] is the one that may be
        /// **matched**.
        pub fn stderr_text(&self) -> String {
            crate::remote::without_ssh_advice(&crate::untrusted_text::strip_control_and_bidi(
                &self.stderr_raw_text(),
                true,
            ))
        }

        /// Tear the tunnel down: signal the child's process group, reap it, and
        /// remove the socket and its sidecar.
        ///
        /// Idempotent, so [`Drop`] can call it after an explicit close.
        /// `killpg` rather than `kill` because ssh may itself have started a
        /// `ProxyCommand` child, and the reap is not optional — an unreaped
        /// child is a zombie per reconnect.
        pub fn close(&mut self) {
            if self.closed {
                return;
            }
            self.closed = true;
            let pid = self.child.id() as i32;
            if matches!(self.child.try_wait(), Ok(None)) {
                signal_group(pid, libc::SIGTERM);
                let deadline = Instant::now() + TEARDOWN_GRACE;
                while Instant::now() < deadline {
                    if !matches!(self.child.try_wait(), Ok(None)) {
                        break;
                    }
                    std::thread::sleep(TEARDOWN_POLL);
                }
                if matches!(self.child.try_wait(), Ok(None)) {
                    signal_group(pid, libc::SIGKILL);
                }
            }
            // Reap. Without this every reconnect leaves a zombie behind.
            let _ = self.child.wait();
            self.settle_stderr();
            // ssh unlinks the forwarded socket on a clean exit; a SIGKILLed one
            // does not. This is a deletion of a path *this* object chose, made
            // inside a directory this module created 0o700, and it is skipped
            // entirely if anything other than a socket is there.
            remove_if_socket(&self.socket);
            if let Some(sidecar) = &self.sidecar {
                remove_if_regular_file(sidecar);
            }
            // Same discipline as the sidecar: our own name, our own directory,
            // and only when it is still a regular file.
            remove_if_regular_file(&self.config);
        }
    }

    impl Drop for RemoteTunnel {
        /// Covers the ordinary paths. It deliberately does **not** claim to
        /// cover the ones where `Drop` never runs — a SIGKILL of the app, a
        /// force-quit, a window close that bypasses teardown. Those are handled
        /// by the unique socket name (nothing adopts an orphan's socket) and by
        /// [`reap_orphaned_tunnels`] on the next [`RemoteTunnel::open`].
        fn drop(&mut self) {
            self.close();
        }
    }

    /// A live substrate for an [`Endpoint`].
    ///
    /// The seam that replaces M2's `RemoteTransportUnavailable`: a local deck
    /// needs nothing established, a remote one owns a tunnel, and both answer
    /// [`Self::connect_address`] with the address a client opens. There is no
    /// accessor that yields a [`LocalEndpoint`] from the remote arm — the
    /// forwarded socket enters this type as a `PathBuf` and leaves it as a
    /// `&Path`, and never wears the type that would make it terminable.
    #[derive(Debug)]
    pub enum EndpointConnection {
        Local(LocalEndpoint),
        Remote(Box<RemoteTunnel>),
    }

    impl EndpointConnection {
        /// Establish whatever `endpoint` needs.
        pub fn open(endpoint: &Endpoint, ssh: &SshProgram) -> Result<Self, TunnelError> {
            match endpoint {
                Endpoint::Local(local) => Ok(Self::Local(local.clone())),
                Endpoint::Remote(remote) => {
                    Ok(Self::Remote(Box::new(RemoteTunnel::open(ssh, remote)?)))
                }
            }
        }

        /// The address a client connects to. Infallible, because by the time
        /// one of these exists the transport is up.
        pub fn connect_address(&self) -> &Path {
            match self {
                Self::Local(local) => local.path(),
                Self::Remote(tunnel) => tunnel.connect_address(),
            }
        }

        /// What a `stat` of [`Self::connect_address`] is allowed to mean
        /// (PRD #741 M3).
        ///
        /// Carried through the transport rather than re-derived from the path,
        /// because under DECISION 1A a remote deck's connect address **is** a
        /// socket on this filesystem and nothing about the path distinguishes
        /// the two cases. This is what
        /// [`crate::daemon_client::DaemonClient::for_connection`] reads, and
        /// together they are the reason a caller holding a tunnel never has to
        /// reach for `DaemonClient::new` — which would stamp the tunnel's
        /// socket `LocalInode` and put `exists()`-as-health back.
        pub fn presence(&self) -> crate::platform::ipc::EndpointPresence {
            match self {
                Self::Local(_) => crate::platform::ipc::LOCAL_ENDPOINT_PRESENCE,
                Self::Remote(_) => crate::platform::ipc::EndpointPresence::Elsewhere,
            }
        }

        /// Whether the substrate under this endpoint is still there.
        ///
        /// A local deck has no substrate of its own — there is no child process
        /// between the client and the daemon — so it is always [`TunnelHealth::Alive`],
        /// and that is a statement about the *transport*, never about the
        /// daemon. Whether a daemon is answering is the handshake's question on
        /// both arms alike; this one asks only whether the thing that carries
        /// the bytes has gone away.
        ///
        /// PRD #741 M7 is what reads it: the owner that holds tunnels across
        /// handshakes needs to know when to re-open one, and `Path::exists` on
        /// the forwarded socket cannot tell it — the local `ssh` client created
        /// that inode and it outlives a dead far end.
        pub fn health(&mut self) -> TunnelHealth {
            match self {
                Self::Local(_) => TunnelHealth::Alive,
                Self::Remote(tunnel) => tunnel.health(),
            }
        }
    }

    /// Build the `ssh -N -L` command.
    pub fn build_tunnel_command(
        ssh: &SshProgram,
        endpoint: &RemoteEndpoint,
        local_socket: &Path,
        config: &Path,
    ) -> Command {
        let mut cmd = Command::new(ssh.path());
        for arg in tunnel_args(endpoint, local_socket, config) {
            cmd.arg(arg);
        }
        // stdin is closed rather than inherited: `BatchMode=yes` already stops
        // ssh prompting, and a GUI has no terminal for a prompt to reach. stdout
        // is discarded because `-N` produces none; stderr is a pipe because it
        // is the only channel that says *why* a tunnel failed.
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        // SAFETY: `pre_exec` runs in the child between fork and exec, where only
        // async-signal-safe calls are permitted. `setsid(2)` is on POSIX's list
        // and is the only call made. It gives the child its own session and
        // process group, which is what makes the `killpg` in
        // [`RemoteTunnel::close`] reach a `ProxyCommand` helper too, and stops
        // ssh sharing the app's controlling terminal.
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        cmd
    }

    /// The argv `ssh` is invoked with, minus the program itself.
    ///
    /// Pure, so the forced options can be asserted as data. The order is the one
    /// property that is not free: every `-o` comes before `--`, and `--`
    /// immediately precedes the destination, so no value a user stored can be
    /// read as an option however it begins.
    ///
    /// `-F config` names the generated file [`tunnel_config_text`] builds, and
    /// it is **not** an alternative to the `-o` flags — both are here. See
    /// [`forced_options`] for which channel each option is actually enforced
    /// by; the short version is that `-o` covers the direct hop and `-F` is the
    /// only thing that reaches the hop `-J` spawns.
    pub fn tunnel_args(
        endpoint: &RemoteEndpoint,
        local_socket: &Path,
        config: &Path,
    ) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        // No remote command and no session: this child exists to carry a
        // forward and nothing else.
        args.push("-N".to_string());

        // Before the `-o` flags so a reader sees the precedence in the order it
        // is applied: ssh processes `-o` first, then this file, then (for a
        // first-value-wins option) keeps the first it saw.
        args.push("-F".to_string());
        args.push(config.to_string_lossy().into_owned());

        for option in forced_options() {
            args.push("-o".to_string());
            args.push(option);
        }

        args.push("-L".to_string());
        args.push(format!(
            "{}:{}",
            local_socket.to_string_lossy(),
            endpoint.attach_address().unwrap_or_default()
        ));
        args.extend(destination_args(&endpoint.destination()));
        args
    }

    // -----------------------------------------------------------------------
    // One-shot probes (PRD #741 M10)
    // -----------------------------------------------------------------------

    /// How long a one-shot probe may take before it is killed.
    ///
    /// Two probes use it and they are not the same shape: `ssh -G` never opens
    /// a socket and normally returns in milliseconds, while the discovery probe
    /// authenticates and runs a command on the far host. The larger of the two
    /// budgets is used for both because the small one is bounded by `ssh -G`'s
    /// own behaviour anyway — except where a user's `Match exec` blocks, which
    /// is precisely the case a deadline exists for.
    const PROBE_DEADLINE_SECS: u64 = 20;

    /// Bytes captured per stream from a probe before the drainer stops reading.
    ///
    /// A remote's login banner, a `Match exec` that prints, and a hostile peer
    /// that floods are all the same shape here. The values actually wanted are
    /// a socket path and a few dozen `ssh -G` lines, so this is generous for
    /// the honest case and small for the other one.
    const PROBE_CAPTURE_BYTES: usize = 64 * 1024;

    /// The argv for `ssh -G` against `endpoint`: **resolve the configuration
    /// and print it, without connecting to anything**.
    ///
    /// It carries the same `-F` generated config and the same forced options
    /// the tunnel does, so what it reports is what the tunnel will actually
    /// inherit rather than what a bare `ssh -G` would resolve. That is the
    /// whole point of the disclosure PRD #741 M10 adds: the residual `forced_options`
    /// records under audit **A3** is that the user's `LocalForward`,
    /// `RemoteForward` and `DynamicForward` are inherited for the tunnel's whole
    /// life, and this is the one place a user can find out what their own ssh
    /// config is doing on their behalf.
    ///
    /// `-G` deliberately comes first: it is a mode flag, and a reader should
    /// see immediately that this argv establishes nothing.
    pub fn resolved_config_args(destination: &SshDestination, config: &Path) -> Vec<String> {
        let mut args = vec!["-G".to_string()];
        args.extend(probe_option_args(config));
        args.extend(destination_args(destination));
        args
    }

    /// The argv for a one-shot `ssh` that runs `command` on the far host.
    ///
    /// Same config, same forced options, same destination as the tunnel — so a
    /// probe that authenticates is evidence about the connection the tunnel
    /// will make, and a probe that fails fails the way the tunnel would. No
    /// `-N` and no `-L`: this one exists to produce stdout.
    ///
    /// `command` is built from this crate's own templates and never from user
    /// input; it is passed as a single argv entry, which is what keeps the
    /// remote shell's quoting predictable.
    pub fn remote_command_args(
        destination: &SshDestination,
        config: &Path,
        command: &str,
    ) -> Vec<String> {
        let mut args = probe_option_args(config);
        args.extend(destination_args(destination));
        args.push(command.to_string());
        args
    }

    /// The argv for the `daemon proxy-stdio` probe: [`remote_command_args`]
    /// plus each [`PROXY_PROBE_OPTIONS`] entry the tunnel's forced options do
    /// not already carry, as `-o`, before the destination (SEC-1).
    ///
    /// The generated `-F` config carries the delegation, sharing and
    /// local-command options to a jump hop as well as the direct one. What
    /// it lacks for this probe is `ClearAllForwardings`, which the tunnel
    /// cannot force (it would clear the tunnel's own `-L`) and this probe,
    /// which forwards nothing, can. Given as `-o`, it drops the user's
    /// forwards on the direct hop; a jump hop already runs with
    /// `ClearAllForwardings yes`, because `-J` invokes it with `-W`. It is
    /// kept out of the config itself, which `resolved_config_args` uses to
    /// show what the tunnel inherits.
    pub fn proxy_command_args(
        destination: &SshDestination,
        config: &Path,
        command: &str,
    ) -> Vec<String> {
        let forced = forced_options();
        let mut args = probe_option_args(config);
        for option in super::PROXY_PROBE_OPTIONS {
            if !forced.iter().any(|already| already == option) {
                args.push("-o".to_string());
                args.push((*option).to_string());
            }
        }
        args.extend(destination_args(destination));
        args.push(command.to_string());
        args
    }

    /// `-F <config>` plus every forced option, in the order [`tunnel_args`]
    /// emits them.
    fn probe_option_args(config: &Path) -> Vec<String> {
        let mut args = vec!["-F".to_string(), config.to_string_lossy().into_owned()];
        for option in forced_options() {
            args.push("-o".to_string());
            args.push(option);
        }
        args
    }

    /// A generated `-F` config for a one-shot probe, removed when it drops.
    ///
    /// The same file [`RemoteTunnel::open_at_within`] writes, with the same
    /// provenance — inside the `0700` [`tunnel_socket_dir`], named from a path
    /// [`check_socket_path`] vetted, written owner-only — because a probe that
    /// resolved a *different* configuration than the tunnel would be reporting
    /// about a connection nobody is going to make.
    ///
    /// The socket path it is derived from is never bound; only the `.conf`
    /// beside it is written. That keeps the name inside the scheme
    /// [`reap_orphaned_tunnels`] understands, so a config left behind by a
    /// SIGKILL during a probe is swept by the next [`RemoteTunnel::open`]
    /// rather than accumulating — which became true only with PRD #741's final
    /// audit (**F6**): the sweep used to start from `.sock` entries alone, and
    /// a probe binds no socket, so every probe leftover was skipped forever
    /// while this sentence already claimed otherwise.
    #[derive(Debug)]
    pub struct ProbeConfig {
        path: PathBuf,
    }

    impl ProbeConfig {
        /// Write a fresh probe config, failing closed.
        ///
        /// Failing closed matters for the same reason it does at the tunnel:
        /// without this file `forced_options` reaches only the direct hop, so a
        /// probe that ran anyway could resolve — and report — a configuration
        /// with the user's `ForwardAgent yes` still in force on the jump hop.
        pub fn create() -> Result<Self, TunnelError> {
            Self::create_in(&tunnel_socket_dir()?)
        }

        /// [`Self::create`] in `dir`, which the caller made private.
        pub(crate) fn create_in(dir: &Path) -> Result<Self, TunnelError> {
            let socket = dir.join(socket_file_name());
            check_socket_path(&socket)?;
            let path = config_path_for(&socket);
            check_tunnel_file_path(&path)?;
            write_private_file(
                &path,
                tunnel_config_text(USER_SSH_CONFIG_INCLUDE, SYSTEM_SSH_CONFIG_INCLUDE).as_bytes(),
            )
            .map_err(|source| TunnelError::ConfigFile {
                path: path.to_string_lossy().into_owned(),
                source,
            })?;
            Ok(Self { path })
        }

        pub fn path(&self) -> &Path {
            &self.path
        }

        /// Remove the file now, for a process that is about to exit and drops
        /// nothing (PRD #2829). No ssh may be started with it afterwards.
        pub(crate) fn remove(&self) {
            remove_if_regular_file(&self.path);
        }
    }

    impl Drop for ProbeConfig {
        fn drop(&mut self) {
            self.remove();
        }
    }

    /// Clear away what processes that are gone left in this user's tunnel
    /// directory ([`reap_orphaned_tunnels`]). Opening a tunnel does the same;
    /// an app whose every deck is reached without one never opens any
    /// (PRD #2829).
    pub fn sweep_leftovers() {
        if let Ok(dir) = tunnel_socket_dir() {
            reap_orphaned_tunnels(&dir);
        }
    }

    /// What a one-shot probe produced.
    #[derive(Debug, Clone)]
    pub struct ProbeOutput {
        /// `None` when the deadline killed the child.
        pub status: Option<i32>,
        /// Captured stdout, lossily decoded. Remote-controlled.
        pub stdout: String,
        /// Captured stderr, lossily decoded and **raw** — this is the value
        /// [`crate::remote::classify_ssh_error_with_remedy`] matches against,
        /// and stripping first could only ever create matches the raw text
        /// lacked. Render [`Self::stderr_text`] instead.
        pub stderr: String,
        /// Either stream reached the cap, so what is here is a prefix.
        pub truncated: bool,
        /// The deadline fired.
        pub timed_out: bool,
    }

    impl ProbeOutput {
        /// The probe's stderr, scrubbed of control and bidi bytes — the copy
        /// that may be **rendered**, exactly as [`RemoteTunnel::stderr_text`]
        /// is for the tunnel's.
        pub fn stderr_text(&self) -> String {
            crate::remote::without_ssh_advice(&crate::untrusted_text::strip_control_and_bidi(
                &self.stderr,
                true,
            ))
        }
    }

    /// Run one bounded, non-interactive `ssh` invocation and capture it.
    ///
    /// Bounded in both directions by [`crate::remote::run_local_bounded`]: a
    /// wallclock kill so a stalled child cannot pin the GUI, and a per-stream
    /// capture cap so a flooding peer cannot grow this process's memory. stdin
    /// is nulled by that helper, which matters here for the same reason
    /// `BatchMode=yes` does — a GUI has no terminal for a prompt to reach.
    pub fn run_probe(ssh: &SshProgram, args: &[String]) -> Result<ProbeOutput, TunnelError> {
        let mut command = Command::new(ssh.path());
        for arg in args {
            command.arg(arg);
        }
        let capture = crate::remote::run_local_bounded(
            &mut command,
            PROBE_DEADLINE_SECS,
            PROBE_CAPTURE_BYTES,
        )
        .map_err(|source| TunnelError::Spawn {
            program: ssh.path().to_string_lossy().into_owned(),
            source,
        })?;
        Ok(ProbeOutput {
            status: capture.status.and_then(|status| status.code()),
            stdout: String::from_utf8_lossy(&capture.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&capture.stderr).into_owned(),
            truncated: capture.truncated,
            timed_out: capture.timed_out,
        })
    }

    /// The shell snippet the discovery probe runs on the far host.
    ///
    /// It is the remote half of [`crate::platform::paths::attach_socket_path`]
    /// and of [`crate::endpoint_resolve::client_attach_socket_path`], in the
    /// order those resolve: the explicit override, then `$XDG_RUNTIME_DIR`,
    /// then the per-uid temp-dir fallback — and in that last case the new
    /// `dot-agent-deck-{uid}/attach.sock` spelling first, with issue #1121's
    /// pre-#1121 `dot-agent-deck-attach-{uid}.sock` consulted only if nothing
    /// is at the new one. **It has to be re-stated rather than derived**,
    /// because OpenSSH expands neither `~` nor an environment variable on the
    /// remote side of `-L` and the far host's `XDG_RUNTIME_DIR` and uid are not
    /// knowable from here — which is the whole reason
    /// [`crate::remote_tunnel::RemoteSocketPath`] is stored rather than
    /// computed.
    ///
    /// # The first rung is not a filesystem test at all (issue #1174)
    ///
    /// Everything below the `for` loop is the **fallback**, and the paragraph
    /// above describes it. The snippet's first move is to run the far host's
    /// own `dot-agent-deck daemon endpoint`, which answers from inside this
    /// program rather than from a shell restatement of it: it resolves the path
    /// with [`crate::endpoint_resolve::served_attach_endpoint`] itself — the
    /// answer of [`crate::platform::paths::resolve_attach_socket_path`], or, on
    /// its temp-dir fallback arm when nothing answers there, a relocated
    /// endpoint that does (issue #1173) — runs
    /// [`crate::platform::fsperm::verify_endpoint_trusted`] on it, completes a
    /// bounded attach-protocol `Hello` against whatever is listening, and
    /// prints the path only when both of those pass.
    ///
    /// Two things that buys, stated at their real width:
    ///
    /// - **An untrusted endpoint is no longer forwarded.** A mode check has no
    ///   portable `test` spelling, so no rung below has one or can: a socket at
    ///   `0666` is refused by the resolver and by no clause beneath it. That
    ///   refusal **binds** — exit `1` ends the snippet with no path at all,
    ///   rather than dropping to a rung that would print the same path
    ///   unchecked. Without that, every check here would be advisory (PR #1191
    ///   review, P1).
    /// - **A live process is observed at all.** The `Hello` is the only clause
    ///   in this snippet that looks at anything but an inode, and an inode
    ///   outlives the process that bound it.
    ///
    ///   **Be exact about what that buys today, because the obvious claim is
    ///   too strong.** A dead endpoint exits `3`, not `1`, so the snippet falls
    ///   through and the rungs below still name the path — the user still gets
    ///   `DeckNotAnswering`, exactly as before. That is deliberate: `3` is what
    ///   lets a dead *first* candidate yield to a live *second* one, which is
    ///   the case that arises once there is more than one candidate to try. The
    ///   stale-inode gain is therefore latent rather than user-visible here.
    /// - **One implementation of the rule instead of two**, which is the
    ///   maintenance half and is immediate.
    ///
    /// **It is not authentication, and nothing here should be read as claiming
    /// it is.** A completed `Hello` proves that something is listening and
    /// speaks this wire; it does not prove that something is the deck's daemon.
    /// An attacker who is already running **as the remote login user** can bind
    /// a `0o600` socket of their own at the path and can replace the very
    /// binary this rung invokes, so against that actor the resolver adds no
    /// refusal. What it closes is the foreign-uid and the stale-inode cases.
    /// Making a forwarded endpoint self-describing needs the remote end to
    /// assert an identity **in-band** — issue #1189, and
    /// `docs/develop/remote-endpoint-discovery.md` for why that is a different
    /// kind of change rather than a bigger one.
    ///
    /// # Why the fallback stays
    ///
    /// A remote host whose binary predates this subcommand exits `2` (clap
    /// reports an unrecognised subcommand), one that is not installed at all
    /// fails `[ -x ]`, and either way the loop drops through to the rungs below
    /// — so discovery against those hosts is exactly what it was, and no host
    /// has to be upgraded before a desktop can be.
    ///
    /// **Read the codes rather than "zero or not".** `0` and `1` are the two
    /// answers, and everything else is "this host could not tell me": `2` from
    /// clap, `126`/`127` from the shell, and `3` from the command itself when
    /// it looked and learned nothing. Collapsing `1` into that set is precisely
    /// the defect the review found — it would let a `0666` listener the
    /// resolver had just rejected be printed by the rung below and forwarded.
    ///
    /// `[ -x "$dad_cmd" ]` and not `command -v "$dad_cmd"` for the absolute
    /// candidate, because `command -v` on an **absolute** path answers about
    /// existence rather than executability in `dash` and `busybox sh`: measured,
    /// `command -v /etc/hostname` exits 0 in both, and 1 in `bash`. `command -v`
    /// is the right tool for the *PATH* candidate, where the lookup does test
    /// executability, and the wrong question for the absolute one.
    ///
    /// **That is a clarity choice and not a defence, which is worth saying
    /// because the obvious stronger claim is false.** Writing the absolute
    /// candidate with `command -v` produces the same answer in every case
    /// tested: a non-executable file passes the predicate, the invocation then
    /// fails to exec, and `|| continue` catches that — measured at rc `126`
    /// under `dash`, `bash` and `busybox sh` alike. The mutation was run, and
    /// none of the tests below distinguishes the two spellings. So `[ -x ]` is
    /// here because it asks what this line means to ask, not because something
    /// gets through without it.
    ///
    /// The candidates are tried in order: `~/.local/bin` — the path
    /// [`crate::remote`]'s installer writes, often absent from the `PATH` of a
    /// non-interactive `ssh` command — then `PATH`, then Homebrew's `bin` at
    /// each of its default prefixes (issue #1372). The last rung is there
    /// because Homebrew puts itself on `PATH` from a login profile, which a
    /// non-interactive `ssh` command does not read, so a host whose only deck
    /// came from `brew` would otherwise have no candidate at all. This probe
    /// runs for a deck the desktop knows by its ssh settings rather than by a
    /// `remotes.toml` entry, so it cannot use the binary path `remote add`
    /// records there; it looks where Homebrew would have put one instead.
    ///
    /// `2>/dev/null` on the invocation, for one narrow reason rather than
    /// tidiness. An older remote build's clap diagnostic would otherwise land
    /// in the probe's captured stderr, and `discover_socket` reads that stream
    /// on its failure path to decide between two *states*: it reports
    /// `NoRemoteSocket` — "this run could not learn a path" — only when the
    /// captured stderr is **empty**, and `TransportFailed` otherwise. So a
    /// diagnostic we expect and have already handled would downgrade an honest
    /// answer into a transport error the user cannot act on. Note how narrow
    /// that is: on the ordinary older-build path the snippet exits 0 with a
    /// path from the rungs below that parses, `discover_socket` returns before
    /// it reaches the classification, and the captured stderr is not read.
    ///
    /// Measured under `dash` (this repo's `/bin/sh`), `bash` and `busybox sh`,
    /// which agree on every one of the cases above. The snippet is executed as
    /// a program rather than string-matched by `tunnel_tests`'
    /// `the_probe_prefers_a_resolver_that_answers` and its neighbours, each of
    /// which runs it under every `sh` the machine has.
    ///
    /// # What the fallback's own clauses do (issue #1121)
    ///
    /// Keep it in step with those functions. The two ends drifting shows up as
    /// a discovered path that never forwards, which reads to the user as a deck
    /// that is not running — and the fallback branch is where that bites
    /// hardest, because the far host is exactly where `XDG_RUNTIME_DIR` is
    /// commonly unset and it may well be running a build older or newer than
    /// this one.
    ///
    /// The compatibility choice is made by `[ -S … ] && [ ! -h … ] && [ -O … ]`
    /// rather than by guessing, which is the closest a shell snippet gets to
    /// the client's own connect probe. Where neither candidate qualifies the
    /// **new** spelling is printed, matching what a fresh daemon over there
    /// would bind.
    ///
    /// **`-O` — "owned by the effective uid" — is the part issue #1121 round
    /// two added, and it is here because of the ordering rather than because of
    /// `-S`.** The legacy rung was printed with no test at all before this
    /// change, so the ability to plant something at it is not new; what *is*
    /// new is that a candidate at the per-uid directory path outranks the
    /// legacy one, so a foreign uid who wins the directory race on the remote
    /// host could shadow a legitimate legacy daemon merely by creating an entry.
    ///
    /// **Requiring ownership narrowed that; on its own it did not remove it,
    /// and this comment said it did.** `-S` and `-O` both **follow symlinks**,
    /// so a *symlink* planted at `$dad_new` and pointing at any socket the
    /// invoking user already owns satisfies both and outranks a live legacy
    /// daemon — the shadowing survives the ownership test by not being tested
    /// at the entry that was planted. `[ ! -h … ]` is what removes that route,
    /// on both rungs: the legacy candidate sits in a world-writable sticky
    /// `/tmp`, where planting a name nothing holds is if anything easier than
    /// winning the per-uid directory.
    ///
    /// **State that at its real width.** It is denial of *discovery*, not a
    /// hijack: `-O` still constrains the symlink's target to a socket the
    /// invoking user owns, so a foreign uid cannot put their own listener in
    /// front of the user this way — they can only steer the tunnel at one of
    /// the user's own sockets, which is not the daemon, so the remote deck
    /// reads as unavailable. What none of the three clauses does is prove
    /// anything about *who is listening* on whatever is selected; that is a
    /// gap this probe has always had and needs a trusted resolver on the far
    /// side to close.
    ///
    /// It also brings the two ends of the same decision back into step, which
    /// is what this doc comment is otherwise entirely about: the **local**
    /// resolver's trust check already refuses a symlink outright, whatever it
    /// points at — [`crate::platform::fsperm::verify_endpoint_trusted`], pinned
    /// by `verify_endpoint_trusted_refuses_a_symlink_to_a_trusted_socket`. The
    /// shell snippet was the one side of the pair that did not.
    ///
    /// `-h` rather than `-L`, which is the operator the finding proposed:
    /// `dash`'s own manual documents `-L` as "retained for compatibility with
    /// previous versions of this program. Do not rely on its existence; use
    /// `-h` instead", and `dash` is this repo's `/bin/sh`. `-h` is also the one
    /// POSIX `test` defines. Measured, on a symlink to a socket this uid owns:
    /// `dash`, `bash` and `busybox sh` each answer true for all of `-S`, `-O`,
    /// `-L` and `-h` — which is both the confirmation that `-h` is available
    /// and the demonstration of the defect.
    ///
    /// `-O` is **not** in POSIX `test`, and that is deliberate rather than
    /// overlooked. Verified by running it: `dash` (this repo's `/bin/sh`) and
    /// `busybox sh` both implement it, as do `bash`, `ksh` and `zsh`. A shell
    /// that does not prints an "unexpected operator" diagnostic and returns
    /// non-zero, which makes the `&&` false, the branch untaken and the snippet
    /// fall through to printing the new spelling — a safe degradation to
    /// exactly the pre-#1121 answer, still exiting 0. The negated clause
    /// degrades the same way and was measured in its own shape rather than
    /// assumed to: `[ ! -Q "$f" ]` with an operator no shell knows errors in
    /// `dash`, `bash` and `busybox sh` alike and the rung is **not** taken, so
    /// `!` never turns a diagnostic into a selection. Adding `-h` therefore
    /// narrows the set of shells neither rung works on by nothing at all, since
    /// each already requires the less portable `-O`.
    ///
    /// `${TMPDIR:-/tmp}` is the remote's temp dir. It does not reproduce
    /// `std::env::temp_dir()` literally — that function honours an **empty**
    /// `TMPDIR` and yields a relative path — and the two are kept in step from
    /// the *other* end: [`crate::platform::paths::fallback_endpoint_dir`]
    /// normalises an empty `TMPDIR` to `/tmp` so that both sides answer the
    /// same thing. This comment used to claim the divergence was harmless
    /// because a relative endpoint "the daemon cannot bind" meant there was no
    /// live daemon to find. That was wrong: `bind(2)` accepts a relative
    /// pathname perfectly well, so the daemon really would have bound one
    /// relative to its own cwd while this probe answered `/tmp/...` and
    /// discovery reported a running remote deck as unavailable. The legacy
    /// candidate keeps its literal `/tmp` for the reason
    /// [`crate::platform::paths::legacy_attach_socket_path`] records: that is
    /// what older builds hardcoded, with no `$TMPDIR` consultation at all.
    ///
    /// Keep the fallback in step with those functions. The two ends drifting
    /// shows up as a discovered path that never forwards, which reads to the
    /// user as a deck that is not running. The resolver rung is what shrinks
    /// that standing obligation — it cannot drift, because it *is* the
    /// function — but it does not retire it while the fallback exists.
    ///
    /// `id -u` rather than `$UID` because `$UID` is not POSIX and a `dash`
    /// login shell leaves it unset. `printf` rather than `echo` for the reason
    /// every portable script uses it. Nothing here interpolates a value from
    /// this side, so there is no quoting decision to get wrong.
    pub const REMOTE_SOCKET_PROBE: &str = concat!(
        // The resolver rung (issue #1174). See the doc comment above: this is
        // the only clause in the snippet that observes a live process. `0` and
        // `1` are the two answers — a path, or a binding refusal that ends the
        // snippet — and every other code falls through to the rungs below,
        // which is the compatibility path for a host whose binary is older than
        // the subcommand or is not installed at all.
        "for dad_cmd in \"${HOME:-}/.local/bin/dot-agent-deck\" \"$(command -v dot-agent-deck 2>/dev/null)\" ",
        // Homebrew's `bin` at each of `crate::remote::HOMEBREW_PREFIXES`
        // (issue #1372) — `the_probe_names_every_homebrew_prefix` keeps the
        // two lists in step.
        "/opt/homebrew/bin/dot-agent-deck /usr/local/bin/dot-agent-deck ",
        "/home/linuxbrew/.linuxbrew/bin/dot-agent-deck; do ",
        "[ -n \"$dad_cmd\" ] && [ -x \"$dad_cmd\" ] || continue; ",
        "dad_answer=$(\"$dad_cmd\" daemon endpoint 2>/dev/null); dad_rc=$?; ",
        "if [ \"$dad_rc\" = 0 ] && [ -n \"$dad_answer\" ]; ",
        "then printf '%s\\n' \"$dad_answer\"; exit 0; fi; ",
        "if [ \"$dad_rc\" = 1 ]; then exit 0; fi; ",
        "done; ",
        "if [ -n \"${DOT_AGENT_DECK_ATTACH_SOCKET:-}\" ]; then ",
        "printf '%s\\n' \"$DOT_AGENT_DECK_ATTACH_SOCKET\"; ",
        "elif [ -n \"${XDG_RUNTIME_DIR:-}\" ]; then ",
        "printf '%s/dot-agent-deck-attach.sock\\n' \"$XDG_RUNTIME_DIR\"; ",
        "else ",
        "dad_uid=$(id -u); ",
        "dad_new=\"${TMPDIR:-/tmp}/dot-agent-deck-$dad_uid/attach.sock\"; ",
        "dad_old=\"/tmp/dot-agent-deck-attach-$dad_uid.sock\"; ",
        "if [ -S \"$dad_new\" ] && [ ! -h \"$dad_new\" ] && [ -O \"$dad_new\" ]; ",
        "then printf '%s\\n' \"$dad_new\"; ",
        "elif [ -S \"$dad_old\" ] && [ ! -h \"$dad_old\" ] && [ -O \"$dad_old\" ]; ",
        "then printf '%s\\n' \"$dad_old\"; ",
        "else printf '%s\\n' \"$dad_new\"; fi; ",
        "fi"
    );

    /// The options forced on every tunnel, in the `Key=Value` spelling both
    /// `-o` and an ssh config file accept.
    ///
    /// This is [`crate::remote`]'s `apply_observation_options` **minus
    /// `ClearAllForwardings`** — a forward is the entire point here — plus the
    /// ones a long-lived forward needs. `apply_observation_options` has ten, so
    /// **nine** are inherited; **eight** are added here
    /// (`BatchMode`, `ExitOnForwardFailure`, `StreamLocalBindUnlink`,
    /// `StrictHostKeyChecking`, `ConnectTimeout`, `ServerAliveInterval`,
    /// `ServerAliveCountMax`, and `StreamLocalBindMask` via
    /// [`forced_last_wins_options`]); 9 + 8 = 17, which is what this function
    /// and its sibling emit between them. (An earlier version of this comment
    /// said "ten inherited … plus four", which was wrong twice over.)
    ///
    /// Each inherited one keeps the reason written at that function; the sharp
    /// one is `ForwardAgent=no`, because a `Host *` block carrying
    /// `ForwardAgent yes` would otherwise expose the laptop's ssh-agent to the
    /// endpoint for the life of the tunnel, and a GUI cannot show the user what
    /// their own ssh config delegated on their behalf.
    ///
    /// # Why there are two channels, and why neither alone is enough
    ///
    /// `-o` reaches the `ssh` process we spawn and nothing else. When
    /// `endpoint.jump()` is set, OpenSSH implements `ProxyJump` by synthesising
    /// an implicit `ProxyCommand` that runs a **fresh `ssh`** carrying only
    /// `-l`, `-p`, `-J`, `-F` and `-v` — not one `-o` survives. Measured on
    /// OpenSSH 10.2p1, with `Host * / ForwardAgent yes` in the user's config
    /// and every option below on the command line, the *jump* hop resolved
    /// `forwardagent yes`, `batchmode no` and `stricthostkeychecking false`. So
    /// the user's ssh-agent was forwarded to the bastion for the whole life of
    /// the tunnel, with the GUI showing nothing — which is precisely the
    /// condition `ForwardAgent=no` exists to prevent.
    ///
    /// `-F` **is** propagated into that implicit `ProxyCommand`, so a generated
    /// config is the one channel that reaches both hops. [`tunnel_config_text`]
    /// builds it: a leading `Host *` block carrying these options, then
    /// `Include`s of the user's and the system's own config, then a trailing
    /// `Host *` block carrying [`forced_last_wins_options`]. Re-measured with
    /// that file in place: the jump hop resolves `forwardagent no`,
    /// `batchmode yes`, `stricthostkeychecking true`, `updatehostkeys false`
    /// and `streamlocalbindmask 0177`.
    ///
    /// The `-o` flags stay because they are what holds if the file is ever
    /// read differently than we expect, and because they cost nothing: the
    /// values are identical, so first-value-wins makes the duplication inert.
    ///
    /// # Why `StrictHostKeyChecking=yes` is here, when the doctor refuses it
    ///
    /// `apply_observation_options` deliberately does not set it, and the reason
    /// given there does not transfer: a diagnostic is exactly what you reach
    /// for on a host you have not connected to yet, so failing it closed makes
    /// the command useless when it is most wanted. A **tunnel** to a host whose
    /// key is not yet trusted is the opposite — it is a long-lived data channel
    /// the GUI presents as trusted, carrying agent names, cwd paths, prompts
    /// and hook payloads. Under a user config `StrictHostKeyChecking no` there
    /// was no host-key check at all, and an on-path attacker who answered
    /// instead of the real host got a healthy-looking remote deck; nothing in
    /// the app could notice, by construction, because the local inode trust
    /// check is correctly not run against a forwarded socket.
    ///
    /// What forcing `yes` actually costs, enumerated rather than asserted:
    ///
    /// - against the default `ask`: **nothing**. `BatchMode=yes` is also forced
    ///   and disables host-key confirmation, so `ask` already fails on an
    ///   unknown key.
    /// - against `yes`: nothing.
    /// - against `accept-new`: an unknown key now fails instead of being
    ///   silently persisted. The user accepts it by running the command
    ///   [`crate::remote::SshError::HostKeyVerificationFailed`] names, which
    ///   their own `accept-new` then makes a one-step operation.
    /// - against `no`/`off`: the tunnel now refuses a host it cannot verify.
    ///   That is the whole point.
    ///
    /// What is **not** here, and the residue it leaves:
    ///
    /// - `UserKnownHostsFile`, `GlobalKnownHostsFile` and `KnownHostsCommand`.
    ///   Pointing any of them anywhere decides *which* keys count as trusted on
    ///   the user's behalf, which is not a decision an app that cannot show a
    ///   fingerprint should take — and `KnownHostsCommand` in particular is how
    ///   CA- and inventory-driven fleets legitimately distribute host keys. So
    ///   we force that the check happens; the user's config decides what it
    ///   passes. **Residual (PRD #741 final audit F2):** all three are
    ///   inherited on both hops, measured, so a config carrying a
    ///   `KnownHostsCommand` that answers with whatever key the server presents
    ///   satisfies the forced `yes` against any host, and a
    ///   `UserKnownHostsFile /dev/null` costs availability instead (no key,
    ///   strict, `BatchMode` — the tunnel refuses). All three *are* forceable
    ///   first-value-wins from the leading block; the trade was judged the
    ///   wrong way round. PRD #741 M10's `Test connection` discloses the
    ///   resolved source beside the inherited forwards, which is the same
    ///   answer A3 got.
    /// - `ClearAllForwardings`. It clears command-line forwards too, so it
    ///   would clear our own `-L`, and OpenSSH has no per-direction
    ///   alternative. **Residual (audit A3):** on the direct hop the user's
    ///   `RemoteForward`, `DynamicForward` and `LocalForward` are inherited for
    ///   the whole life of the tunnel. Measured with
    ///   `Host * { RemoteForward 9999 localhost:22; DynamicForward 1080 }`:
    ///   both resolve. `remote doctor` refuses to create such a forward at all
    ///   and calls it a criterion violation
    ///   ([`crate::remote::apply_observation_options`]'s docs); the tunnel makes
    ///   the same exposure for orders of magnitude longer and says nothing.
    ///   `ExitOnForwardFailure=yes` sharpens it in a second, non-obvious way: a
    ///   config `RemoteForward` that fails to bind now kills the tunnel,
    ///   because that option applies to **every** requested forward, not only
    ///   ours. The *jump* hop is exempt and that is measured rather than
    ///   assumed — `-J` invokes it with `-W`, which sets
    ///   `clearallforwardings yes`, so the user's forwards reach the direct hop
    ///   only. PRD #741 M10's `Test connection` is where this becomes visible:
    ///   `crate::remote_doctor` already parses `ssh -G`'s
    ///   `localforward`/`remoteforward`/`dynamicforward` lines, so it can show
    ///   the resolved forwards without new parsing.
    /// - Anything that would stop the user's config running code. **Residual:**
    ///   `ProxyCommand`, `Match exec` (which runs at config-parse time on
    ///   *every* invocation, and is not closed by `PermitLocalCommand=no` —
    ///   measured), `KnownHostsCommand`, and `PKCS11Provider` /
    ///   `SecurityKeyProvider` `dlopen`s. None is closable without breaking
    ///   `ProxyJump`, which DECISION 1A exists to inherit. A config `Hostname`
    ///   inside a `Host` block likewise silently retargets the connection, so
    ///   `describe()` can name a different host than ssh reaches.
    /// - On macOS, nothing here bounds an orphan `ssh` after a force-quit:
    ///   `process_cmdline_mentions` is Linux-only, so
    ///   [`reap_orphaned_tunnels`] unlinks the socket and leaves the process
    ///   running (audit B5). It holds an authenticated session until its
    ///   keepalives notice a dead link, or indefinitely if the far end stays
    ///   up. `proc_pidpath` / `sysctl KERN_PROCARGS2` would close it.
    fn forced_options() -> Vec<String> {
        let mut options: Vec<String> = [
            // A GUI has no tty. Without BatchMode ssh tries to read the
            // host-key prompt from a closed stdin and fails anyway — but the app
            // gets an *unclassified* failure, and on a Linux desktop with
            // SSH_ASKPASS and DISPLAY set ssh may instead pop a third-party
            // dialog this app did not draw and cannot control.
            "BatchMode=yes",
            // Without this ssh happily stays up having failed to bind the
            // forward, leaving a live child and no socket — a healthy-looking
            // tunnel that carries nothing.
            "ExitOnForwardFailure=yes",
            // Forces the host-key CHECK to happen. It does not decide what the
            // check is anchored to — `KnownHostsCommand`, `UserKnownHostsFile`
            // and `GlobalKnownHostsFile` are all inherited, measured on both
            // hops, and a `KnownHostsCommand` that emits whatever key the
            // server presents satisfies a forced `yes` against any host (PRD
            // #741 final audit **F2**; this comment used to call forcing `yes`
            // "the one control that decides whether the far end is the host the
            // user asked for", which is one quantifier too wide).
            //
            // Those three are forceable — measured, `KnownHostsCommand none`
            // from the leading block wins — and deliberately not forced: they
            // are how CA- and inventory-driven fleets distribute host keys, and
            // a per-project `UserKnownHostsFile` is ordinary. This is inside
            // DECISION 1A's trust boundary, so the answer is the same one the
            // inherited forwards got — disclose it, in `Test connection`.
            //
            // See this function's docs for why the doctor's reason for omitting
            // it does not transfer to a long-lived tunnel, and for what forcing
            // `yes` costs against each of the four values a user config can
            // hold.
            "StrictHostKeyChecking=yes",
            // StreamLocalBindUnlink defaults to `no`, which means a second
            // tunnel against an existing socket file fails to forward at all
            // rather than replacing it. We also clear the path ourselves before
            // spawning (see `clear_stale_socket`); both are here because the
            // unlink ssh performs is bounded to a path we chose inside a
            // directory we created 0o700, which is what makes it safe to let it
            // happen at all.
            "StreamLocalBindUnlink=yes",
            // Inherited from `apply_observation_options`, minus
            // ClearAllForwardings. Never join or spawn a shared master: a
            // pre-existing master would carry the user's own forwards and
            // outlive this child, taking the tunnel's lifetime out of the app's
            // hands.
            "ControlMaster=no",
            "ControlPath=none",
            // A transport must run no side effects on the laptop, and
            // connecting must not rewrite known_hosts.
            "PermitLocalCommand=no",
            "UpdateHostKeys=no",
            // Delegation. ClearAllForwardings never covered these (verified
            // against OpenSSH 10.2 in `apply_observation_options`), and they are
            // the ones that hand the far end a capability rather than a channel.
            "ForwardAgent=no",
            "ForwardX11=no",
            "ForwardX11Trusted=no",
            "GSSAPIDelegateCredentials=no",
            "AddKeysToAgent=no",
        ]
        .iter()
        .map(|option| (*option).to_string())
        .collect();
        options.push(format!("ConnectTimeout={TUNNEL_CONNECT_TIMEOUT_SECS}"));
        options.push(format!(
            "ServerAliveInterval={TUNNEL_KEEPALIVE_INTERVAL_SECS}"
        ));
        options.push(format!("ServerAliveCountMax={TUNNEL_KEEPALIVE_COUNT_MAX}"));
        options
    }

    /// The forced options OpenSSH resolves **last**-value-wins, which therefore
    /// have to be emitted *after* the `Include`s rather than before them.
    ///
    /// # This is not a style choice and getting it wrong is silent
    ///
    /// Almost every ssh option is first-value-wins: `readconf.c` assigns only
    /// when the field is still at its sentinel, which is why a leading `Host *`
    /// block beats whatever the user's config says later, and why `-o` (parsed
    /// before any config file) beats both. `StreamLocalBindMask` is parsed with
    /// an **unconditional** assignment, so for it the *last* value wins and the
    /// usual reasoning inverts. Measured on OpenSSH 10.2p1, all three cases:
    ///
    /// ```text
    /// ours first in the file, theirs second   -> streamlocalbindmask 00     (theirs)
    /// theirs first in the file, ours second   -> streamlocalbindmask 0177   (ours)
    /// -o StreamLocalBindMask=0022, theirs in the config -> 00              (theirs)
    /// ```
    ///
    /// So the audit's suggested fix for this finding — "add
    /// `StreamLocalBindMask=0177` to `forced_options()`" — does **not** hold:
    /// on the command line, and in the leading block, the user's config still
    /// wins. A trailing `Host *` block after the `Include`s is the only channel
    /// that forces it, which is why this list exists separately instead of
    /// being folded into [`forced_options`].
    ///
    /// # Why it matters
    ///
    /// OpenSSH's default is `0177`, giving a `0600` forwarded socket — but it
    /// is a config option, and where we were silent a user config
    /// `StreamLocalBindMask 0000` made the socket world-readable and
    /// world-writable. Nothing in this module checks the mode: the local trust
    /// check is deliberately not run against a forwarded socket, and
    /// `await_forward` treats any socket inode as readiness. So the only thing
    /// keeping a foreign uid off the channel to the remote daemon was the
    /// `0700` directory [`tunnel_socket_dir_in`] creates — which does hold
    /// (`ensure_owner_only_dir` fails closed on a foreign-owned squatter), but
    /// held alone. This restores the second leg.
    ///
    /// Kept in the file only, not also on the command line, precisely because
    /// `-o` is the weaker channel for it and a duplicate there would read as
    /// though it were doing something.
    fn forced_last_wins_options() -> Vec<String> {
        vec!["StreamLocalBindMask=0177".to_string()]
    }

    /// The default `-F` path, i.e. the user's own ssh config.
    ///
    /// The literal `~/.ssh/config` rather than a resolved path: OpenSSH
    /// tilde-expands an `Include` against `getpwuid()->pw_dir`, which is
    /// exactly what it uses to find this file when no `-F` is given, so the
    /// literal form reproduces the default byte for byte and needs no `HOME`
    /// lookup of our own.
    pub const USER_SSH_CONFIG_INCLUDE: &str = "~/.ssh/config";

    /// The system-wide ssh config, which `-F` otherwise suppresses entirely.
    pub const SYSTEM_SSH_CONFIG_INCLUDE: &str = "/etc/ssh/ssh_config";

    /// The generated ssh config passed as `-F`, as text.
    ///
    /// Pure so the whole layout can be asserted as data, and parameterised on
    /// the two include paths so a test can point them at a `tempfile::tempdir()`
    /// instead of at the developer's real `~/.ssh/config`.
    ///
    /// # The layout, and what each part is load-bearing for
    ///
    /// ```text
    /// Host *
    ///     <forced_options()>                  first-value-wins: must precede the Includes
    /// Include ~/.ssh/config                   DECISION 1A: the user's config still decides
    /// Include /etc/ssh/ssh_config             -F suppresses this file, so put it back
    /// Host *
    ///     <forced_last_wins_options()>        last-value-wins: must follow the Includes
    /// ```
    ///
    /// Six facts this rests on, each measured on OpenSSH 10.2p1 rather than
    /// reasoned from the manual:
    ///
    /// 1. **`-F` is propagated into the implicit `ProxyCommand`** that `-J`
    ///    synthesises (`Setting implicit ProxyCommand from ProxyJump: ssh -F
    ///    <path> -vvv -W '[%h]:%p' bastion`), so this file — and nothing else
    ///    we can pass — reaches the jump hop.
    /// 2. **`Include` of a missing file is not an error.** A user with no
    ///    `~/.ssh/config` resolves cleanly, exit 0. Verified for both the
    ///    absolute and the tilde spelling.
    /// 3. **A second `Host *` block after the `Include`s still applies**, and
    ///    still applies when the included file ends inside a `Match` block.
    /// 4. **`-F` suppresses `/etc/ssh/ssh_config`** (ssh(1) says so), so
    ///    without the second `Include` a site config would silently stop being
    ///    read the moment this file existed. Including it *after* the user's
    ///    preserves ssh's normal precedence, user over system.
    /// 5. **A *relative* `Include` inside the user's own config still resolves
    ///    against `~/.ssh`** even though their file is now reached through
    ///    ours. Measured with a `~/.ssh/config` whose only line was
    ///    `Include d/probe.conf`: the nested file was found and its `Port 2299`
    ///    resolved. The common `Include conf.d/*` pattern therefore survives
    ///    being nested one level deeper.
    /// 6. **A `ProxyJump` the *user's* config supplies gets `-F` propagated
    ///    too** — the interpolation is conditional on `-F` being on the command
    ///    line, not on `-J` being there. Measured with `Host * / ProxyJump
    ///    bastion` in the included file and no `-J` of our own: the implicit
    ///    `ProxyCommand` still carried `-F <path>`. **This is why `-F` is passed
    ///    unconditionally rather than only when `endpoint.jump()` is set.** The
    ///    audit named that case separately — "`ProxyJump` in a `Host *` block
    ///    adds a jump hop with A1's whole problem even when the app passes no
    ///    `-J`" — and a jump-only `-F` would have left it open.
    ///
    /// # The path this file lives at is itself an ssh input
    ///
    /// `-F`'s value is interpolated **unquoted** into the `ProxyCommand` string
    /// OpenSSH hands to `/bin/sh`, and that string is percent-expanded first.
    /// Measured: a `%` in the path fails the connection with
    /// `vdollar_percent_expand: unknown key %d` / `percent_expand: failed`,
    /// which no classifier here names; a space makes the jump hop read
    /// `-F <first-word>` and treat the rest as a destination. That is why
    /// [`check_socket_path`] refuses `%`, whitespace and the shell
    /// metacharacters — the config path is the socket path with a different
    /// extension, so one check covers both.
    ///
    /// The metacharacter half is the one to be careful how you state. With an
    /// existing config file named `a;touch marker;b.conf`, OpenSSH 10.2 **did**
    /// build the injection — `Setting implicit ProxyCommand from ProxyJump: ssh
    /// -F a;touch marker;b.conf -vvv -W '[%h]:%p' bastion` — and then the run
    /// ended without creating the marker, for a reason this investigation did
    /// not isolate. So the honest claim is that the *string reaches* the
    /// `ProxyCommand`, not that 10.2 executes it or that 10.2 refuses it. Since
    /// the app runs against whatever OpenSSH the user has — this module's
    /// standing premise — refusing the byte here is the defence either way.
    pub fn tunnel_config_text(user_include: &str, system_include: &str) -> String {
        let mut text = String::new();
        text.push_str(
            "# Generated by dot-agent-deck for one ssh tunnel (PRD #741 M5). Do not edit:\n\
             # it is rewritten per connection and deleted when the tunnel closes.\n\
             #\n\
             # The ORDER is load-bearing in both directions. See forced_options() and\n\
             # forced_last_wins_options() in src/remote_tunnel.rs before moving a line.\n",
        );
        text.push_str("Host *\n");
        for option in forced_options() {
            text.push_str("    ");
            text.push_str(&option);
            text.push('\n');
        }
        text.push_str("Include ");
        text.push_str(user_include);
        text.push('\n');
        text.push_str("Include ");
        text.push_str(system_include);
        text.push('\n');
        text.push_str("Host *\n");
        for option in forced_last_wins_options() {
            text.push_str("    ");
            text.push_str(&option);
            text.push('\n');
        }
        text
    }

    /// Turn a dead tunnel's exit into the error that says what to do about it.
    ///
    /// Reuses both existing classifiers rather than inventing a third:
    /// [`crate::connect::is_forward_failure_detail`] first, because ssh reports
    /// a forward that could not bind with exit 255 exactly like a transport
    /// failure and sending the user to debug a network path that was never
    /// broken is the misclassification issue #344 already fixed once; then
    /// [`classify_ssh_error`], which already distinguishes host-key failure and
    /// already carries its remedy.
    ///
    /// **Two stderr strings, and which one each argument is for is the whole
    /// point of the signature.** `raw` is matched; `scrubbed` is rendered. See
    /// [`RemoteTunnel::stderr_raw_text`] for what collapsing them cost.
    ///
    /// The host-key remedy is built from the **endpoint**, not from
    /// [`crate::remote::SshTarget`], and that is audit finding A5.
    /// `SshTarget::user_host()` is `[user@]host` — the port is dropped and the
    /// jump host was never in that type — so a tunnel to `deploy@build-box` on
    /// port 2222 through `-J bastion` told the user to run `ssh
    /// deploy@build-box`, which goes to port 22 with no bastion. Either it
    /// fails (dead-end advice) or it succeeds against something unrelated and
    /// the user accepts a host key for `[build-box]:22` — which, because
    /// `known_hosts` keys non-default ports as `[host]:port`, does not satisfy
    /// the tunnel. The app would have induced the user to trust a host key for
    /// a host it never asked them to evaluate.
    fn classify_exit(
        deck: &str,
        endpoint: &RemoteEndpoint,
        raw: &str,
        scrubbed: &str,
        code: Option<i32>,
        remote: &str,
    ) -> TunnelError {
        if crate::connect::is_forward_failure_detail(raw) {
            return TunnelError::ForwardFailed {
                deck: deck.to_string(),
                detail: scrubbed.to_string(),
            };
        }
        // Exit 255 is ssh's own "transport or auth failed". Any other code is
        // ssh exiting for a reason its stderr explains, and `classify_ssh_error`
        // folds anything it cannot name into `Other` with that stderr attached.
        let target = endpoint.ssh_target();
        let source = crate::remote::classify_ssh_error_with_remedy(
            &target,
            raw,
            &endpoint.host_key_remedy(),
        );
        if code == Some(255) || !raw.is_empty() {
            return TunnelError::Ssh {
                deck: deck.to_string(),
                source,
            };
        }
        TunnelError::Ssh {
            deck: deck.to_string(),
            source: SshError::Other {
                target: target.user_host(),
                detail: format!(
                    "ssh exited with status {} and said nothing; the forward at {remote} was \
                     never established",
                    code.map(|c| c.to_string()).unwrap_or_else(|| "?".into())
                ),
            },
        }
    }

    /// `killpg` the child's group, tolerating a group that is already gone.
    fn signal_group(pid: i32, signal: i32) {
        // SAFETY: `killpg(2)` is async-signal-safe and the pgid is the child's
        // own pid — `pre_exec`'s `setsid` made it a session and group leader, so
        // this cannot reach any other process group.
        let rc = unsafe { libc::killpg(pid, signal) };
        if rc != 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                tracing::warn!(pid, signal, %error, "killpg on the ssh tunnel failed");
            }
        }
    }

    // -- socket paths -------------------------------------------------------

    /// The private directory forwarded sockets live in.
    ///
    /// `$XDG_RUNTIME_DIR` when it is set — a per-user, mode-0700,
    /// wiped-on-logout directory, which is the correct home for a socket — and
    /// a uid-suffixed directory under the system temp dir otherwise. The
    /// temp-dir fallback mirrors
    /// [`crate::platform::paths::fallback_endpoint_dir`]'s, uid included —
    /// issue #1121 copied this shape over there, so the two are now the same
    /// pattern rather than a reference and an exception — and is created
    /// through
    /// [`crate::platform::fsperm::ensure_owner_only_dir`], which refuses a
    /// symlink and fails closed when it cannot set 0o700 — which is what it
    /// does when another user got there first.
    pub fn tunnel_socket_dir() -> Result<PathBuf, TunnelError> {
        let runtime = std::env::var("XDG_RUNTIME_DIR")
            .ok()
            .filter(|v| !v.is_empty());
        tunnel_socket_dir_in(runtime.as_deref().map(Path::new))
    }

    /// [`tunnel_socket_dir`] against an explicit `$XDG_RUNTIME_DIR`.
    ///
    /// Split out so a test can choose the directory **without setting a
    /// process-global environment variable**. `XDG_RUNTIME_DIR` is read by
    /// `attach_socket_path` and by the daemon's lock-dir resolution, and
    /// `cargo test` runs unit tests as threads in one process, so a test that
    /// mutated it would race every other test in the binary rather than only
    /// its own. (`cargo test-fast` runs nextest, which is process-per-test and
    /// would have hidden that.)
    ///
    /// **The `tunnels` component is load-bearing, not tidiness.**
    /// `$XDG_RUNTIME_DIR/dot-agent-deck` already exists on a developer's machine
    /// and holds the daemon's `*.lock` files. [`reap_orphaned_tunnels`] reads
    /// the whole directory it is given, and while it only ever *acts* on the two
    /// names this module writes, pointing a sweep that deletes at a directory
    /// somebody else also writes is a blast radius with no upside. A dedicated
    /// subdirectory keeps the sweep's reach to files this module created.
    pub fn tunnel_socket_dir_in(runtime_dir: Option<&Path>) -> Result<PathBuf, TunnelError> {
        let dir = match runtime_dir {
            Some(runtime) => runtime.join("dot-agent-deck").join("tunnels"),
            None => std::env::temp_dir().join(format!(
                "dot-agent-deck-tunnels-{}",
                crate::platform::paths::current_uid()
            )),
        };
        crate::platform::fsperm::ensure_owner_only_dir(&dir).map_err(|source| {
            TunnelError::SocketDir {
                dir: dir.to_string_lossy().into_owned(),
                source,
            }
        })?;
        Ok(dir)
    }

    /// Per-open counter behind the nonce in [`socket_file_name`].
    ///
    /// Seeded once from the wall clock and then **incremented**, which is the
    /// difference that makes the uniqueness claim true rather than likely. The
    /// original spelling read `SystemTime::now().subsec_nanos()` afresh per
    /// call and the comment said it "makes the name unique within one process
    /// so two concurrent tunnels never collide" — but two `open()` calls
    /// landing on the same clock tick, or either side of a backwards clock
    /// step, produce the same name, and the consequence is not cosmetic:
    /// `clear_stale_socket` finds a *socket* at that path, which is exactly the
    /// case it is written to remove, so it unlinks it and the second ssh binds
    /// there while the first tunnel's client still holds a path that no longer
    /// names its listener.
    ///
    /// What the counter guarantees, stated at the width it actually holds:
    /// **unique within one process**, by construction. Across processes the pid
    /// carries the distinction, and where a pid has been recycled the clock
    /// seed makes a collision unlikely rather than impossible — which is a
    /// residual the sweep's own pid handling already owns (a recycled pid reads
    /// as live and pins its leftover), not one this counter claims to close.
    static SOCKET_NONCE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    fn next_socket_nonce() -> u32 {
        use std::sync::atomic::Ordering;
        // 0 is the "not seeded yet" marker; a seed that lands on 0 simply gets
        // seeded again on the next call, which costs nothing.
        if SOCKET_NONCE.load(Ordering::Relaxed) == 0 {
            let seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(1);
            // `fetch_max` rather than `store`: two threads racing here must not
            // be able to hand the later one a *lower* starting point than a
            // name already minted.
            SOCKET_NONCE.fetch_max(seed, Ordering::Relaxed);
        }
        SOCKET_NONCE.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    }

    /// A socket file name no other open in this process will produce.
    ///
    /// Two parts, each doing a different job: the **pid** is what
    /// [`reap_orphaned_tunnels`] reads to decide whether the owning app is
    /// still alive, and the **nonce** — a monotonic counter, see
    /// [`next_socket_nonce`] — is what makes the name unique within one process
    /// so two concurrent tunnels cannot collide. Short because the whole path
    /// has to fit in `sun_path`.
    ///
    /// `pub` for the same reason [`owner_pid_from_socket_name`] is: the
    /// uniqueness property is worth asserting directly, and the alternative —
    /// driving [`RemoteTunnel::open`] twice — makes the assertion depend on the
    /// developer's real `$XDG_RUNTIME_DIR` fitting in `sun_path`.
    pub fn socket_file_name() -> String {
        format!(
            "{TUNNEL_FILE_PREFIX}{}-{:08x}.sock",
            std::process::id(),
            next_socket_nonce()
        )
    }

    /// The generated `-F` config beside `socket`.
    ///
    /// Derived rather than chosen so it inherits the socket's whole
    /// provenance — the `0700` directory, the pid the sweep reads, the nonce —
    /// and so [`check_socket_path`]'s charset rules cover it.
    fn config_path_for(socket: &Path) -> PathBuf {
        socket.with_extension("conf")
    }

    /// Refuse a socket path the OS or ssh could not use.
    pub fn check_socket_path(socket: &Path) -> Result<(), TunnelError> {
        // Length first, and on the *bytes*, because that is what `sun_path`
        // holds. Checked before the charset scan so a pathological value costs
        // a comparison rather than a walk.
        let byte_len = socket.as_os_str().as_encoded_bytes().len();
        if byte_len > MAX_UNIX_SOCKET_PATH_BYTES {
            return Err(TunnelError::SocketPathTooLong {
                actual: byte_len,
                max: MAX_UNIX_SOCKET_PATH_BYTES,
                path: socket.to_string_lossy().into_owned(),
            });
        }
        check_tunnel_file_path(socket)
    }

    /// The charset and shape rules every path this module hands to `ssh` must
    /// satisfy, applied to the forwarded socket and to the generated config.
    ///
    /// All four refusals are about what `ssh` does to the *text* of a path, and
    /// each was measured on OpenSSH 10.2p1 rather than reasoned from the
    /// manual. None of these paths comes from a user's settings: they are built
    /// from `$XDG_RUNTIME_DIR` or `std::env::temp_dir()`, i.e. from the
    /// environment a GUI inherited — which is precisely why they are checked
    /// rather than trusted.
    ///
    /// - **Not UTF-8.** Both the `-L` value and the `-F` value are built by
    ///   lossy conversion, so a non-UTF-8 byte anywhere in the directory makes
    ///   ssh bind a path that is not `self.socket`. What follows is a full
    ///   `ForwardTimeout` blaming the remote for a socket that appeared
    ///   somewhere else.
    /// - **`:`** — ssh splits `-L` on it, so a colon silently re-interprets the
    ///   forward specification rather than failing.
    /// - **`%`** — ssh percent-expands both. `-L '/tmp/tun-%d-x.sock:…'`
    ///   resolved to `/tmp/tun-/home/vfarcic-x.sock`, a path nothing polls; an
    ///   unknown token instead kills ssh with `vdollar_percent_expand: unknown
    ///   key %z` / `percent_expand: failed`, which no classifier here names.
    ///   The `-F` path is expanded too, inside the `ProxyCommand` that `-J`
    ///   synthesises. Note the length check above runs *pre*-expansion, so a
    ///   `%d` could also push the real path past `sun_path`.
    /// - **Whitespace and the shell metacharacters.** `-F`'s value is
    ///   interpolated **unquoted** into that `ProxyCommand` string, which
    ///   OpenSSH hands to `/bin/sh -c`. Measured with a config path containing
    ///   a space: `Executing proxy command: exec ssh -F gen x.conf -vvv -W …`,
    ///   and the jump hop then died on `Can't open user config file gen`. A
    ///   metacharacter is the same shape with a worse ending;
    ///   [`SHELL_METACHARACTERS`] is reused so there is one list.
    fn check_tunnel_file_path(path: &Path) -> Result<(), TunnelError> {
        let Some(text) = path.to_str() else {
            return Err(TunnelError::SocketPathNotUtf8 {
                path: path.to_string_lossy().into_owned(),
            });
        };
        if text.contains(':') {
            return Err(TunnelError::SocketPathHasColon {
                path: text.to_string(),
            });
        }
        if text.contains('%') {
            return Err(TunnelError::SocketPathHasPercent {
                path: text.to_string(),
            });
        }
        for byte in text.bytes() {
            let what = if byte.is_ascii_whitespace() {
                Some(format!("ASCII whitespace (0x{byte:02x})"))
            } else if SHELL_METACHARACTERS.contains(&byte) {
                Some(format!("the shell metacharacter '{}'", byte as char))
            } else if byte.is_ascii_control() || byte == 0x7f {
                Some(format!("a control byte (0x{byte:02x})"))
            } else {
                None
            };
            if let Some(what) = what {
                return Err(TunnelError::SocketPathShellUnsafe {
                    path: text.to_string(),
                    what,
                });
            }
        }
        Ok(())
    }

    /// Remove a leftover inode at `socket` so ssh can bind there.
    ///
    /// A deletion, so it is narrow on purpose: a **symlink** is refused outright
    /// rather than followed, and anything that is not a socket is left alone and
    /// reported. Together with `StreamLocalBindUnlink=yes` this is belt and
    /// braces — either would do on its own, and doing both means neither ssh's
    /// version nor ours is the single point of failure.
    fn clear_stale_socket(socket: &Path) -> Result<(), TunnelError> {
        let metadata = match std::fs::symlink_metadata(socket) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(source) => {
                return Err(TunnelError::SocketPathNotClearable {
                    path: socket.to_string_lossy().into_owned(),
                    source,
                });
            }
        };
        if metadata.file_type().is_symlink() {
            return Err(TunnelError::SocketPathIsSymlink {
                path: socket.to_string_lossy().into_owned(),
            });
        }
        use std::os::unix::fs::FileTypeExt;
        if !metadata.file_type().is_socket() {
            return Err(TunnelError::SocketPathNotClearable {
                path: socket.to_string_lossy().into_owned(),
                source: std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "something that is not a socket is already at this path",
                ),
            });
        }
        std::fs::remove_file(socket).map_err(|source| TunnelError::SocketPathNotClearable {
            path: socket.to_string_lossy().into_owned(),
            source,
        })
    }

    /// Whether `path` is a socket right now, without following a symlink.
    fn is_socket(path: &Path) -> bool {
        use std::os::unix::fs::FileTypeExt;
        std::fs::symlink_metadata(path)
            .map(|metadata| metadata.file_type().is_socket())
            .unwrap_or(false)
    }

    /// Whether the forwarded socket takes connections: `Ok(false)` while there is
    /// no socket at `path`, and an error when there is one and a connect to it
    /// fails. ssh binds the socket, which makes its file appear, before it
    /// listens, and a connect in between is refused.
    ///
    /// Taking a connection is an establishment signal, not a health signal: ssh
    /// takes it before it asks the far end, so what is there is the daemon's
    /// business and the handshake's. The connection is closed unused. ssh passes
    /// it on, and the daemon reads it as a clean end before a first frame.
    ///
    /// `is_socket()` rather than "any inode exists": while `clear_stale_socket`
    /// plus the 0700 directory make a non-socket here near-unreachable,
    /// "near-unreachable" is not the standard every other check in this file is
    /// held to.
    pub(super) fn takes_connections(path: &Path) -> std::io::Result<bool> {
        if !is_socket(path) {
            return Ok(false);
        }
        match crate::platform::ipc::IpcClient::probe(path) {
            Ok(()) => Ok(true),
            // Linux's answer for a full accept queue, which a listening socket
            // has. macOS refuses such a connect, so there it is tried again.
            Err(error)
                if cfg!(target_os = "linux") && error.kind() == std::io::ErrorKind::WouldBlock =>
            {
                Ok(true)
            }
            // Removed since the look above.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Call `look` until it answers `Ok(true)` or `limit` has passed, and return
    /// its last answer. An error from `look` is tried again like `Ok(false)`:
    /// a refused or interrupted connect, or a process out of file descriptors,
    /// can succeed the next time. An error from `still_running`, called after
    /// each look that found nothing, ends the wait at once.
    pub(super) fn await_listener(
        limit: Duration,
        mut look: impl FnMut() -> std::io::Result<bool>,
        mut still_running: impl FnMut() -> Result<(), TunnelError>,
    ) -> Result<std::io::Result<bool>, TunnelError> {
        let deadline = Instant::now() + limit;
        loop {
            // Read before the look, so that the last look comes after the limit
            // however long this process was stalled.
            let last = Instant::now() >= deadline;
            let seen = look();
            if matches!(seen, Ok(true)) {
                return Ok(seen);
            }
            still_running()?;
            if last {
                return Ok(seen);
            }
            std::thread::sleep(FORWARD_READY_POLL);
        }
    }

    /// Remove `path` only if it is still a socket. Used at teardown, where a
    /// failure is not worth reporting but following a symlink would be.
    fn remove_if_socket(path: &Path) {
        if is_socket(path) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Remove `path` only if it is still a regular file. The sidecar's and the
    /// generated config's counterpart to [`remove_if_socket`], and here for the
    /// same reason: both are paths *this* object chose inside a directory this
    /// module created `0700`, and neither deletion should follow a symlink that
    /// appeared at one of them.
    fn remove_if_regular_file(path: &Path) {
        if std::fs::symlink_metadata(path)
            .map(|metadata| metadata.file_type().is_file())
            .unwrap_or(false)
        {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Create `path` with mode `0600` and write `contents`, refusing to follow
    /// a symlink at the target.
    ///
    /// `create_new(true)` is `O_EXCL`, so an existing inode — symlink
    /// included — makes the create fail rather than write through it. A
    /// leftover *regular* file is cleared and retried once, because the only
    /// way one can be there is a pid this process has been given after an
    /// earlier run died holding it, and refusing forever would pin the tunnel
    /// on a stale name. Anything else at the path is left alone and reported.
    ///
    /// **The retry is a check-then-use, and the residual is a refusal rather
    /// than a write** (PRD #741 final audit **F9**). `remove_if_regular_file`
    /// lstats and unlinks, then `open` creates: a same-uid actor who wins the
    /// gap between the two can plant an inode at the path. Enumerated over what
    /// they could plant, every one of them lands on the second `open`'s
    /// `O_EXCL` — a symlink, a regular file, a FIFO, a directory all return
    /// `AlreadyExists` (or `IsADirectory`) and the `?` fails the tunnel closed.
    /// So the race buys a denial of service inside a `0700` directory this
    /// process created, which a same-uid actor has cheaper ways to cause, and
    /// it never buys a write through a planted inode. That is why this is left
    /// as it stands rather than anchored on an `openat` of a held directory
    /// descriptor: the anchoring would close a window whose far side is already
    /// a closed door.
    ///
    /// `mode(0o600)` rather than the ambient umask closes the inconsistency the
    /// audit noted in `write_sidecar` (B7.5): every other filesystem operation
    /// in this module states its mode or its type, and `std::fs::write` stated
    /// neither.
    fn write_private_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
        use std::io::Write;
        let open = |path: &Path| -> std::io::Result<std::fs::File> {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            crate::platform::fsperm::set_create_mode_owner_only(&mut options);
            options.open(path)
        };
        let mut file = match open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                remove_if_regular_file(path);
                open(path)?
            }
            Err(error) => return Err(error),
        };
        file.write_all(contents)?;
        file.flush()
    }

    /// Record the `ssh` child's pid beside its socket so a later run can
    /// terminate an orphan rather than only unlinking its socket.
    fn write_sidecar(socket: &Path, ssh_pid: u32) -> Option<PathBuf> {
        let sidecar = socket.with_extension("ssh");
        match write_private_file(&sidecar, ssh_pid.to_string().as_bytes()) {
            Ok(()) => Some(sidecar),
            Err(error) => {
                // Not fatal: without it an orphan's socket is still unlinked
                // and still never adopted, and the stray process is still
                // bounded by its own keepalives once the far end goes.
                tracing::warn!(%error, sidecar = %sidecar.display(), "could not record the ssh tunnel pid");
                None
            }
        }
    }

    // -- the orphan case ----------------------------------------------------

    /// Sweep `dir` for tunnels an earlier run left behind, and return how many
    /// were cleared.
    ///
    /// # What the orphan case actually is
    ///
    /// If the app is SIGKILLed or force-quit, `Drop` does not run and the `ssh`
    /// child survives holding the forwarded socket. The danger PRD #741 names is
    /// not the leak but the **false-healthy state**: a local trust check would
    /// *pass* against that socket on the next launch, and a naive `exists()`
    /// would read it as a live deck, while the daemon on the far end may be
    /// long gone.
    ///
    /// # What was chosen
    ///
    /// Two answers, and the first is the one that matters:
    ///
    /// 1. **Structural.** Nothing ever adopts an existing socket. Every
    ///    [`RemoteTunnel::open`] mints a name carrying its own pid and a nonce,
    ///    so an orphan's path is one no later run constructs. The trust check is
    ///    not run against a forwarded socket at all, and health is read off the
    ///    child process rather than off the inode. A false-healthy state is
    ///    therefore unreachable rather than defended against, which is the
    ///    difference this milestone was asked to deliver.
    /// 2. **Hygiene.** This sweep, so leftovers do not accumulate forever. It
    ///    is deliberately conservative, because it deletes and it signals:
    ///    - The owner pid comes from the file *name*. `kill(pid, 0)` returning
    ///      `ESRCH` means dead; `EPERM` means alive under another uid, and is
    ///      treated as **alive** — a pid we may not signal is not ours to reap.
    ///    - A live owner is left entirely alone, at any age.
    ///    - The `ssh` child is signalled only when the sidecar names a pid whose
    ///      `/proc/<pid>/cmdline` still contains this exact socket path. That
    ///      evidence requirement is the same discipline
    ///      `xtask/linkage-check`'s temp-dir reaper uses, and it is what makes a
    ///      recycled pid harmless. Where the evidence cannot be read — any
    ///      non-Linux host — the process is left running and only the socket is
    ///      unlinked, which is the conservative direction: a stray tunnel costs
    ///      a connection, and killing the wrong process costs something else.
    ///    - Only the three names this module writes are touched — the socket,
    ///      the `.ssh` pid sidecar and the `.conf` generated ssh config — and
    ///      only when each is a socket, a regular file and a regular file
    ///      respectively. A symlink is never followed.
    ///    - **A leftover is found by any of its three names, not only by its
    ///      socket** (PRD #741 final audit **F6**). A [`ProbeConfig`] never
    ///      binds a socket — it writes the `.conf` and nothing else — so a
    ///      sweep that started from `.sock` entries alone skipped every probe
    ///      leftover forever, while two comments said otherwise. Grouping by
    ///      stem is also what keeps the count honest: one leftover is one
    ///      reap, however many of its three files survived.
    pub fn reap_orphaned_tunnels(dir: &Path) -> usize {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return 0;
        };
        // Stem -> owner pid. `BTreeMap` rather than `HashMap` so the sweep
        // visits leftovers in a stable order, which makes a failing test
        // reproducible.
        let mut leftovers: std::collections::BTreeMap<String, i32> =
            std::collections::BTreeMap::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some((owner, stem)) = owner_pid_from_tunnel_name(name) else {
                continue;
            };
            leftovers.insert(stem.to_string(), owner);
        }
        let mut reaped = 0;
        for (stem, owner) in leftovers {
            if pid_is_live(owner) {
                continue;
            }
            let socket = dir.join(format!("{stem}.sock"));
            let sidecar = socket.with_extension("ssh");
            if let Some(ssh_pid) = read_sidecar_pid(&sidecar)
                && pid_is_live(ssh_pid)
                && process_cmdline_mentions(ssh_pid, &socket.to_string_lossy())
            {
                signal_group(ssh_pid, libc::SIGTERM);
                signal_group(ssh_pid, libc::SIGKILL);
            }
            remove_if_socket(&socket);
            remove_if_regular_file(&sidecar);
            remove_if_regular_file(&config_path_for(&socket));
            reaped += 1;
        }
        reaped
    }

    /// Pull the owning pid and the shared stem out of any of the three names
    /// this module writes: `tun-<pid>-<nonce>.sock`, `.ssh` or `.conf`.
    ///
    /// `None` for anything this module did not write. The stem is what the
    /// three share, so the sweep can reconstruct all three from whichever one
    /// it happened to see.
    fn owner_pid_from_tunnel_name(name: &str) -> Option<(i32, &str)> {
        let (stem, extension) = name.rsplit_once('.')?;
        if !matches!(extension, "sock" | "ssh" | "conf") {
            return None;
        }
        let rest = stem.strip_prefix(TUNNEL_FILE_PREFIX)?;
        let (pid, nonce) = rest.split_once('-')?;
        if nonce.is_empty() || !nonce.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let pid = pid.parse::<i32>().ok().filter(|pid| *pid > 0)?;
        Some((pid, stem))
    }

    /// Pull the owning pid out of `tun-<pid>-<nonce>.sock`. `None` for anything
    /// this module did not write, **including its own `.ssh` and `.conf`
    /// siblings** — this is the socket-only question, and it stays that way
    /// because the daemon-side callers that ask it are asking about a bound
    /// listener. The sweep asks the wider question through
    /// [`owner_pid_from_tunnel_name`], which this delegates to so the two
    /// cannot disagree about what a well-formed name is.
    pub fn owner_pid_from_socket_name(name: &str) -> Option<i32> {
        match owner_pid_from_tunnel_name(name) {
            Some((pid, _)) if name.ends_with(".sock") => Some(pid),
            _ => None,
        }
    }

    fn read_sidecar_pid(sidecar: &Path) -> Option<i32> {
        let metadata = std::fs::symlink_metadata(sidecar).ok()?;
        if !metadata.file_type().is_file() {
            return None;
        }
        let text = std::fs::read_to_string(sidecar).ok()?;
        text.trim().parse::<i32>().ok().filter(|pid| *pid > 0)
    }

    /// `kill(pid, 0)`: `ESRCH` is the only answer that means dead. `EPERM` means
    /// the pid is alive under another uid, which is a pid we must not reap.
    fn pid_is_live(pid: i32) -> bool {
        // SAFETY: signal 0 performs the permission and existence checks without
        // delivering anything.
        let rc = unsafe { libc::kill(pid, 0) };
        if rc == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }

    /// Whether `pid`'s command line still names `needle`.
    ///
    /// Linux only. On every other platform this returns `false`, so the caller
    /// declines to signal rather than signalling without evidence.
    fn process_cmdline_mentions(pid: i32, needle: &str) -> bool {
        #[cfg(target_os = "linux")]
        {
            let Ok(raw) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
                return false;
            };
            String::from_utf8_lossy(&raw).contains(needle)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (pid, needle);
            false
        }
    }
}

#[cfg(unix)]
pub use tunnel::{
    EndpointConnection, ProbeConfig, ProbeOutput, REMOTE_SOCKET_PROBE, RemoteTunnel,
    SYSTEM_SSH_CONFIG_INCLUDE, TunnelHealth, USER_SSH_CONFIG_INCLUDE, build_tunnel_command,
    check_socket_path, owner_pid_from_socket_name, proxy_command_args, reap_orphaned_tunnels,
    remote_command_args, resolved_config_args, run_probe, socket_file_name, sweep_leftovers,
    tunnel_args, tunnel_config_text, tunnel_socket_dir, tunnel_socket_dir_in,
};

#[cfg(test)]
mod tests {
    use super::*;

    // -- the remote discovery probe ----------------------------------------

    /// Run [`REMOTE_SOCKET_PROBE`] (or a variant of it) under `/bin/sh` with a
    /// controlled environment and return the single line it prints.
    ///
    /// Executing the snippet rather than matching substrings of it is the
    /// point: this constant is a *program*, its whole job is to answer with a
    /// path, and a string assertion would pass over a syntax error or an
    /// inverted `-S` test alike.
    ///
    /// `env_clear` for the same reason as [`run_probe_under`]: the snippet's
    /// first rung runs whatever `dot-agent-deck` sits at `$HOME/.local/bin` or
    /// on `PATH`, so an ambient one lets this machine's installed deck answer
    /// instead of the fallback rungs these tests are about. Measured on a
    /// developer box with a deck installed at `~/.local/bin`: the probe
    /// printed nothing where a path was expected and four tests failed, while
    /// CI, with no deck installed, stayed green.
    #[cfg(unix)]
    fn run_socket_probe(snippet: &str, env: &[(&str, &str)]) -> String {
        let output = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(super::tunnel_tests::without_host_homebrew(snippet))
            .env_clear()
            // The fallback rungs call `id -u`.
            .env("PATH", "/usr/bin:/bin")
            .envs(env.iter().copied())
            .output()
            .expect("run the discovery probe under /bin/sh");
        assert!(
            output.status.success(),
            "the probe must exit 0; stderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    #[cfg(unix)]
    fn probe_uid() -> u32 {
        crate::platform::paths::current_uid()
    }

    /// The first two rungs are untouched by issue #1121 and must stay so: an
    /// explicit `DOT_AGENT_DECK_ATTACH_SOCKET` wins outright, and
    /// `$XDG_RUNTIME_DIR` keeps the spelling it has always had. Those are the
    /// two cases a remote host in the field is most likely to be in, and the
    /// compatibility work below must not have disturbed either.
    #[cfg(unix)]
    #[test]
    fn the_probe_still_prefers_the_override_then_xdg_runtime_dir() {
        assert_eq!(
            run_socket_probe(
                REMOTE_SOCKET_PROBE,
                &[("DOT_AGENT_DECK_ATTACH_SOCKET", "/srv/deck/attach.sock")]
            ),
            "/srv/deck/attach.sock"
        );
        assert_eq!(
            run_socket_probe(
                REMOTE_SOCKET_PROBE,
                &[("XDG_RUNTIME_DIR", "/run/user/1000")]
            ),
            "/run/user/1000/dot-agent-deck-attach.sock",
            "the XDG spelling does not move (issue #1121 DECISION 1)"
        );
        assert_eq!(
            run_socket_probe(
                REMOTE_SOCKET_PROBE,
                &[
                    ("DOT_AGENT_DECK_ATTACH_SOCKET", "/srv/deck/attach.sock"),
                    ("XDG_RUNTIME_DIR", "/run/user/1000"),
                ]
            ),
            "/srv/deck/attach.sock",
            "the override outranks XDG"
        );
    }

    /// With neither variable set the probe names the post-#1121 spelling —
    /// `${TMPDIR:-/tmp}/dot-agent-deck-{uid}/attach.sock` — whether or not
    /// anything is listening there. A host with no daemon at all must be told
    /// about the path a fresh one over there would bind, not about the legacy
    /// one.
    #[cfg(unix)]
    #[test]
    fn the_probe_names_the_new_fallback_spelling_by_default() {
        let temp = tempfile::tempdir().expect("tempdir");
        let uid = probe_uid();
        let expected = format!("{}/dot-agent-deck-{uid}/attach.sock", temp.path().display());
        // A developer may have a real legacy socket bound at /tmp; point the
        // legacy rung at this sandbox so it cannot win the fallback probe.
        let probe = REMOTE_SOCKET_PROBE.replace(
            "/tmp/dot-agent-deck-attach-",
            &format!("{}/legacy-", temp.path().display()),
        );

        assert_eq!(
            run_socket_probe(&probe, &[("TMPDIR", &temp.path().to_string_lossy())]),
            expected,
            "nothing bound anywhere: name the path a fresh daemon would bind"
        );

        std::fs::create_dir(temp.path().join(format!("dot-agent-deck-{uid}")))
            .expect("the per-uid endpoint directory");
        let _listener =
            std::os::unix::net::UnixListener::bind(&expected).expect("bind the new endpoint");
        assert_eq!(
            run_socket_probe(&probe, &[("TMPDIR", &temp.path().to_string_lossy())]),
            expected,
            "a live new-spelling endpoint is the answer"
        );
    }

    /// The compatibility branch: nothing at the new spelling, a socket at the
    /// legacy one, so the legacy one is named — which is what lets a newer
    /// desktop discover a remote host still running a pre-#1121 build instead
    /// of reporting a deck that is not there.
    ///
    /// The snippet under test has its legacy prefix rewritten into the
    /// tempdir, because the real one is a literal `/tmp/dot-agent-deck-attach-`
    /// and a unit test has no business binding a socket at the path a live
    /// deck on this machine would use.
    /// [`the_probe_keeps_the_literal_tmp_legacy_prefix`] pins the literal
    /// itself; this pins the order the two candidates are tried in.
    #[cfg(unix)]
    #[test]
    fn the_probe_falls_back_to_the_legacy_spelling_when_only_it_is_bound() {
        let temp = tempfile::tempdir().expect("tempdir");
        let uid = probe_uid();
        let legacy_prefix = format!("{}/legacy-attach-", temp.path().display());
        let snippet = REMOTE_SOCKET_PROBE.replace("/tmp/dot-agent-deck-attach-", &legacy_prefix);
        assert_ne!(
            snippet, REMOTE_SOCKET_PROBE,
            "the rewrite must actually match, or this test proves nothing"
        );

        let legacy = format!("{legacy_prefix}{uid}.sock");
        let _listener =
            std::os::unix::net::UnixListener::bind(&legacy).expect("bind the legacy endpoint");
        assert_eq!(
            run_socket_probe(&snippet, &[("TMPDIR", &temp.path().to_string_lossy())]),
            legacy,
            "an older build's daemon must still be discoverable"
        );

        // …and the moment the new spelling is bound too, it wins again.
        let new_dir = temp.path().join(format!("dot-agent-deck-{uid}"));
        std::fs::create_dir(&new_dir).expect("the per-uid endpoint directory");
        let new = new_dir.join("attach.sock");
        let _new_listener =
            std::os::unix::net::UnixListener::bind(&new).expect("bind the new endpoint");
        assert_eq!(
            run_socket_probe(&snippet, &[("TMPDIR", &temp.path().to_string_lossy())]),
            new.to_string_lossy(),
            "the new spelling outranks the legacy one whenever both are live"
        );
    }

    /// The legacy candidate is spelled with a **literal** `/tmp` and must stay
    /// that way: a pre-#1121 build hardcoded `/tmp` with no `$TMPDIR`
    /// consultation, so on a macOS remote — where `$TMPDIR` is a per-user
    /// directory under `/var/folders/…` — deriving it from `TMPDIR` would look
    /// for the old daemon somewhere it has never bound. The new candidate, by
    /// contrast, must honour `$TMPDIR`, because
    /// [`crate::platform::paths::fallback_endpoint_dir`] uses
    /// `std::env::temp_dir()`.
    #[cfg(unix)]
    #[test]
    fn the_probe_keeps_the_literal_tmp_legacy_prefix() {
        // Derived from the Rust resolvers rather than retyped (round two, N1).
        // The literals used to be spelled out here, so renaming the endpoint
        // file or the directory format on the Rust side left every shell test
        // green while the two ends silently drifted — and a drifted probe reads
        // to the user as a remote deck that is not running.
        let uid = probe_uid().to_string();
        let shell_uid = |path: &std::path::Path| {
            let rendered = path.to_string_lossy().into_owned();
            assert_eq!(
                rendered.matches(&uid).count(),
                1,
                "this derivation only works while the uid appears once in {rendered}"
            );
            rendered.replace(&uid, "$dad_uid")
        };

        let fallback = crate::platform::paths::fallback_attach_socket_path();
        let tail = fallback
            .strip_prefix(std::env::temp_dir())
            .expect("the fallback endpoint lives under the temp dir");
        assert!(
            REMOTE_SOCKET_PROBE.contains(&format!("${{TMPDIR:-/tmp}}/{}", shell_uid(tail))),
            "the new candidate must honour the remote's TMPDIR and match \
             fallback_attach_socket_path: {REMOTE_SOCKET_PROBE}"
        );

        let legacy = shell_uid(&crate::platform::paths::legacy_attach_socket_path());
        assert!(
            legacy.starts_with("/tmp/"),
            "the legacy candidate must stay a literal /tmp path, not {legacy}"
        );
        assert!(
            REMOTE_SOCKET_PROBE.contains(&format!("\"{legacy}\"")),
            "the legacy candidate must match legacy_attach_socket_path: {REMOTE_SOCKET_PROBE}"
        );

        assert!(
            !REMOTE_SOCKET_PROBE.contains("$UID"),
            "$UID is not POSIX and dash leaves it unset: {REMOTE_SOCKET_PROBE}"
        );
    }

    /// Round two, B3 (partial): a candidate another uid owns must not be
    /// preferred. Planting one owned by a *different* uid needs a second
    /// account, so this drives the `-O` clause the way it is actually reachable
    /// from a test — by rewriting it to its inverse (`! -O`) and confirming the
    /// candidate we own is then passed over. A snippet with no ownership clause
    /// at all would pass over nothing and fail here.
    #[cfg(unix)]
    #[test]
    fn the_probe_passes_over_a_candidate_it_does_not_own() {
        let temp = tempfile::tempdir().expect("tempdir");
        let uid = probe_uid();
        let new_dir = temp.path().join(format!("dot-agent-deck-{uid}"));
        std::fs::create_dir(&new_dir).expect("the per-uid endpoint directory");
        let new = new_dir.join("attach.sock");
        let _listener =
            std::os::unix::net::UnixListener::bind(&new).expect("bind the new endpoint");

        let legacy_prefix = format!("{}/legacy-attach-", temp.path().display());
        let inverted = REMOTE_SOCKET_PROBE
            .replace("/tmp/dot-agent-deck-attach-", &legacy_prefix)
            .replace("[ -O ", "! [ -O ");
        assert_ne!(
            inverted, REMOTE_SOCKET_PROBE,
            "the rewrite must actually match, or this test proves nothing"
        );

        // Both candidates now read as foreign-owned, so neither may be
        // preferred and the answer falls through to the new spelling.
        let legacy = format!("{legacy_prefix}{uid}.sock");
        let _legacy_listener =
            std::os::unix::net::UnixListener::bind(&legacy).expect("bind the legacy endpoint");
        assert_eq!(
            run_socket_probe(&inverted, &[("TMPDIR", &temp.path().to_string_lossy())]),
            new.to_string_lossy(),
            "a candidate that fails the ownership test must not be selected"
        );
    }

    /// A **symlink** at the new per-uid candidate must not outrank a live
    /// legacy daemon, even when it points at a socket this very uid owns.
    ///
    /// `-S` and `-O` both follow symlinks, so before `[ ! -h … ]` this exact
    /// arrangement made the probe answer `$dad_new` while the only daemon on
    /// the host was at `$dad_old`. The target is deliberately a socket we own,
    /// because that is the reachable shape: a foreign uid who wins the per-uid
    /// directory cannot make `-O` pass for a socket of their own, so the harm
    /// available to them is denial of discovery rather than a hijack — and a
    /// test that planted a foreign-owned target would need a second account
    /// and would prove the weaker thing.
    #[cfg(unix)]
    #[test]
    fn the_probe_passes_over_a_symlinked_candidate() {
        let temp = tempfile::tempdir().expect("tempdir");
        let uid = probe_uid();
        let legacy_prefix = format!("{}/legacy-attach-", temp.path().display());
        let snippet = REMOTE_SOCKET_PROBE.replace("/tmp/dot-agent-deck-attach-", &legacy_prefix);
        assert_ne!(
            snippet, REMOTE_SOCKET_PROBE,
            "the rewrite must actually match, or this test proves nothing"
        );

        // The legitimate daemon: an older build, at the legacy spelling.
        let legacy = format!("{legacy_prefix}{uid}.sock");
        let _legacy_listener =
            std::os::unix::net::UnixListener::bind(&legacy).expect("bind the legacy endpoint");

        // A real socket this uid owns, standing in for whatever the planted
        // link would be aimed at. Somewhere else entirely — the point is that
        // the link's own path is the one that gets ranked.
        let decoy = temp.path().join("some-other.sock");
        let _decoy_listener =
            std::os::unix::net::UnixListener::bind(&decoy).expect("bind the decoy socket");

        // The plant: the per-uid directory exists, and the endpoint name in it
        // is a symlink rather than a socket.
        let new_dir = temp.path().join(format!("dot-agent-deck-{uid}"));
        std::fs::create_dir(&new_dir).expect("the per-uid endpoint directory");
        let new = new_dir.join("attach.sock");
        std::os::unix::fs::symlink(&decoy, &new).expect("plant the symlink at the new candidate");

        // Fixture precondition, measured rather than assumed: the two clauses
        // that were there before this one BOTH pass on the plant. Without this
        // the test could go green on a link that was simply broken.
        for clause in ["-S", "-O"] {
            let probe = format!("if [ {clause} \"$1\" ]; then printf yes; else printf no; fi");
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", &probe, "_"])
                .arg(&new)
                .output()
                .expect("run the clause probe");
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                "yes",
                "fixture precondition: `{clause}` must FOLLOW the symlink and pass, or the \
                 symlink clause is not what this test is measuring"
            );
        }

        assert_eq!(
            run_socket_probe(&snippet, &[("TMPDIR", &temp.path().to_string_lossy())]),
            legacy,
            "a symlink at the new candidate must not shadow the live legacy daemon"
        );

        // And the same plant at the legacy rung falls through to the default
        // rather than being forwarded to: with nothing bound at either real
        // candidate, the answer is the new spelling a fresh daemon would bind.
        drop(_legacy_listener);
        std::fs::remove_file(&legacy).expect("remove the legacy socket");
        std::fs::remove_file(&new).expect("remove the new candidate's symlink");
        std::os::unix::fs::symlink(&decoy, &legacy).expect("plant the symlink at the legacy path");
        assert_eq!(
            run_socket_probe(&snippet, &[("TMPDIR", &temp.path().to_string_lossy())]),
            new.to_string_lossy(),
            "a symlink at the legacy candidate must not be selected either"
        );
    }

    // -- validated ssh arguments -------------------------------------------

    /// The shapes a user actually types must all survive, or the validation is
    /// a refusal machine rather than a boundary. IPv6 is bracketed because ssh
    /// wants it bracketed wherever a `:` could be read as a separator.
    #[test]
    fn a_hostname_accepts_the_shapes_ssh_actually_takes() {
        for good in [
            "build-box",
            "deck.example.com",
            "deck.example.com.",
            "10.0.0.7",
            "[2001:db8::1]",
            "[::1]",
            "[fe80::1%25eth0]",
            "host_1",
            "a",
        ] {
            assert!(
                Hostname::parse(good).is_ok(),
                "{good} is a host somebody has: {:?}",
                Hostname::parse(good)
            );
        }
    }

    /// The refusals, one row per shape, so a mutation that drops any single
    /// check reddens a named row rather than "some test".
    ///
    /// The rows that matter most are the ones a charset alone would not catch:
    /// a **leading `-`** (ssh reads it as an option even though `-` is legal
    /// inside a host name), and the **shell metacharacters**, which are refused
    /// not because the argv is unsafe — it is not, `--` and `Command::arg`
    /// already handle that — but because the value can reach a `ProxyCommand`
    /// in the user's own ssh config and be interpolated into a shell there.
    #[test]
    fn a_hostname_refuses_every_shape_that_could_reach_a_shell() {
        let long = "a".repeat(254);
        let rows: &[(&str, &str)] = &[
            ("", "Empty"),
            ("-oProxyCommand=touch /tmp/pwned", "LeadingDash"),
            ("-", "LeadingDash"),
            (&long, "TooLong"),
            ("build box", "ForbiddenByte"),
            ("build\tbox", "ForbiddenByte"),
            ("build\nbox", "ForbiddenByte"),
            ("build\0box", "ForbiddenByte"),
            ("build\u{7}box", "ForbiddenByte"),
            ("build\u{7f}box", "ForbiddenByte"),
            ("h`id`", "ForbiddenByte"),
            ("h$(id)", "ForbiddenByte"),
            ("h;id", "ForbiddenByte"),
            ("h&id", "ForbiddenByte"),
            ("h|id", "ForbiddenByte"),
            ("h<id", "ForbiddenByte"),
            ("h>id", "ForbiddenByte"),
            ("h'id", "ForbiddenByte"),
            ("h\"id", "ForbiddenByte"),
            ("h\\id", "ForbiddenByte"),
            ("héllo", "ForbiddenByte"),
            ("h*", "ForbiddenByte"),
            ("h/x", "ForbiddenByte"),
            ("::1", "BareIpv6Separator"),
            ("host:22", "BareIpv6Separator"),
            ("fe80::1%eth0", "BareIpv6Separator"),
            ("[::1", "UnclosedBracket"),
            ("[]", "UnclosedBracket"),
        ];
        for (raw, expected) in rows {
            let err =
                Hostname::parse(raw).expect_err(&format!("{raw:?} must be refused as a host name"));
            assert_eq!(
                variant_name(&err),
                *expected,
                "{raw:?} was refused as {err:?}, expected {expected}"
            );
        }
    }

    /// The universal bytes are refused by **every** type, not only by the one
    /// whose tests happen to list them. Written as a loop over boxed
    /// constructors because the types are distinct and the property is shared.
    #[test]
    fn every_ssh_argument_type_refuses_the_universal_bytes() {
        type Parser = Box<dyn Fn(&str) -> Result<(), SshArgumentError>>;
        let parsers: Vec<(&str, Parser, &str)> = vec![
            (
                "Hostname",
                Box::new(|raw| Hostname::parse(raw).map(|_| ())),
                "host",
            ),
            (
                "SshUser",
                Box::new(|raw| SshUser::parse(raw).map(|_| ())),
                "user",
            ),
            (
                "KeyPath",
                Box::new(|raw| KeyPath::parse(raw).map(|_| ())),
                "/k",
            ),
            (
                "HostAlias",
                Box::new(|raw| HostAlias::parse(raw).map(|_| ())),
                "jump",
            ),
            (
                "RemoteSocketPath",
                Box::new(|raw| RemoteSocketPath::parse(raw).map(|_| ())),
                "/s",
            ),
        ];
        for (name, parse, stem) in &parsers {
            assert!(
                parse(stem).is_ok(),
                "{name} must accept its own ordinary value {stem:?}"
            );
            for evil in [
                "\0", " ", "\t", "\n", "\r", "\u{7}", "\u{7f}", "`", "$", ";", "&", "|", "<", ">",
                "(", ")", "'", "\"", "\\", "é",
            ] {
                // On a Windows client `\` is the separator of the native
                // absolute path `KeyPath` stores there (PRD #164 review R1,
                // `deck_list::tests::ssh_destination_takes_a_windows_clients_absolute_identity_path`),
                // and the key path reaches ssh only as the `-i` argument.
                if cfg!(windows) && *name == "KeyPath" && evil == "\\" {
                    continue;
                }
                let candidate = format!("{stem}{evil}");
                let err = parse(&candidate).expect_err(&format!(
                    "{name} must refuse {candidate:?} — it can reach a ProxyCommand"
                ));
                assert_eq!(
                    variant_name(&err),
                    "ForbiddenByte",
                    "{name} refused {candidate:?} for the wrong reason: {err:?}"
                );
            }
            let dashed = format!("-{stem}");
            assert_eq!(
                variant_name(&parse(&dashed).expect_err("a leading dash must be refused")),
                "LeadingDash",
                "{name} must refuse a value ssh would read as an option"
            );
            assert_eq!(
                variant_name(&parse("").expect_err("an empty value must be refused")),
                "Empty",
                "{name} must refuse an empty value"
            );
        }
    }

    /// `DOMAIN\user` is the shape that would otherwise look harmless. It is
    /// refused because `\` is a shell metacharacter, and because OpenSSH does
    /// not want that spelling on the destination anyway.
    #[test]
    fn an_ssh_user_takes_a_upn_login_and_refuses_a_backslash_domain() {
        assert!(SshUser::parse("deploy").is_ok());
        assert!(
            SshUser::parse("viktor@corp.example").is_ok(),
            "a UPN-style login is ordinary on Kerberos and cloud-managed hosts"
        );
        assert!(SshUser::parse("CORP\\viktor").is_err());
        assert_eq!(
            variant_name(&SshUser::parse(&"u".repeat(65)).expect_err("bounded")),
            "TooLong"
        );
    }

    /// Every `@`-separated part of a login must be non-empty (M5 audit B7.2).
    ///
    /// The charset admits `@` for the UPN case, which meant it also admitted
    /// `@realm`, `user@` and `user@@realm`. What that produced is worth pinning
    /// because it is not what the audit predicted: `user_host()` is
    /// `{user}@{host}`, so a stored user of `@` yields `@@host` — and OpenSSH
    /// splits a destination on its **last** `@`, so (measured against 10.2p1)
    /// `ssh -G -- @@host` resolves `user @` and `host host` rather than dumping
    /// its usage. So the cost was an authentication attempt as the literal
    /// login `@` and a deck named `@@host` in every message, which is confusing
    /// rather than dangerous — and refusable for free.
    #[test]
    fn an_ssh_user_refuses_an_empty_part_beside_an_at_sign() {
        for accepted in ["deploy", "viktor@corp.example", "a@b@c"] {
            assert!(
                SshUser::parse(accepted).is_ok(),
                "{accepted:?} must keep working: an interior @ is the UPN case"
            );
        }
        for refused in ["@", "@realm", "user@", "user@@realm", "@@"] {
            assert_eq!(
                variant_name(&SshUser::parse(refused).expect_err("must be refused")),
                "EmptyAtSeparatedPart",
                "{refused:?}"
            );
        }
    }

    /// The remedy a host-key failure tells the user to run must name the
    /// endpoint that actually failed (M5 audit A5).
    ///
    /// `SshTarget::user_host()` drops the port and `SshTarget` has never had a
    /// jump host, so the old remedy sent a user whose tunnel failed on port
    /// 2222 through `-J bastion` to `ssh deploy@build-box` — port 22, no
    /// bastion, a different endpoint. Because `known_hosts` keys a non-default
    /// port as `[host]:port`, accepting a key there does not satisfy the
    /// connection that failed, so the app would have moved the user's trust
    /// store in a direction it did not intend.
    #[test]
    fn a_host_key_remedy_names_the_port_and_the_jump_host() {
        use crate::daemon_client::RemoteEndpoint;

        let socket = RemoteSocketPath::parse("/run/attach.sock").unwrap();
        let plain = RemoteEndpoint::new(Hostname::parse("build-box").unwrap(), socket.clone());
        assert_eq!(
            plain.host_key_remedy(),
            "ssh build-box",
            "the default port stays implicit, exactly as a user would type it"
        );

        let full = RemoteEndpoint::new(Hostname::parse("build-box").unwrap(), socket)
            .with_user(SshUser::parse("deploy").unwrap())
            .with_port(2222)
            .with_key(KeyPath::parse("~/.ssh/id_ed25519").unwrap())
            .with_jump(HostAlias::parse("bastion").unwrap());
        assert_eq!(
            full.host_key_remedy(),
            "ssh -J bastion -p 2222 deploy@build-box"
        );
        assert!(
            !full.host_key_remedy().contains("id_ed25519"),
            "host-key verification precedes authentication, so -i buys nothing and only puts a \
             key path into a rendered message"
        );

        // The `remote add` / `remote doctor` path had the same port-dropping
        // defect and is fixed by the same method on the unvalidated type.
        let target = crate::remote::SshTarget::parse("deploy@build-box", 2222, None);
        assert_eq!(target.host_key_remedy(), "ssh -p 2222 deploy@build-box");
        assert_eq!(
            crate::remote::SshTarget::parse("build-box", 22, None).host_key_remedy(),
            "ssh build-box"
        );
    }

    /// A relative key path resolves against a working directory a GUI never
    /// chose, so it is refused; `~` is accepted because OpenSSH tilde-expands
    /// `-i` itself rather than handing it to a shell.
    #[test]
    fn a_key_path_must_be_absolute_or_home_relative() {
        assert!(KeyPath::parse("/home/v/.ssh/id_ed25519").is_ok());
        assert!(KeyPath::parse("~/.ssh/id_ed25519").is_ok());
        assert_eq!(
            variant_name(&KeyPath::parse("id_ed25519").expect_err("relative is refused")),
            "NotAbsoluteOrTilde"
        );
        assert_eq!(
            variant_name(&KeyPath::parse("~root/.ssh/id").expect_err("only ~/ is accepted")),
            "NotAbsoluteOrTilde"
        );
    }

    /// The remote socket path is the one field whose bound is a **remote**
    /// operating-system limit, and whose charset excludes `:` for a reason that
    /// is not hygiene: `-L` is parsed by splitting on `:`.
    #[test]
    fn a_remote_socket_path_is_absolute_colon_free_and_sun_path_bounded() {
        assert!(RemoteSocketPath::parse("/run/user/1000/dot-agent-deck-attach.sock").is_ok());
        assert_eq!(
            variant_name(&RemoteSocketPath::parse("run/attach.sock").expect_err("absolute only")),
            "NotAbsolute"
        );
        assert_eq!(
            variant_name(
                &RemoteSocketPath::parse("/run/a:b.sock").expect_err("a colon would split -L")
            ),
            "ForbiddenByte"
        );
        assert_eq!(
            variant_name(&RemoteSocketPath::parse("~/attach.sock").expect_err(
                "ssh does not tilde-expand the remote side of -L, so accepting it would \
                 promise an expansion that never happens"
            )),
            "ForbiddenByte"
        );
        let over = format!("/{}", "a".repeat(MAX_UNIX_SOCKET_PATH_BYTES));
        assert_eq!(
            variant_name(&RemoteSocketPath::parse(&over).expect_err("sun_path is bounded")),
            "TooLong"
        );
    }

    /// A hand-edited `desktop.toml` must not get past a check a settings form
    /// applies — the deserializer runs the same validation the constructor
    /// does, which is the property PRD #741 M6 relies on.
    #[test]
    fn deserializing_runs_the_same_validation_as_the_constructor() {
        assert!(serde_json::from_str::<Hostname>("\"build-box\"").is_ok());
        for hostile in [
            "\"-oProxyCommand=touch /tmp/pwned\"",
            "\"build box\"",
            "\"h$(id)\"",
            "\"\"",
        ] {
            assert!(
                serde_json::from_str::<Hostname>(hostile).is_err(),
                "{hostile} must be refused on the way in, not only in a constructor"
            );
        }
        let round: Hostname = serde_json::from_str("\"deck.example.com\"").expect("valid");
        assert_eq!(
            serde_json::to_string(&round).expect("serializes"),
            "\"deck.example.com\"",
            "the value this crate writes back is the one it read"
        );
    }

    /// PRD #2829: where a Unix socket path is taken, so is a named pipe, and
    /// nothing a shell would act on inside double quotes: `cmd.exe`, or the
    /// POSIX shell or PowerShell of a host taken for Windows by its pipe. The forward's own type
    /// still refuses a pipe.
    #[test]
    fn an_attach_address_is_a_socket_path_or_a_named_pipe() {
        for pipe in [
            r"\\.\pipe\dot-agent-deck-dev-attach",
            r"\\.\PIPE\with space & (more)",
        ] {
            let address =
                RemoteAttachAddress::parse(pipe).unwrap_or_else(|e| panic!("{pipe}: {e}"));
            assert!(address.is_pipe() && address.socket_path().is_none());
            assert_eq!(address.as_str(), pipe);
            assert!(RemoteSocketPath::parse(pipe).is_err());
        }
        let path = RemoteAttachAddress::parse("/run/user/1000/attach.sock").unwrap();
        assert!(!path.is_pipe());
        assert_eq!(
            path.socket_path().unwrap().as_str(),
            "/run/user/1000/attach.sock"
        );
        for refused in [
            "",
            "attach.sock",
            r"\\.\pipe\",
            r"\\.\pipe",
            r"\\server\pipe\deck",
            r"C:\pipe\deck",
            "\\\\.\\pipe\\a\"b",
            r"\\.\pipe\%USERNAME%",
            r"\\.\pipe\a!b",
            r"\\.\pipe\a$(id)",
            r"\\.\pipe\a`id`",
            r"\\.\pipe\a\b",
            "\\\\.\\pipe\\a\nb",
            "\\\\.\\pipe\\d\u{e9}ck",
        ] {
            assert!(RemoteAttachAddress::parse(refused).is_err(), "{refused:?}");
        }
        let long = format!(r"\\.\pipe\{}", "a".repeat(256));
        assert!(RemoteAttachAddress::parse(&long).is_err());
    }

    /// The whole endpoint round-trips through the settings document format M6
    /// will store it in, including the optional fields being genuinely
    /// optional.
    #[test]
    fn a_remote_endpoint_round_trips_through_toml() {
        let endpoint = crate::daemon_client::RemoteEndpoint::new(
            Hostname::parse("build-box").unwrap(),
            RemoteSocketPath::parse("/run/user/1000/dot-agent-deck-attach.sock").unwrap(),
        )
        .with_user(SshUser::parse("deploy").unwrap())
        .with_port(2222)
        .with_key(KeyPath::parse("~/.ssh/id_ed25519").unwrap())
        .with_jump(HostAlias::parse("bastion").unwrap());
        let text = toml::to_string(&endpoint).expect("serializes");
        let back: crate::daemon_client::RemoteEndpoint =
            toml::from_str(&text).expect("deserializes");
        assert_eq!(back, endpoint);

        let minimal: crate::daemon_client::RemoteEndpoint = toml::from_str(
            "host = \"build-box\"\nsocket = \"/run/user/1000/dot-agent-deck-attach.sock\"\n",
        )
        .expect("host and socket alone are enough");
        assert_eq!(minimal.port(), crate::remote::DEFAULT_SSH_PORT);
        assert!(minimal.user().is_none());
        assert!(minimal.key().is_none());
        assert!(minimal.jump().is_none());

        assert!(
            toml::from_str::<crate::daemon_client::RemoteEndpoint>(
                "host = \"h$(id)\"\nsocket = \"/run/attach.sock\"\n"
            )
            .is_err(),
            "a hostile host must not survive the document parse"
        );
    }

    /// Refusals name the field and describe the offending byte **without**
    /// printing it: a message about a control byte that contains the control
    /// byte is a message that can rewrite the terminal it is printed to.
    #[test]
    fn a_refusal_names_the_field_and_never_echoes_a_control_byte() {
        let err = Hostname::parse("build\u{1b}[2Jbox").expect_err("a CSI byte is refused");
        let msg = err.to_string();
        assert!(msg.contains("the host"), "name the field: {msg}");
        assert!(
            !msg.contains('\u{1b}'),
            "the message must not carry the escape byte itself: {msg:?}"
        );
        assert!(msg.contains("0x1b"), "describe it in hex instead: {msg}");

        let nul = Hostname::parse("a\0b").expect_err("NUL is refused");
        assert!(
            nul.to_string().contains("NUL"),
            "NUL is named rather than described as a control byte: {nul}"
        );
    }

    /// A type whose charset admits everything, so the **universal** refusals can
    /// be tested as themselves.
    ///
    /// No shipped newtype has a charset this wide, which is exactly the problem
    /// this solves: with today's five types the universal checks in `validate`
    /// are redundant — a metacharacter, a space, a control byte and a non-ASCII
    /// byte are all refused by the positive charset anyway — so deleting one of
    /// them changes nothing any test can see, and the guard rots silently. The
    /// universal checks are not there for today's types; they are there so the
    /// **next** newtype, with whatever charset it needs, still cannot admit a
    /// byte that reaches a `ProxyCommand`. This is that next newtype, written in
    /// advance.
    struct AnyByte;

    impl SshArgumentRules for AnyByte {
        const FIELD: &'static str = "the permissive test field";
        const MAX_BYTES: usize = 64;
        fn byte_allowed(_byte: u8) -> bool {
            true
        }
    }

    /// The universal refusals hold even for a charset that allows everything.
    #[test]
    fn the_universal_refusals_bite_a_type_whose_charset_allows_everything() {
        assert!(
            validate::<AnyByte>("plain-value").is_ok(),
            "the permissive type must accept an ordinary value, or this proves nothing"
        );
        assert!(
            validate::<AnyByte>("%h-and-%r-and-*-and-?").is_ok(),
            "and it must genuinely be permissive — these are not universal refusals"
        );
        let rows: &[(&str, &str)] = &[
            ("a`b", "shell metacharacter"),
            ("a$b", "shell metacharacter"),
            ("a;b", "shell metacharacter"),
            ("a&b", "shell metacharacter"),
            ("a|b", "shell metacharacter"),
            ("a<b", "shell metacharacter"),
            ("a>b", "shell metacharacter"),
            ("a(b", "shell metacharacter"),
            ("a)b", "shell metacharacter"),
            ("a'b", "shell metacharacter"),
            ("a\"b", "shell metacharacter"),
            ("a\\b", "shell metacharacter"),
            ("a b", "ASCII whitespace"),
            ("a\tb", "ASCII whitespace"),
            ("a\nb", "ASCII whitespace"),
            ("a\rb", "ASCII whitespace"),
            ("a\u{7}b", "control byte"),
            ("a\u{1b}b", "control byte"),
            ("a\u{7f}b", "control byte"),
            ("a\0b", "NUL"),
            ("aéb", "non-ASCII byte"),
        ];
        for (raw, expected) in rows {
            let err = validate::<AnyByte>(raw).expect_err(&format!(
                "{raw:?} must be refused whatever the charset says"
            ));
            assert_eq!(variant_name(&err), "ForbiddenByte", "{raw:?} -> {err:?}");
            assert!(
                err.to_string().contains(expected),
                "{raw:?} should name {expected:?}: {err}"
            );
        }
        assert_eq!(
            variant_name(&validate::<AnyByte>("").expect_err("empty")),
            "Empty"
        );
        assert_eq!(
            variant_name(&validate::<AnyByte>("-x").expect_err("leading dash")),
            "LeadingDash"
        );
        assert_eq!(
            variant_name(&validate::<AnyByte>(&"x".repeat(65)).expect_err("too long")),
            "TooLong"
        );
    }

    /// A refused byte is described by **which rule it broke**, not merely as
    /// "not allowed".
    ///
    /// This is the test that makes the universal-byte checks mutation-visible.
    /// Every one of them is belt-and-braces at the *variant* level — no type's
    /// positive charset admits a metacharacter, a space or a non-ASCII byte
    /// anyway — so deleting one of those terms changes only the message, and a
    /// test that asserted the variant alone would pass. Asserting the wording
    /// is what turns "the check is redundant" into "the check is checked".
    #[test]
    fn a_refusal_says_which_rule_the_byte_broke() {
        let rows: &[(&str, &str)] = &[
            ("h$x", "shell metacharacter"),
            ("h`x", "shell metacharacter"),
            ("h x", "ASCII whitespace"),
            ("héllo", "non-ASCII byte (0xc3)"),
            ("h\u{7}x", "control byte (0x07)"),
            ("h\0x", "NUL"),
            ("h*x", "does not accept"),
        ];
        for (raw, expected) in rows {
            let msg = Hostname::parse(raw)
                .expect_err(&format!("{raw:?} must be refused"))
                .to_string();
            assert!(
                msg.contains(expected),
                "{raw:?} should be refused as {expected:?}, got {msg:?}"
            );
        }
    }

    /// The length bound is checked in **both** directions. A value exactly at
    /// the limit is accepted and one byte past it is not — the pair is what
    /// catches a `>` flipped to `>=`, which a one-sided test would wave
    /// through, and it is the same lesson PRD #741 M1 recorded about its mode
    /// check: the surprising row is the one that does the work.
    #[test]
    fn a_length_bound_accepts_the_limit_and_refuses_one_byte_past_it() {
        let at_limit = "a".repeat(253);
        assert!(
            Hostname::parse(&at_limit).is_ok(),
            "253 bytes is RFC 1035's presentation limit, not one byte over it"
        );
        assert_eq!(
            variant_name(&Hostname::parse(&"a".repeat(254)).expect_err("254 is over")),
            "TooLong"
        );

        let user_at_limit = "u".repeat(64);
        assert!(SshUser::parse(&user_at_limit).is_ok());
        assert_eq!(
            variant_name(&SshUser::parse(&"u".repeat(65)).expect_err("65 is over")),
            "TooLong"
        );

        let socket_at_limit = format!("/{}", "s".repeat(MAX_UNIX_SOCKET_PATH_BYTES - 1));
        assert_eq!(socket_at_limit.len(), MAX_UNIX_SOCKET_PATH_BYTES);
        assert!(
            RemoteSocketPath::parse(&socket_at_limit).is_ok(),
            "a path exactly at sun_path's smaller limit still fits"
        );
    }

    /// The name of an error's variant, so a table-driven refusal test can say
    /// *which* rule fired rather than only that one did.
    fn variant_name(err: &SshArgumentError) -> &'static str {
        match err {
            SshArgumentError::Empty { .. } => "Empty",
            SshArgumentError::LeadingDash { .. } => "LeadingDash",
            SshArgumentError::TooLong { .. } => "TooLong",
            SshArgumentError::ForbiddenByte { .. } => "ForbiddenByte",
            SshArgumentError::NotAbsolute { .. } => "NotAbsolute",
            SshArgumentError::NotAbsoluteOrTilde { .. } => "NotAbsoluteOrTilde",
            SshArgumentError::UnclosedBracket { .. } => "UnclosedBracket",
            SshArgumentError::BareIpv6Separator { .. } => "BareIpv6Separator",
            SshArgumentError::EmptyAtSeparatedPart { .. } => "EmptyAtSeparatedPart",
            SshArgumentError::NotANamedPipe { .. } => "NotANamedPipe",
            SshArgumentError::PipeNameByte { .. } => "PipeNameByte",
            SshArgumentError::PortZero => "PortZero",
        }
    }

    // -- resolving the ssh program -----------------------------------------

    /// Resolution walks a fixed list of absolute paths in order and takes the
    /// first usable one. `PATH` is never consulted.
    #[test]
    fn ssh_resolves_to_the_first_usable_absolute_candidate() {
        let program =
            SshProgram::resolve_among(&["/no/such/ssh", "/usr/bin/ssh", "/bin/ssh"], &|p| {
                p == Path::new("/usr/bin/ssh") || p == Path::new("/bin/ssh")
            })
            .expect("the second candidate is usable");
        assert_eq!(program.path(), Path::new("/usr/bin/ssh"));
    }

    /// A machine with no OpenSSH client — a slim container image is the
    /// realistic case — gets a **named** error at startup rather than a
    /// connection timeout thirty seconds later. The two call for completely
    /// different actions from the user, so collapsing them is the defect.
    #[test]
    fn a_missing_ssh_is_a_named_error_that_lists_where_it_looked() {
        let err = SshProgram::resolve_among(&["/no/such/ssh", "/also/missing"], &|_| false)
            .expect_err("nothing is usable");
        let msg = err.to_string();
        assert!(msg.contains("/no/such/ssh"), "say where it looked: {msg}");
        assert!(msg.contains("/also/missing"), "all of it: {msg}");
        assert!(
            msg.contains("Install"),
            "say what the user can do about it: {msg}"
        );
        assert!(matches!(err, TunnelError::SshNotFound { .. }));
    }

    /// The candidate list is the security property, so it is asserted rather
    /// than trusted: every entry absolute, and none of them under a per-user
    /// prefix a non-root account could write to.
    #[test]
    fn every_ssh_candidate_is_an_absolute_system_path() {
        for candidate in SSH_PROGRAM_CANDIDATES {
            assert!(
                Path::new(candidate).is_absolute(),
                "{candidate} must be absolute — a relative candidate is a PATH lookup wearing \
                 a disguise"
            );
            assert!(
                !candidate.contains('~')
                    && !candidate.contains("/home/")
                    && !candidate.contains("Users"),
                "{candidate} is under a per-user prefix, which is exactly the directory a \
                 substituted binary would sit in"
            );
        }
    }

    /// Each [`PROXY_PROBE_OPTIONS`] entry as `-o`, in order: what a proxy probe
    /// adds to its `ssh` on both clients.
    fn proxy_option_pairs() -> Vec<String> {
        PROXY_PROBE_OPTIONS
            .iter()
            .flat_map(|option| ["-o".to_string(), (*option).to_string()])
            .collect()
    }

    /// SEC-1: the proxy probe's policy names every option that delegates a
    /// credential, shares a connection, runs a local command or keeps a
    /// forward, each set to the value that switches it off.
    #[test]
    fn the_proxy_probe_policy_switches_off_delegation_sharing_and_forwards() {
        for option in [
            "BatchMode=yes",
            "StrictHostKeyChecking=yes",
            "ClearAllForwardings=yes",
            "ControlMaster=no",
            "ControlPath=none",
            "PermitLocalCommand=no",
            "ForwardAgent=no",
            "ForwardX11=no",
            "GSSAPIDelegateCredentials=no",
            "ConnectTimeout=10",
        ] {
            assert!(
                PROXY_PROBE_OPTIONS.contains(&option),
                "{option} is missing from {PROXY_PROBE_OPTIONS:?}"
            );
        }
    }

    /// SEC-1: the jump-route check asks `ssh -G` about the probe's own options,
    /// destination, row jump included, and remote command (the SEC-1
    /// residual), and its dump's `proxyjump` line is read as the route; `none`
    /// and no line are no jump.
    #[test]
    fn the_jump_route_check_reads_the_probes_own_resolution() {
        let destination = SshDestination::with_parts(
            Hostname::parse("box.example").unwrap(),
            None,
            22,
            None,
            Some(HostAlias::parse("bastion").unwrap()),
        );
        let mut expected = vec!["-G".to_string()];
        expected.extend(proxy_option_pairs());
        expected.extend(
            [
                "-p",
                "22",
                "-J",
                "bastion",
                "--",
                "box.example",
                "dot-agent-deck daemon proxy-stdio",
            ]
            .map(String::from),
        );
        assert_eq!(
            proxy_jump_check_args(&destination, "dot-agent-deck daemon proxy-stdio"),
            expected
        );

        assert_eq!(
            resolved_proxy_jump("user dev\nproxyjump deploy@bastion:2222\nport 22\n").as_deref(),
            Some("deploy@bastion:2222")
        );
        assert_eq!(resolved_proxy_jump("user dev\nproxyjump none\n"), None);
        assert_eq!(resolved_proxy_jump("user dev\nproxycommand none\n"), None);
        assert_eq!(resolved_proxy_jump(""), None);
    }

    /// PRD #164 item 5 (gap 1) and SEC-1: a Windows client's proxy probe forces
    /// the whole proxy policy as `-o`, names no generated config (`-F`), carries
    /// the destination half the tunnel uses, and hands the remote command over
    /// as one argument, last.
    #[cfg(not(unix))]
    #[test]
    fn a_windows_clients_proxy_probe_argv_forces_the_proxy_policy_and_names_no_config() {
        let command = "dot-agent-deck daemon proxy-stdio";
        let plain = SshDestination::new(Hostname::parse("box.example").unwrap());
        let mut expected = proxy_option_pairs();
        expected.extend(["-p", "22", "--", "box.example", command].map(String::from));
        assert_eq!(proxy_command_args(&plain, command), expected);

        let full = SshDestination::with_parts(
            Hostname::parse("box.example").unwrap(),
            Some(SshUser::parse("deploy").unwrap()),
            2222,
            None,
            None,
        );
        let args = proxy_command_args(&full, command);
        assert!(!args.iter().any(|arg| arg == "-F"), "{args:?}");
        assert_eq!(
            args[PROXY_PROBE_OPTIONS.len() * 2..],
            ["-p", "2222", "--", "deploy@box.example", command],
            "{args:?}"
        );
    }

    /// SEC-1, against the real Windows OpenSSH client: a user config that
    /// turns on agent, X11 and GSSAPI delegation, a shared master, a local
    /// command and three kinds of forward resolves with every one of them
    /// off under the probe's options, while the config's own `HostName` and
    /// `User` still decide where the probe goes. The hostile config is given
    /// with `-F` so the machine's own config is not read.
    #[cfg(windows)]
    #[test]
    fn real_windows_openssh_resolves_the_proxy_policy_over_a_hostile_config() {
        let Ok(ssh) = SshProgram::resolve() else {
            println!("SKIP: no OpenSSH client at a standard location");
            return;
        };
        let temp = crate::test_temp::tempdir().unwrap();
        let hostile = temp.path().join("hostile.conf");
        std::fs::write(&hostile, HOSTILE_USER_CONFIG).unwrap();
        let destination = SshDestination::new(Hostname::parse("build-box").unwrap());
        let mut args = vec![
            "-F".to_string(),
            hostile.to_string_lossy().into_owned(),
            "-G".to_string(),
        ];
        args.extend(proxy_command_args(
            &destination,
            "dot-agent-deck daemon proxy-stdio",
        ));
        let out = std::process::Command::new(ssh.path())
            .args(&args)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("ssh -G runs");
        assert!(
            out.status.success(),
            "ssh -G {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_proxy_policy_resolved(&String::from_utf8_lossy(&out.stdout), "the direct hop");
    }

    /// A user ssh config that asks for the opposite of every proxy-probe
    /// option, and routes `build-box` through `bastion` on its own.
    #[cfg_attr(not(any(unix, windows)), allow(dead_code))]
    pub(super) const HOSTILE_USER_CONFIG: &str = "Host build-box\n\
         \x20   HostName 127.0.0.3\n\
         \x20   User builder\n\
         Host *\n\
         \x20   ForwardAgent yes\n\
         \x20   ForwardX11 yes\n\
         \x20   ForwardX11Trusted yes\n\
         \x20   GSSAPIDelegateCredentials yes\n\
         \x20   ControlMaster auto\n\
         \x20   ControlPath ~/.ssh/cm-%C\n\
         \x20   PermitLocalCommand yes\n\
         \x20   LocalCommand whoami\n\
         \x20   BatchMode no\n\
         \x20   StrictHostKeyChecking no\n\
         \x20   LocalForward 7777 localhost:7777\n\
         \x20   RemoteForward 9999 localhost:22\n\
         \x20   DynamicForward 1080\n";

    /// Assert an `ssh -G` dump of a proxy probe resolved the probe's policy
    /// over [`HOSTILE_USER_CONFIG`] on `label`.
    #[cfg_attr(not(any(unix, windows)), allow(dead_code))]
    pub(super) fn assert_proxy_policy_resolved(dump: &str, label: &str) {
        let value = |key: &str| {
            dump.lines()
                .find(|line| line.split_whitespace().next() == Some(key))
                .map(|line| line[key.len()..].trim().to_string())
        };
        for (key, expected) in [
            ("forwardagent", "no"),
            ("forwardx11", "no"),
            ("forwardx11trusted", "no"),
            ("gssapidelegatecredentials", "no"),
            ("controlmaster", "false"),
            ("permitlocalcommand", "no"),
            ("batchmode", "yes"),
            ("stricthostkeychecking", "true"),
            ("clearallforwardings", "yes"),
        ] {
            assert_eq!(
                value(key).as_deref(),
                Some(expected),
                "{key} must resolve to {expected} on {label}:\n{dump}"
            );
        }
        assert!(
            value("controlpath").is_none_or(|path| path == "none"),
            "no ControlPath on {label}:\n{dump}"
        );
        for forward in ["localforward", "remoteforward", "dynamicforward"] {
            assert_eq!(
                value(forward),
                None,
                "{forward} is dropped on {label}:\n{dump}"
            );
        }
    }

    /// PRD #164 item 5 (gap 4): on Windows the first candidate that is a file
    /// is the `ssh` the deck runs, a folder at a candidate path is skipped, and
    /// none present is `SshNotFound` naming what was searched. The predicate is
    /// the real one, whose non-Unix arm takes any regular file.
    #[cfg(windows)]
    #[test]
    fn a_windows_ssh_is_the_first_candidate_that_is_a_file() {
        let dir = crate::test_temp::tempdir().unwrap();
        let folder = dir.path().join("folder-ssh.exe");
        std::fs::create_dir(&folder).unwrap();
        let file = dir.path().join("ssh.exe");
        std::fs::write(&file, b"MZ").unwrap();
        let later = dir.path().join("later-ssh.exe");
        std::fs::write(&later, b"MZ").unwrap();
        let missing = dir.path().join("missing-ssh.exe");
        let names =
            [&missing, &folder, &file, &later].map(|path| path.to_str().unwrap().to_string());
        let candidates: Vec<&str> = names.iter().map(String::as_str).collect();
        let found = SshProgram::resolve_among(&candidates, &is_executable_file).unwrap();
        assert_eq!(found.path(), file.as_path());

        let none = [names[0].as_str(), names[1].as_str()];
        match SshProgram::resolve_among(&none, &is_executable_file) {
            Err(TunnelError::SshNotFound { searched }) => {
                assert_eq!(searched, none.join(", "));
            }
            other => panic!("expected SshNotFound, got {other:?}"),
        }
    }

    /// An explicitly chosen ssh must still be absolute: a relative one resolves
    /// against a working directory a GUI never chose.
    ///
    /// The accepted value is per-platform because `Path::is_absolute` is:
    /// `/usr/bin/ssh` is absolute on Unix and **not** on Windows, which wants a
    /// drive prefix. Written as two `#[cfg]` statements rather than gating the
    /// whole test to Unix, because the half that matters — a bare name is
    /// refused — holds everywhere and is worth running everywhere. It failed on
    /// `build-windows` on the Unix literal, and only became visible once the
    /// workspace compiled there again.
    #[test]
    fn an_explicitly_chosen_ssh_must_be_absolute() {
        #[cfg(unix)]
        assert!(SshProgram::at("/usr/bin/ssh").is_ok());
        #[cfg(windows)]
        assert!(SshProgram::at(r"C:\Windows\System32\OpenSSH\ssh.exe").is_ok());
        let err = SshProgram::at("ssh").expect_err("a bare name is refused");
        assert!(matches!(err, TunnelError::SshPathNotAbsolute { .. }));
    }
}

/// The tunnel's own tests, against a **stand-in** `ssh`.
///
/// What a stand-in proves and what it does not, stated once here rather than
/// re-argued per test (CLAUDE.md rule 4): these exercise the *mechanics* the app
/// owns — the argv it constructs, spawning, readiness, death detection,
/// teardown, reaping, and the stale-socket collision. They prove nothing about a
/// real remote daemon. That is PRD #741 **M13**, it needs a second machine, and
/// a loopback `ssh` to this box would not be evidence either, because locally
/// the client's filesystem *is* the daemon's.
#[cfg(all(test, unix))]
mod tunnel_tests {
    use super::*;
    use crate::daemon_client::{Endpoint, LocalEndpoint, RemoteEndpoint};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    fn deck() -> RemoteEndpoint {
        RemoteEndpoint::new(
            Hostname::parse("build-box").unwrap(),
            RemoteSocketPath::parse("/run/user/1000/dot-agent-deck-attach.sock").unwrap(),
        )
    }

    fn full_deck() -> RemoteEndpoint {
        deck()
            .with_user(SshUser::parse("deploy").unwrap())
            .with_port(2222)
            .with_key(KeyPath::parse("~/.ssh/id_ed25519").unwrap())
            .with_jump(HostAlias::parse("bastion").unwrap())
    }

    fn args_for(endpoint: &RemoteEndpoint) -> Vec<String> {
        tunnel_args(
            endpoint,
            Path::new("/run/user/1000/dot-agent-deck/tun-1-2.sock"),
            Path::new("/run/user/1000/dot-agent-deck/tun-1-2.conf"),
        )
    }

    // -- the constructed argv ----------------------------------------------

    /// The options a GUI cannot recover from if they are absent. Each row is a
    /// failure mode rather than a style preference — see `forced_options` for
    /// the reason attached to each.
    #[test]
    fn the_tunnel_argv_forces_every_option_a_gui_depends_on() {
        let args = args_for(&deck());
        for option in [
            // No tty for a prompt, and on a Linux desktop with SSH_ASKPASS and
            // DISPLAY set, ssh would otherwise pop a dialog this app did not
            // draw.
            "BatchMode=yes",
            // Otherwise ssh stays up having failed to bind the forward: a live
            // child, no socket, and a tunnel that looks healthy and carries
            // nothing.
            "ExitOnForwardFailure=yes",
            // Defaults to `no`, which makes a second tunnel against an existing
            // socket file fail to forward at all rather than replacing it.
            "StreamLocalBindUnlink=yes",
            // A pre-existing master would carry the user's own forwards and
            // outlive this child.
            "ControlMaster=no",
            "ControlPath=none",
            "PermitLocalCommand=no",
            "UpdateHostKeys=no",
            // The sharp one: a `Host *` block carrying `ForwardAgent yes` would
            // expose the laptop's ssh-agent to the endpoint for the life of the
            // tunnel, and a GUI cannot show the user what their config
            // delegated on their behalf.
            "ForwardAgent=no",
            "ForwardX11=no",
            "ForwardX11Trusted=no",
            "GSSAPIDelegateCredentials=no",
            "AddKeysToAgent=no",
        ] {
            assert!(
                args.iter().any(|a| a == option),
                "the tunnel must force {option}: {args:?}"
            );
        }
        assert!(
            args.iter().any(|a| a.starts_with("ServerAliveInterval=")),
            "without ServerAlive* a dead tunnel is a socket that accepts forever and \
             answers nothing: {args:?}"
        );
        assert!(
            args.iter().any(|a| a.starts_with("ServerAliveCountMax=")),
            "{args:?}"
        );
        assert!(
            args.iter().any(|a| a.starts_with("ConnectTimeout=")),
            "{args:?}"
        );
    }

    /// Host-key checking is **forced on** and never weakened, in any spelling.
    ///
    /// This test used to assert that `StrictHostKeyChecking` was absent
    /// entirely, and the M5 audit's finding A2 is why it no longer does: absent
    /// means the *user's* config decides, and a `Host * /
    /// StrictHostKeyChecking no` line then leaves a long-lived data channel —
    /// one the GUI presents as trusted — with no host-key check at all. So the
    /// forbidden list keeps everything that would weaken the check or move the
    /// decision (`no`, `accept-new`, a redirected known-hosts file) and the
    /// value `yes` is now *required*. `forced_options`' docs enumerate what
    /// that costs against each value a user config can hold; the short version
    /// is "nothing" against the default, because `BatchMode=yes` already makes
    /// `ask` fail on an unknown key.
    #[test]
    fn the_tunnel_argv_forces_host_key_verification_and_never_weakens_it() {
        for endpoint in [deck(), full_deck()] {
            let args = args_for(&endpoint);
            assert!(
                args.iter().any(|a| a == "StrictHostKeyChecking=yes"),
                "host-key verification must be forced on, not left to the user's config: {args:?}"
            );
            for forbidden in [
                "StrictHostKeyChecking=no",
                "StrictHostKeyChecking=off",
                "UserKnownHostsFile",
                "GlobalKnownHostsFile",
                "accept-new",
                "CheckHostIP",
            ] {
                assert!(
                    !args.iter().any(|a| a.contains(forbidden)),
                    "the tunnel must never mention {forbidden}: {args:?}"
                );
            }
        }
    }

    // -- the generated ssh config (M5 audit A1/A2/A4) -----------------------

    /// `-F` is passed, and it is passed **before** `--`.
    ///
    /// Without it, `forced_options` reaches only the `ssh` process we spawn.
    /// OpenSSH implements `ProxyJump` by synthesising an implicit
    /// `ProxyCommand` that runs a fresh `ssh` carrying only `-l`, `-p`, `-J`,
    /// `-F` and `-v` — **not one `-o` survives**, measured on 10.2p1. With
    /// `Host * / ForwardAgent yes` in the user's config the jump hop then
    /// resolved `forwardagent yes`, `batchmode no` and
    /// `stricthostkeychecking false`: the user's ssh-agent forwarded to the
    /// bastion for the whole life of the tunnel, with the GUI showing nothing.
    /// `-F` is the one channel that reaches both hops.
    #[test]
    fn the_tunnel_argv_passes_the_generated_config_because_minus_o_cannot_reach_a_jump_hop() {
        for endpoint in [deck(), full_deck()] {
            let args = args_for(&endpoint);
            let at = args
                .iter()
                .position(|a| a == "-F")
                .expect("the tunnel must pass -F: it is the only channel -J propagates");
            assert_eq!(
                args.get(at + 1).map(String::as_str),
                Some("/run/user/1000/dot-agent-deck/tun-1-2.conf"),
                "-F must carry the generated config's path: {args:?}"
            );
            let dashdash = args.iter().position(|a| a == "--").expect("-- is present");
            assert!(at < dashdash, "-F must precede the destination: {args:?}");
        }
        // `deck()` has no `jump`, and the loop above required `-F` for it
        // anyway. That is deliberate rather than incidental: OpenSSH's
        // interpolation of `-F` into the implicit ProxyCommand is conditional
        // on `-F` being on the command line, **not** on `-J` being there, so a
        // `ProxyJump` the *user's* config supplies gets the file too. Measured
        // with `Host * / ProxyJump bastion` in the included config and no `-J`
        // of our own: `Setting implicit ProxyCommand from ProxyJump: ssh -F
        // <path> … bastion`. Passing `-F` only when `endpoint.jump()` is set
        // would leave that case exposed, which the audit named separately.
        assert!(
            deck().jump().is_none(),
            "the row above is only meaningful while this deck has no jump host"
        );
    }

    /// The layout, which is load-bearing in **two opposite directions**.
    ///
    /// Almost every ssh option is first-value-wins, so the forced block has to
    /// come *before* the `Include`s or the user's config beats it.
    /// `StreamLocalBindMask` is parsed with an unconditional assignment, so for
    /// it the **last** value wins and the same reasoning inverts — it has to
    /// come *after*. Measured on 10.2p1, all three cases:
    ///
    /// ```text
    /// ours first, theirs second               -> streamlocalbindmask 00    (theirs)
    /// theirs first, ours second               -> streamlocalbindmask 0177  (ours)
    /// -o StreamLocalBindMask=0022 + theirs    -> streamlocalbindmask 00    (theirs)
    /// ```
    ///
    /// A reader who "tidies" the two blocks into one silently loses whichever
    /// half ends up on the wrong side of the `Include`s, and nothing else in
    /// the suite would notice.
    #[test]
    fn the_generated_config_orders_each_option_on_the_side_of_the_includes_that_wins() {
        let text = tunnel_config_text(USER_SSH_CONFIG_INCLUDE, SYSTEM_SSH_CONFIG_INCLUDE);
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        let first_include = lines
            .iter()
            .position(|l| l.starts_with("Include "))
            .expect("the user's own config is included");
        let last_include = lines
            .iter()
            .rposition(|l| l.starts_with("Include "))
            .expect("the system config is included");

        // Every first-value-wins option is emitted through `-o` as well, so the
        // argv is the list this test compares against rather than a third copy
        // that could drift.
        let argv = args_for(&deck());
        let forced: Vec<&String> = argv
            .iter()
            .zip(argv.iter().skip(1))
            .filter(|(flag, _)| *flag == "-o")
            .map(|(_, value)| value)
            .collect();
        assert!(
            forced.len() >= 15,
            "the forced set should not have shrunk to {}: {argv:?}",
            forced.len()
        );
        for option in &forced {
            let at = lines
                .iter()
                .position(|l| l == option)
                .unwrap_or_else(|| panic!("{option} reaches -o but not the config:\n{text}"));
            assert!(
                at < first_include,
                "{option} is first-value-wins, so it must precede the Includes:\n{text}"
            );
        }

        let mask_at = lines
            .iter()
            .position(|l| *l == "StreamLocalBindMask=0177")
            .unwrap_or_else(|| panic!("the socket's mode must be forced:\n{text}"));
        assert!(
            mask_at > last_include,
            "StreamLocalBindMask is LAST-value-wins, so it must follow the Includes:\n{text}"
        );
        assert!(
            !forced.iter().any(|o| o.contains("StreamLocalBindMask")),
            "it must not also ride on -o: measured, the command line LOSES for this option, so a \
             duplicate there would read as though it were doing something: {argv:?}"
        );
    }

    /// DECISION 1A's whole premise — the user's ssh config still decides
    /// everything we do not force — survives `-F`, which otherwise replaces it.
    ///
    /// Both files are included and in ssh's own precedence order, user before
    /// system. The system one is here because ssh(1) says `-F` makes ssh ignore
    /// `/etc/ssh/ssh_config` entirely, so without this line a site config would
    /// silently stop being read the moment we started generating one.
    #[test]
    fn the_generated_config_includes_the_users_config_and_then_the_systems() {
        let text = tunnel_config_text(USER_SSH_CONFIG_INCLUDE, SYSTEM_SSH_CONFIG_INCLUDE);
        let user_at = text
            .find(&format!("Include {USER_SSH_CONFIG_INCLUDE}\n"))
            .expect("the user's own config must still be read");
        let system_at = text
            .find(&format!("Include {SYSTEM_SSH_CONFIG_INCLUDE}\n"))
            .expect("-F suppresses the system config, so it has to be put back");
        assert!(
            user_at < system_at,
            "user before system is ssh's own precedence:\n{text}"
        );
        assert_eq!(
            USER_SSH_CONFIG_INCLUDE, "~/.ssh/config",
            "the literal tilde reproduces ssh's default -F path: OpenSSH expands an Include \
             against getpwuid()->pw_dir, which is what it uses to find this file anyway"
        );
        // Measured on 10.2p1: `Include` of a missing file is not an error, in
        // either the absolute or the tilde spelling, so a user with no
        // ~/.ssh/config still resolves cleanly (exit 0). Nothing to assert
        // against ssh here without a live run — recorded so the next reader
        // knows it was checked rather than assumed.
    }

    /// Host-key checking is forced in the config too, not only through `-o`.
    ///
    /// `-o` covers the direct hop; this line is what makes the check hold on
    /// the hop `-J` spawns, which is where a user's `StrictHostKeyChecking no`
    /// otherwise wins (M5 audit A2).
    #[test]
    fn the_generated_config_forces_host_key_verification_on_every_hop() {
        let text = tunnel_config_text(USER_SSH_CONFIG_INCLUDE, SYSTEM_SSH_CONFIG_INCLUDE);
        assert!(
            text.lines()
                .any(|l| l.trim() == "StrictHostKeyChecking=yes"),
            "{text}"
        );
        assert!(
            !text.contains("UserKnownHostsFile") && !text.contains("accept-new"),
            "forcing that the check happens is not the same as deciding which keys pass it:\n{text}"
        );
    }

    /// Whether the system `ssh` can be asked to resolve a config.
    ///
    /// `ssh -G` parses configuration and prints the result; it opens no socket
    /// and resolves no name, so this is a pure parser query costing a few
    /// milliseconds. Where there is no OpenSSH client the test prints `SKIP:`
    /// and returns, following `junit_strip.rs`'s precedent — a missing
    /// interpreter is not a defect in this code.
    fn system_ssh() -> Option<SshProgram> {
        let ssh = SshProgram::resolve().ok()?;
        std::process::Command::new(ssh.path())
            .arg("-V")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .ok()
            .filter(|status| status.success())
            .map(|_| ssh)
    }

    /// Ask the real `ssh` to resolve `args` and return its `-G` output,
    /// lowercased keys and all.
    fn ssh_resolve(ssh: &SshProgram, args: &[&str]) -> String {
        let out = std::process::Command::new(ssh.path())
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("ssh -G runs");
        assert!(
            out.status.success(),
            "ssh -G {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn resolved(dump: &str, key: &str) -> Option<String> {
        dump.lines()
            .find(|line| line.split_whitespace().next() == Some(key))
            .map(|line| line[key.len()..].trim().to_string())
    }

    /// **The end-to-end check for A1, A2 and A4, against real OpenSSH.**
    ///
    /// Everything else here asserts the bytes we generate. This asserts what
    /// OpenSSH *does* with them, which is the only thing that matters and the
    /// method the M5 audit used to find the finding in the first place. It
    /// drives three resolutions through a hostile user config that sets the
    /// opposite of every forced option:
    ///
    /// 1. the **direct hop**, which `-o` alone already covered;
    /// 2. the **jump host**, resolved through this config — the hop that
    ///    inherits no `-o` at all;
    /// 3. the jump hop **as `-J` actually invokes it**, i.e. with `-W`, which
    ///    is the exact command OpenSSH synthesises.
    ///
    /// The user config is a tempdir file rather than the developer's own, and
    /// `-F` suppresses both real config files, so the resolution is isolated.
    ///
    /// It also pins the A3 residual in the direction that keeps the "what is
    /// not here" block honest: the user's `RemoteForward` IS inherited on the
    /// direct hop, and is NOT on the jump hop (because `-W` sets
    /// `ClearAllForwardings`). If a later change closes that, this assertion
    /// goes red and the comment gets updated with it.
    #[test]
    fn real_openssh_resolves_our_forced_options_on_the_jump_hop_too() {
        let Some(ssh) = system_ssh() else {
            println!(
                "SKIP: no OpenSSH client at a standard location, so nothing can resolve a config"
            );
            return;
        };
        let temp = tempfile::tempdir().expect("tempdir");
        let user = temp.path().join("user.conf");
        std::fs::write(
            &user,
            "Host bastion\n\
             \x20   HostName 127.0.0.2\n\
             \x20   ForwardX11 yes\n\
             Host *\n\
             \x20   ForwardAgent yes\n\
             \x20   BatchMode no\n\
             \x20   ControlMaster auto\n\
             \x20   StrictHostKeyChecking no\n\
             \x20   StreamLocalBindMask 0000\n\
             \x20   UpdateHostKeys yes\n\
             \x20   RemoteForward 9999 localhost:22\n",
        )
        .expect("write the hostile user config");
        let empty_system = temp.path().join("system.conf");
        std::fs::write(&empty_system, "").expect("write an empty system config");

        let generated = temp.path().join("generated.conf");
        std::fs::write(
            &generated,
            tunnel_config_text(&user.to_string_lossy(), &empty_system.to_string_lossy()),
        )
        .expect("write the generated config");
        let cfg = generated.to_string_lossy().into_owned();

        // Every option we force, and the value the hostile config asks for.
        let must_win = [
            ("forwardagent", "no"),
            ("batchmode", "yes"),
            ("stricthostkeychecking", "true"),
            ("streamlocalbindmask", "0177"),
            ("updatehostkeys", "false"),
            ("controlmaster", "false"),
            ("forwardx11", "no"),
            ("forwardx11trusted", "no"),
            ("gssapidelegatecredentials", "no"),
            ("addkeystoagent", "false"),
            ("permitlocalcommand", "no"),
            ("exitonforwardfailure", "yes"),
            ("streamlocalbindunlink", "yes"),
        ];

        for (label, args) in [
            ("the direct hop", vec!["-F", &cfg, "-G", "build-box"]),
            // The hop `-J bastion` reaches. It inherits no `-o`: OpenSSH's
            // implicit ProxyCommand carries only -l, -p, -J, -F and -v.
            ("the jump hop", vec!["-F", &cfg, "-G", "bastion"]),
            // And the same hop spelled the way `-J` actually spells it.
            (
                "the jump hop as -J invokes it",
                vec!["-F", &cfg, "-G", "-W", "[build-box]:22", "bastion"],
            ),
        ] {
            let dump = ssh_resolve(&ssh, &args);
            for (key, expected) in must_win {
                assert_eq!(
                    resolved(&dump, key).as_deref(),
                    Some(expected),
                    "{key} must resolve to {expected} on {label}, against a user config that \
                     asks for the opposite"
                );
            }
            assert_eq!(
                resolved(&dump, "hostname").as_deref(),
                Some(if args.contains(&"bastion") {
                    "127.0.0.2"
                } else {
                    "build-box"
                }),
                "and the user's own Host block must still decide what we do not force ({label})"
            );
        }

        // The A3 residual, pinned in both directions so the "what is not here"
        // block cannot claim an exposure that stopped existing — or miss one
        // that started.
        let direct = ssh_resolve(&ssh, &["-F", &cfg, "-G", "build-box"]);
        assert_eq!(
            resolved(&direct, "remoteforward").as_deref(),
            Some("9999 [localhost]:22"),
            "RESIDUAL A3: ClearAllForwardings would clear our own -L, so the user's reverse \
             forward is inherited on the direct hop for the tunnel's whole life"
        );
        let via_w = ssh_resolve(&ssh, &["-F", &cfg, "-G", "-W", "[build-box]:22", "bastion"]);
        assert_eq!(
            resolved(&via_w, "clearallforwardings").as_deref(),
            Some("yes"),
            "but -W sets it, so the jump hop is exempt"
        );
        assert_eq!(
            resolved(&via_w, "remoteforward"),
            None,
            "and therefore carries none of the user's forwards"
        );
    }

    /// `ClearAllForwardings` is the one option deliberately *dropped* from
    /// `apply_observation_options`, because a forward is the entire point here.
    /// Inheriting the whole list wholesale would produce a tunnel that forwards
    /// nothing.
    #[test]
    fn the_tunnel_argv_does_not_clear_the_forwarding_it_exists_to_make() {
        let args = args_for(&deck());
        assert!(
            !args.iter().any(|a| a.contains("ClearAllForwardings")),
            "{args:?}"
        );
    }

    /// `--` separates options from the destination and the destination is last,
    /// so no stored value can be read as an option however it begins. The
    /// newtypes already refuse a leading `-`; this is the second lock on the
    /// same door.
    #[test]
    fn every_option_precedes_the_double_dash_and_the_destination_is_last() {
        let args = args_for(&full_deck());
        let dashdash = args
            .iter()
            .position(|a| a == "--")
            .expect("the destination must be separated by --");
        assert_eq!(
            dashdash,
            args.len() - 2,
            "-- must immediately precede the destination: {args:?}"
        );
        assert_eq!(args.last().map(String::as_str), Some("deploy@build-box"));
        for (index, arg) in args.iter().enumerate() {
            if arg == "-o" || arg == "-L" || arg == "-p" || arg == "-i" || arg == "-J" {
                assert!(
                    index < dashdash,
                    "{arg} at {index} must come before -- at {dashdash}: {args:?}"
                );
            }
        }
    }

    /// The forward names both ends and nothing else. The `:` between them is
    /// why neither socket path may contain one.
    #[test]
    fn the_forward_spec_names_the_local_socket_then_the_remote_one() {
        let args = args_for(&deck());
        let at = args.iter().position(|a| a == "-L").expect("a forward");
        assert_eq!(
            args[at + 1],
            "/run/user/1000/dot-agent-deck/tun-1-2.sock:/run/user/1000/dot-agent-deck-attach.sock"
        );
        assert!(args.contains(&"-N".to_string()), "no session: {args:?}");
    }

    /// The optional halves reach the argv when set and are absent when not —
    /// an endpoint with no key must not pass `-i` with an empty value.
    #[test]
    fn the_optional_ssh_arguments_appear_only_when_they_are_set() {
        let bare = args_for(&deck());
        assert!(!bare.contains(&"-i".to_string()), "{bare:?}");
        assert!(!bare.contains(&"-J".to_string()), "{bare:?}");
        assert_eq!(bare.last().map(String::as_str), Some("build-box"));
        assert_eq!(
            bare[bare.iter().position(|a| a == "-p").unwrap() + 1],
            "22",
            "the port is always explicit, so the ssh config cannot move it under us"
        );

        let full = args_for(&full_deck());
        assert_eq!(
            full[full.iter().position(|a| a == "-i").unwrap() + 1],
            "~/.ssh/id_ed25519"
        );
        assert_eq!(
            full[full.iter().position(|a| a == "-J").unwrap() + 1],
            "bastion"
        );
        assert_eq!(
            full[full.iter().position(|a| a == "-p").unwrap() + 1],
            "2222"
        );
    }

    /// The command is built against the resolved absolute program, not `"ssh"`.
    #[test]
    fn the_command_runs_the_resolved_absolute_program() {
        let ssh = SshProgram::at("/usr/bin/ssh").unwrap();
        let command = build_tunnel_command(
            &ssh,
            &deck(),
            Path::new("/tmp/t.sock"),
            Path::new("/tmp/t.conf"),
        );
        assert_eq!(command.get_program(), std::ffi::OsStr::new("/usr/bin/ssh"));
    }

    // -- socket paths -------------------------------------------------------

    /// `sun_path` is 104 bytes on macOS and 108 on Linux; a path over the bound
    /// gets a named refusal rather than a `bind` failure buried in ssh's stderr
    /// half a minute later.
    #[test]
    fn an_over_long_or_colon_bearing_socket_path_is_refused_by_name() {
        let long = PathBuf::from(format!("/tmp/{}", "a".repeat(MAX_UNIX_SOCKET_PATH_BYTES)));
        assert!(matches!(
            check_socket_path(&long),
            Err(TunnelError::SocketPathTooLong { .. })
        ));
        assert!(matches!(
            check_socket_path(Path::new("/tmp/a:b.sock")),
            Err(TunnelError::SocketPathHasColon { .. })
        ));
        assert!(check_socket_path(Path::new("/tmp/tun-1-2.sock")).is_ok());
    }

    /// Every other way the *text* of our own path can change what ssh does
    /// (M5 audit B1, widened by the `-F` config this milestone now writes).
    ///
    /// These paths are built from `$XDG_RUNTIME_DIR` or `std::env::temp_dir()`,
    /// i.e. from the environment a GUI inherited, which is why they are checked
    /// rather than trusted. Each row is a measured OpenSSH 10.2p1 behaviour:
    ///
    /// - `%` — percent-expanded in both the `-L` value and the `-F` value.
    ///   `-L '/tmp/tun-%d-x.sock:…'` resolved to
    ///   `/tmp/tun-/home/vfarcic-x.sock`, a path nothing polls, so
    ///   `await_forward` burns its full timeout and blames the remote; an
    ///   *unknown* token instead kills ssh with `percent_expand: failed`, which
    ///   no classifier here names.
    /// - whitespace and the shell metacharacters — `-F`'s value is
    ///   interpolated **unquoted** into the `ProxyCommand` string `-J`
    ///   synthesises, and OpenSSH hands that to `/bin/sh -c`. Measured with a
    ///   space: `exec ssh -F gen x.conf -vvv -W …`, and the jump hop died on
    ///   `Can't open user config file gen`. A metacharacter is the same shape
    ///   with a worse ending.
    /// - non-UTF-8 — both values are built by lossy conversion, so ssh would
    ///   bind a path that is not the one we poll.
    #[test]
    fn a_socket_path_that_ssh_would_reinterpret_is_refused_by_name() {
        assert!(matches!(
            check_socket_path(Path::new("/tmp/tun-%d-1.sock")),
            Err(TunnelError::SocketPathHasPercent { .. })
        ));
        for unsafe_path in [
            "/tmp/tun 1.sock",
            "/tmp/tun\t1.sock",
            "/tmp/tun;touch-marker;.sock",
            "/tmp/tun$(id).sock",
            "/tmp/tun`id`.sock",
            "/tmp/tun|x.sock",
            "/tmp/tun&x.sock",
            "/tmp/tun'x'.sock",
            "/tmp/tun\\x.sock",
            "/tmp/tun\u{1}.sock",
        ] {
            assert!(
                matches!(
                    check_socket_path(Path::new(unsafe_path)),
                    Err(TunnelError::SocketPathShellUnsafe { .. })
                ),
                "{unsafe_path:?} must be refused: -F's value reaches /bin/sh unquoted"
            );
        }

        use std::os::unix::ffi::OsStrExt;
        let not_utf8 = PathBuf::from(std::ffi::OsStr::from_bytes(b"/tmp/tun-\xff-1.sock"));
        assert!(matches!(
            check_socket_path(&not_utf8),
            Err(TunnelError::SocketPathNotUtf8 { .. })
        ));

        // And the refusal must not have become a blanket one: the names this
        // module actually mints still pass, config sibling included.
        assert!(
            check_socket_path(Path::new(
                "/run/user/1000/dot-agent-deck/tunnels/tun-9-1a2b.sock"
            ))
            .is_ok()
        );
        assert!(
            check_socket_path(Path::new(
                "/run/user/1000/dot-agent-deck/tunnels/tun-9-1a2b.conf"
            ))
            .is_ok()
        );
    }

    /// The directory forwarded sockets live in is created owner-only, and it is
    /// a directory only this module writes — not the one the daemon already
    /// keeps its lock files in, which a sweep that deletes has no business
    /// reading.
    #[test]
    fn the_tunnel_directory_is_owner_only_and_is_not_shared_with_the_daemon() {
        let temp = tempfile::tempdir().expect("tempdir");
        let daemon_dir = temp.path().join("dot-agent-deck");
        std::fs::create_dir_all(&daemon_dir).expect("the daemon's own runtime directory");
        let lock = daemon_dir.join("hook.sock-deadbeef.lock");
        std::fs::write(&lock, b"").expect("a lock file the daemon owns");

        let dir = tunnel_socket_dir_in(Some(temp.path())).expect("a private directory");
        assert_ne!(
            dir, daemon_dir,
            "a sweep that deletes must not read the daemon's lock directory"
        );
        assert!(
            dir.starts_with(&daemon_dir),
            "but it stays under it: {dir:?}"
        );
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&dir)
            .expect("created")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o700,
            "a forwarded socket lives in a private directory"
        );

        assert_eq!(
            reap_orphaned_tunnels(&dir),
            0,
            "nothing of ours is in there yet"
        );
        assert!(lock.exists(), "and the daemon's lock file is untouched");

        let fallback = tunnel_socket_dir_in(None).expect("a temp-dir fallback");
        assert!(
            fallback
                .to_string_lossy()
                .contains(&crate::platform::paths::current_uid().to_string()),
            "the fallback lives under a world-writable temp dir, so it is per-uid: {fallback:?}"
        );
    }

    // -- the stand-in -------------------------------------------------------

    /// Whether a Unix-socket-binding stand-in can run here. Following
    /// `xtask/linkage-check`'s `junit_strip.rs` precedent: where `python3` is
    /// absent the test prints `SKIP:` and returns rather than failing, because
    /// a missing interpreter is not a defect in this code.
    fn python3_available() -> bool {
        std::process::Command::new("python3")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    /// Install a stand-in `ssh` in `dir` and return its absolute path.
    ///
    /// `body` is shell, appended after the script has parsed `-L` into
    /// `$local_sock`. That parsing is the stand-in's only real job: it proves
    /// the forward spec the tunnel builds is one a program can actually read.
    fn standin_ssh(dir: &Path, body: &str) -> SshProgram {
        let script = dir.join("ssh-standin");
        let text = format!(
            "#!/bin/sh\n\
             spec=\"\"\n\
             prev=\"\"\n\
             for a in \"$@\"; do\n\
             \tif [ \"$prev\" = \"-L\" ]; then spec=\"$a\"; fi\n\
             \tprev=\"$a\"\n\
             done\n\
             local_sock=${{spec%%:*}}\n\
             {body}\n"
        );
        crate::test_isolation::write_script(&script, text).expect("write the stand-in");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))
            .expect("make it executable");
        SshProgram::at(script).expect("an absolute stand-in")
    }

    /// A stand-in that binds the forwarded socket and then sleeps, which is
    /// what a real `ssh -N -L` does from this side.
    fn binding_standin(dir: &Path) -> SshProgram {
        binding_standin_of(dir, "SOCK_STREAM", "s.listen(1)")
    }

    /// [`binding_standin`] with a socket of `kind`, and `after_bind`, a line of
    /// Python, in place of its `listen`.
    fn binding_standin_of(dir: &Path, kind: &str, after_bind: &str) -> SshProgram {
        let binder = dir.join("bind.py");
        std::fs::write(
            &binder,
            format!(
                "import socket, sys, time\n\
                 s = socket.socket(socket.AF_UNIX, socket.{kind})\n\
                 s.bind(sys.argv[1])\n\
                 {after_bind}\n\
                 time.sleep(3600)\n"
            ),
        )
        .expect("write the binder");
        standin_ssh(
            dir,
            &format!("exec python3 {} \"$local_sock\"", binder.display()),
        )
    }

    /// A short socket path under a directory this test owns — short because
    /// `tempfile`'s own path plus a long name would breach `sun_path`.
    fn socket_in(dir: &Path) -> PathBuf {
        dir.join("t.sock")
    }

    fn wait_until(mut predicate: impl FnMut() -> bool, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            if predicate() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        predicate()
    }

    fn pid_alive(pid: u32) -> bool {
        // SAFETY: signal 0 checks existence and permission without delivering.
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    // -- lifecycle ----------------------------------------------------------

    /// Spawn, readiness, and the address the client is handed.
    ///
    /// The address comes back as a bare `&Path` and never as a
    /// [`LocalEndpoint`] — the property PRD #741 M2 built and this milestone was
    /// most likely to undo, because `run_daemon_stop` takes that type and its
    /// `SO_PEERCRED` lookup over a forwarded socket names the local `ssh`
    /// client.
    #[test]
    fn a_tunnel_comes_up_and_hands_back_its_forwarded_socket() {
        if !python3_available() {
            println!("SKIP: python3 is not available, so no stand-in can bind a Unix socket");
            return;
        }
        let temp = tempfile::tempdir().expect("tempdir");
        let ssh = binding_standin(temp.path());
        let socket = socket_in(temp.path());
        let mut tunnel =
            RemoteTunnel::open_at(&ssh, &deck(), socket.clone()).expect("the stand-in binds");
        assert_eq!(tunnel.connect_address(), socket.as_path());
        assert!(
            std::os::unix::fs::FileTypeExt::is_socket(
                &std::fs::symlink_metadata(&socket).unwrap().file_type()
            ),
            "the forward is a real socket"
        );
        assert_eq!(tunnel.health(), TunnelHealth::Alive);
        assert_eq!(tunnel.deck(), "build-box");
    }

    /// A stream socket bound at `path` that does not listen yet: what ssh's
    /// forwarded socket is between its two steps.
    fn bound_socket(path: &Path) -> std::os::fd::OwnedFd {
        use std::os::fd::{AsRawFd, FromRawFd};
        // SAFETY: all-zero is a valid `sockaddr_un`.
        let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        let bytes = path.as_os_str().as_encoded_bytes();
        assert!(bytes.len() < addr.sun_path.len(), "{path:?} is too long");
        for (slot, byte) in addr.sun_path.iter_mut().zip(bytes) {
            *slot = *byte as libc::c_char;
        }
        // SAFETY: `socket(2)` takes no pointers, and the fd it returns is owned
        // by the `OwnedFd` alone.
        let socket = unsafe {
            let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
            assert!(fd >= 0, "socket: {}", std::io::Error::last_os_error());
            std::os::fd::OwnedFd::from_raw_fd(fd)
        };
        // SAFETY: `addr` is a NUL-terminated `sockaddr_un` that outlives the
        // call, passed with its own size.
        let bound = unsafe {
            libc::bind(
                socket.as_raw_fd(),
                std::ptr::addr_of!(addr).cast(),
                std::mem::size_of_val(&addr) as libc::socklen_t,
            )
        };
        assert_eq!(bound, 0, "bind: {}", std::io::Error::last_os_error());
        socket
    }

    /// ssh binds the forwarded socket and then listens on it, and a connect in
    /// between is refused. The socket here listens only once the wait has looked
    /// at it and not taken it for ready, so the gap is met on any machine.
    #[test]
    fn a_bound_socket_is_ready_only_once_it_listens() {
        use std::os::fd::AsRawFd;
        let temp = tempfile::tempdir().expect("tempdir");
        let path = socket_in(temp.path());
        let socket = bound_socket(&path);
        let mut met_the_gap = false;
        let seen = tunnel::await_listener(
            Duration::from_secs(30),
            || tunnel::takes_connections(&path),
            || {
                met_the_gap = true;
                // SAFETY: `listen(2)` takes no pointers; the fd is open.
                let listening = unsafe { libc::listen(socket.as_raw_fd(), 5) };
                assert_eq!(listening, 0, "{}", std::io::Error::last_os_error());
                Ok(())
            },
        )
        .expect("nothing ended the wait");
        assert!(
            met_the_gap,
            "a socket that does not listen was taken for ready"
        );
        assert!(matches!(seen, Ok(true)), "{seen:?}");
        std::os::unix::net::UnixStream::connect(&path).expect("the first connect is taken");
    }

    /// What one look at the forwarded socket proves: nothing there, a connect
    /// that failed (with its own error), or a listener, also one whose queue is
    /// full where the system tells that apart from a refusal.
    #[test]
    fn only_a_taken_connect_or_a_full_queue_is_a_listener() {
        use crate::platform::ipc::{QueueFull, SaturatedListener};
        let temp = tempfile::tempdir().expect("tempdir");
        let path = socket_in(temp.path());
        assert!(matches!(tunnel::takes_connections(&path), Ok(false)));

        let _socket = bound_socket(&path);
        let refused = tunnel::takes_connections(&path).expect_err("it does not listen");
        assert_eq!(refused.kind(), std::io::ErrorKind::ConnectionRefused);

        let full = SaturatedListener::new();
        let seen = tunnel::takes_connections(&full.path);
        match full.behaviour {
            QueueFull::Parks => assert!(matches!(seen, Ok(true)), "{seen:?}"),
            QueueFull::Refuses => assert!(seen.is_err(), "{seen:?}"),
        }
    }

    /// A connect that failed on this side is no listener. It is tried again, and
    /// the error is the answer only when it is still there at the limit.
    #[test]
    fn a_failed_connect_is_tried_again_until_the_limit() {
        let failures = [libc::EINTR, libc::EMFILE, libc::ECONNREFUSED];
        let mut left = failures.iter();
        let mut looks = 0;
        let seen = tunnel::await_listener(
            Duration::from_secs(30),
            || {
                looks += 1;
                match left.next() {
                    Some(errno) => Err(std::io::Error::from_raw_os_error(*errno)),
                    None => Ok(true),
                }
            },
            || Ok(()),
        );
        assert!(matches!(seen, Ok(Ok(true))), "{seen:?}");
        assert_eq!(looks, failures.len() + 1);

        let seen = tunnel::await_listener(
            Duration::ZERO,
            || Err(std::io::Error::from_raw_os_error(libc::EMFILE)),
            || Ok(()),
        )
        .expect("nothing ended the wait")
        .expect_err("it never connected");
        assert_eq!(seen.raw_os_error(), Some(libc::EMFILE));
    }

    /// A forwarded socket that is there and takes no connection is this machine's
    /// fault: the error says so, comes at the limit given and not at the default
    /// one, and the socket goes with the tunnel. One stand-in binds and never
    /// listens, the other binds a socket of a type a stream cannot connect to.
    ///
    /// An attempt counts only when the socket was seen before its limit, because
    /// the tunnel's last look comes after it. A stand-in slower than that gets
    /// another attempt with a longer limit.
    #[test]
    fn a_forwarded_socket_that_takes_no_connection_is_an_error_about_this_machine() {
        if !python3_available() {
            println!("SKIP: python3 is not available, so no stand-in can bind a Unix socket");
            return;
        }
        for (kind, reason) in [
            ("SOCK_STREAM", libc::ECONNREFUSED),
            ("SOCK_DGRAM", libc::EPROTOTYPE),
        ] {
            let err = [1, 2, 4, 8]
                .into_iter()
                .map(Duration::from_secs)
                .find_map(|limit| {
                    let temp = tempfile::tempdir().expect("tempdir");
                    let ssh = binding_standin_of(temp.path(), kind, "pass");
                    let socket = socket_in(temp.path());
                    let started = Instant::now();
                    let (opened, seen_in_time) = std::thread::scope(|scope| {
                        let opening = scope.spawn(|| {
                            RemoteTunnel::open_at_within(&ssh, &deck(), socket.clone(), limit)
                        });
                        while !is_socket_at(&socket) && !opening.is_finished() {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        let seen = is_socket_at(&socket) && started.elapsed() < limit;
                        (opening.join().expect("the open returns"), seen)
                    });
                    let err = opened.expect_err("nothing listens on it");
                    assert!(
                        started.elapsed() < tunnel::FORWARD_READY_TIMEOUT,
                        "a limit of {limit:?} was given, and the default one was waited for"
                    );
                    assert!(!socket.exists(), "the socket goes with the tunnel");
                    seen_in_time.then_some(err)
                })
                .expect("the stand-in binds within 8 s");
            let TunnelError::ForwardNotTaken { source, .. } = &err else {
                panic!("{kind}: expected an error about this machine, got {err:?}");
            };
            assert_eq!(source.raw_os_error(), Some(reason), "{kind}: {err}");
            assert!(err.to_string().contains("this machine"), "{err}");
            assert_eq!(
                crate::remote_test::state_from_tunnel_error(&err).0,
                crate::remote_test::EndpointTestState::TransportFailed
            );
        }
    }

    /// Teardown: the child's whole process group goes, the child is **reaped**
    /// (an unreaped one is a zombie per reconnect), and the socket this object
    /// chose is removed. Calling close twice must be harmless, because `Drop`
    /// calls it after an explicit close.
    #[test]
    fn closing_a_tunnel_kills_the_child_reaps_it_and_removes_the_socket() {
        if !python3_available() {
            println!("SKIP: python3 is not available, so no stand-in can bind a Unix socket");
            return;
        }
        let temp = tempfile::tempdir().expect("tempdir");
        let ssh = binding_standin(temp.path());
        let socket = socket_in(temp.path());
        let mut tunnel = RemoteTunnel::open_at(&ssh, &deck(), socket.clone()).expect("opens");
        let pid = tunnel.child_pid();
        tunnel.close();
        tunnel.close();
        assert!(
            wait_until(|| !pid_alive(pid), Duration::from_secs(5)),
            "the ssh child must not outlive its tunnel"
        );
        assert!(
            !socket.exists(),
            "the forwarded socket must not be left behind"
        );
    }

    /// The same teardown on the ordinary path, through `Drop`.
    #[test]
    fn dropping_a_tunnel_tears_it_down() {
        if !python3_available() {
            println!("SKIP: python3 is not available, so no stand-in can bind a Unix socket");
            return;
        }
        let temp = tempfile::tempdir().expect("tempdir");
        let ssh = binding_standin(temp.path());
        let socket = socket_in(temp.path());
        let pid = {
            let tunnel = RemoteTunnel::open_at(&ssh, &deck(), socket.clone()).expect("opens");
            tunnel.child_pid()
        };
        assert!(
            wait_until(|| !pid_alive(pid), Duration::from_secs(5)),
            "Drop must tear the child down"
        );
        assert!(!socket.exists());
    }

    /// Teardown is **bounded** even when something that is not the ssh child
    /// still holds the stderr pipe open.
    ///
    /// This is the hang the mutation sweep found rather than a hypothetical: a
    /// deliberate mutation that stopped `close()` signalling the child wedged
    /// the entire test binary, because the code joined the drain thread and the
    /// drain thread ends only at EOF. A `ProxyCommand` helper — or anything it
    /// spawned — inherits that write end and can outlive the ssh child by any
    /// amount, so the same wedge was reachable in production, in `close()` and
    /// in `health()`. The stand-in here reproduces exactly that: a `setsid`
    /// grandchild that escapes the process group `close()` signals and keeps
    /// the pipe open after the tunnel's own child is gone.
    #[test]
    fn teardown_is_bounded_when_a_grandchild_still_holds_the_stderr_pipe() {
        if !python3_available() {
            println!("SKIP: python3 is not available, so no stand-in can bind a Unix socket");
            return;
        }
        if !Path::new("/usr/bin/setsid").exists() {
            println!("SKIP: /usr/bin/setsid is needed to make a grandchild escape the group");
            return;
        }
        let temp = tempfile::tempdir().expect("tempdir");
        let binder = temp.path().join("bind.py");
        std::fs::write(
            &binder,
            "import socket, sys, time\n\
             s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)\n\
             s.bind(sys.argv[1])\n\
             s.listen(1)\n\
             time.sleep(3600)\n",
        )
        .expect("write the binder");
        let ssh = standin_ssh(
            temp.path(),
            &format!(
                "/usr/bin/setsid sh -c 'sleep 20' &\nexec python3 {} \"$local_sock\"",
                binder.display()
            ),
        );
        let socket = socket_in(temp.path());
        let mut tunnel = RemoteTunnel::open_at(&ssh, &deck(), socket.clone()).expect("opens");
        let pid = tunnel.child_pid();
        let started = Instant::now();
        tunnel.close();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(3),
            "close() must be bounded well inside the 20s the escaped grandchild holds the \
             pipe for, and took {elapsed:?}"
        );
        assert!(
            wait_until(|| !pid_alive(pid), Duration::from_secs(5)),
            "and must still have killed the ssh child"
        );
        assert!(!socket.exists());
    }

    /// **Presence is not health.** The child is killed from outside while the
    /// socket file stays on disk — exactly what a SIGKILLed ssh leaves — and
    /// `health()` must report the death anyway, because it asks the process and
    /// not the inode. A `Path::exists` check here would say the deck is fine.
    #[test]
    fn a_dead_tunnel_is_detected_from_the_child_while_its_socket_still_exists() {
        if !python3_available() {
            println!("SKIP: python3 is not available, so no stand-in can bind a Unix socket");
            return;
        }
        let temp = tempfile::tempdir().expect("tempdir");
        let ssh = binding_standin(temp.path());
        let socket = socket_in(temp.path());
        let mut tunnel = RemoteTunnel::open_at(&ssh, &deck(), socket.clone()).expect("opens");
        let pid = tunnel.child_pid();
        // SAFETY: the pid is this test's own child.
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        assert!(
            wait_until(
                || matches!(tunnel.health(), TunnelHealth::Exited { .. }),
                Duration::from_secs(5)
            ),
            "a dead child must read as dead"
        );
        assert!(
            socket.exists(),
            "the premise of this test: a SIGKILLed ssh leaves its socket behind, so \
             presence would have reported a healthy deck"
        );
    }

    /// A host key we have not seen must fail, and the failure must arrive as
    /// the variant that already carries the remedy — run `ssh <target>` once in
    /// a terminal. Reusing `classify_ssh_error` rather than writing a second
    /// matcher is what makes that true for free.
    #[test]
    fn a_host_key_failure_keeps_its_name_and_its_remedy() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ssh = standin_ssh(
            temp.path(),
            "echo 'Host key verification failed.' >&2\nexit 255",
        );
        let err = RemoteTunnel::open_at(&ssh, &deck(), socket_in(temp.path()))
            .expect_err("an unverified host key must refuse");
        let TunnelError::Ssh { source, .. } = &err else {
            panic!("expected a classified ssh failure, got {err:?}");
        };
        assert!(
            matches!(
                source,
                crate::remote::SshError::HostKeyVerificationFailed { .. }
            ),
            "got {source:?}"
        );
        let msg = err.to_string();
        assert!(
            msg.contains("run `ssh build-box` once"),
            "the remedy must survive into the message a GUI renders: {msg}"
        );
    }

    /// And the remedy must name the endpoint that actually failed — the port
    /// and the bastion included (M5 audit A5).
    ///
    /// `classify_ssh_error` alone builds it from `SshTarget`, which drops the
    /// port and has never held a jump host, so this deck's failure advertised
    /// `ssh deploy@build-box`: port 22, no bastion, a different endpoint. Since
    /// `known_hosts` keys a non-default port as `[host]:port`, a key accepted
    /// there does not satisfy the tunnel — so the advice either dead-ends or
    /// moves the user's trust store somewhere the app never asked them to
    /// evaluate.
    #[test]
    fn a_host_key_failures_remedy_names_the_port_and_the_bastion_the_tunnel_uses() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ssh = standin_ssh(
            temp.path(),
            "echo 'Host key verification failed.' >&2\nexit 255",
        );
        let socket = socket_in(temp.path());
        let err = RemoteTunnel::open_at(&ssh, &full_deck(), socket.clone())
            .expect_err("an unverified host key must refuse");
        // A failed open must not leave its generated config behind either. The
        // struct exists by the time `await_forward` classifies the exit, so the
        // cleanup is `Drop`'s rather than `close()`'s on this path — which is
        // worth asserting because it is the arm no successful run exercises.
        assert!(
            !socket.with_extension("conf").exists(),
            "a tunnel that never came up must still take its generated config with it"
        );
        let msg = err.to_string();
        assert!(
            msg.contains("run `ssh -J bastion -p 2222 deploy@build-box` once"),
            "the remedy must describe the tunnel's own endpoint: {msg}"
        );
        assert!(
            !msg.contains("run `ssh deploy@build-box` once"),
            "the port-dropping remedy is the defect, not a fallback: {msg}"
        );
    }

    /// Classification runs on the **raw** capture, which is
    /// `classify_ssh_error`'s documented contract and was not being honoured
    /// (M5 audit B3).
    ///
    /// Stripping only ever *removes* bytes, so classifying the scrubbed text
    /// can only ever **create** matches the raw text lacked. Here a peer's
    /// login banner — banners precede authentication, so this needs no
    /// credential — spells the host-key phrase with a control byte wedged
    /// inside it. Raw, it matches nothing. Scrubbed, it matches, and the GUI
    /// would show a host-key remedy for a failure that was not one. Every
    /// steerable category is advisory text so the cost is misleading advice
    /// rather than a bypass, but it is exactly the property the contract
    /// sentence exists to protect.
    #[test]
    fn a_peers_banner_cannot_steer_the_classification_by_being_scrubbed_into_a_match() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ssh = standin_ssh(
            temp.path(),
            "printf 'Host key verification fai\\001led.\\n' >&2\nexit 255",
        );
        let err = RemoteTunnel::open_at(&ssh, &deck(), socket_in(temp.path()))
            .expect_err("the stand-in exits 255");
        let TunnelError::Ssh { source, .. } = &err else {
            panic!("expected a classified ssh failure, got {err:?}");
        };
        assert!(
            !matches!(
                source,
                crate::remote::SshError::HostKeyVerificationFailed { .. }
            ),
            "a banner that only matches AFTER scrubbing must not be classified as a host-key \
             failure: {source:?}"
        );
        // The scrubbed form is still what the user is shown, so the control
        // byte never reaches a terminal.
        let msg = err.to_string();
        assert!(
            !msg.contains('\u{1}'),
            "the rendered detail must still be scrubbed: {msg:?}"
        );
        assert!(
            msg.contains("failed"),
            "and it must still carry what the peer said: {msg}"
        );
    }

    /// "The forward could not bind" and "the host is unreachable" are reported
    /// by ssh identically — exit 255 — and sending a user to debug a network
    /// path that was never broken is the misclassification issue #344 already
    /// fixed once. `is_forward_failure_detail` is reused rather than
    /// re-derived.
    #[test]
    fn a_forward_that_cannot_bind_is_not_reported_as_an_unreachable_host() {
        let temp = tempfile::tempdir().expect("tempdir");
        // OpenSSH's own wording for a **Unix-socket** local forward that could
        // not bind, which is the shape this milestone makes and which contains
        // none of the three TCP markers `is_forward_failure_detail` carried
        // before it.
        let ssh = standin_ssh(
            temp.path(),
            "echo 'unix_listener: cannot bind to path /tmp/t.sock: Address already in use' >&2\n\
             echo 'Could not request local forwarding.' >&2\n\
             exit 255",
        );
        let err = RemoteTunnel::open_at(&ssh, &deck(), socket_in(temp.path()))
            .expect_err("a forward that cannot bind must refuse");
        assert!(
            matches!(err, TunnelError::ForwardFailed { .. }),
            "got {err:?}"
        );

        let temp2 = tempfile::tempdir().expect("tempdir");
        let unreachable = standin_ssh(
            temp2.path(),
            "echo 'ssh: connect to host build-box port 22: Connection refused' >&2\nexit 255",
        );
        let err = RemoteTunnel::open_at(&unreachable, &deck(), socket_in(temp2.path()))
            .expect_err("an unreachable host must refuse");
        let TunnelError::Ssh { source, .. } = &err else {
            panic!("expected a classified ssh failure, got {err:?}");
        };
        assert!(
            matches!(source, crate::remote::SshError::ConnectionRefused { .. }),
            "the two must not collapse into one message: {source:?}"
        );
    }

    /// ssh's stderr is remote-influenced text that reaches an error message and
    /// a log, so it is bounded and scrubbed at this boundary — the same seam
    /// `remote.rs` puts `scrub_remote_text` at, for the same reason.
    #[test]
    fn ssh_stderr_is_bounded_and_stripped_of_control_bytes() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ssh = standin_ssh(
            temp.path(),
            "printf 'boom\\033[2Jcleared\\n' >&2\n\
             i=0\n\
             while [ $i -lt 400 ]; do printf 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx' >&2; i=$((i+1)); done\n\
             exit 255",
        );
        let err = RemoteTunnel::open_at(&ssh, &deck(), socket_in(temp.path()))
            .expect_err("the stand-in exits");
        let text = err.to_string();
        assert!(
            !text.contains('\u{1b}'),
            "an escape byte must never reach a message printed to a terminal: {text:?}"
        );
        assert!(text.contains("boom"), "the useful part survives: {text}");
        assert!(
            text.len() < 32 * 1024,
            "a hostile remote must not stream the client into memory pressure; \
             got {} bytes",
            text.len()
        );
    }

    /// The `StreamLocalBindUnlink` collision, which is the failure mode
    /// DECISION 1A names: the option defaults to `no`, so a second tunnel
    /// against an existing socket file **fails to forward at all** rather than
    /// replacing it. Two defences, both asserted — the option is passed, and
    /// the path is cleared before the spawn, so neither ssh's version nor ours
    /// is the single point of failure.
    #[test]
    fn a_stale_socket_at_the_chosen_path_does_not_block_a_new_tunnel() {
        if !python3_available() {
            println!("SKIP: python3 is not available, so no stand-in can bind a Unix socket");
            return;
        }
        let temp = tempfile::tempdir().expect("tempdir");
        let socket = socket_in(temp.path());
        let stale = std::os::unix::net::UnixListener::bind(&socket).expect("a stale socket");
        drop(stale);
        assert!(socket.exists(), "the premise: an inode is already there");

        let ssh = binding_standin(temp.path());
        let mut tunnel =
            RemoteTunnel::open_at(&ssh, &deck(), socket.clone()).expect("a stale inode is cleared");
        assert_eq!(tunnel.health(), TunnelHealth::Alive);
        assert!(
            args_for(&deck())
                .iter()
                .any(|a| a == "StreamLocalBindUnlink=yes"),
            "and ssh is told to do the same, so neither defence stands alone"
        );
    }

    /// Clearing a stale inode is a **deletion**, so it is narrow: a symlink is
    /// refused rather than followed, and anything that is not a socket is left
    /// alone and reported.
    #[test]
    fn the_socket_path_is_never_cleared_through_a_symlink() {
        let temp = tempfile::tempdir().expect("tempdir");
        let victim = temp.path().join("precious");
        std::fs::write(&victim, b"do not delete me").expect("a file worth keeping");
        let socket = socket_in(temp.path());
        std::os::unix::fs::symlink(&victim, &socket).expect("plant a symlink");

        let ssh = standin_ssh(temp.path(), "exit 0");
        let err = RemoteTunnel::open_at(&ssh, &deck(), socket.clone())
            .expect_err("a symlink at the socket path must refuse");
        assert!(
            matches!(err, TunnelError::SocketPathIsSymlink { .. }),
            "got {err:?}"
        );
        assert!(victim.exists(), "the symlink's target must be untouched");

        let plain = temp.path().join("p.sock");
        std::fs::write(&plain, b"not a socket").expect("write");
        let err = RemoteTunnel::open_at(&ssh, &deck(), plain.clone())
            .expect_err("a regular file at the socket path must refuse");
        assert!(
            matches!(err, TunnelError::SocketPathNotClearable { .. }),
            "got {err:?}"
        );
        assert!(plain.exists(), "and must be left where it is");
    }

    /// A connection that comes up but never produces a forward is bounded, and
    /// the refusal names the remote socket rather than blaming the network.
    #[test]
    fn a_forward_that_never_appears_times_out_with_a_named_error() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ssh = standin_ssh(temp.path(), "sleep 30");
        let started = Instant::now();
        let err = RemoteTunnel::open_at_within(
            &ssh,
            &deck(),
            socket_in(temp.path()),
            Duration::from_millis(300),
        )
        .expect_err("no socket ever appears");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "it must be bounded"
        );
        let TunnelError::ForwardTimeout { remote, .. } = &err else {
            panic!("expected a timeout, got {err:?}");
        };
        assert_eq!(remote, "/run/user/1000/dot-agent-deck-attach.sock");
    }

    // -- the orphan case ----------------------------------------------------

    /// Socket names carry the owning pid and a nonce, which is the *structural*
    /// half of the orphan answer: an orphan's path is one no later run
    /// constructs, so no later run can adopt it and read it as a healthy deck.
    #[test]
    fn a_socket_name_names_its_owner_and_nothing_else_is_recognised() {
        assert_eq!(
            owner_pid_from_socket_name("tun-4242-0a1b2c3d.sock"),
            Some(4242)
        );
        for foreign in [
            "attach.sock",
            "tun-.sock",
            "tun-abc-0a1b.sock",
            "tun-4242.sock",
            "tun-4242-zz.sock",
            "tun-0-0a1b.sock",
            "tun-4242-0a1b2c3d.ssh",
            "tun--1-0a1b.sock",
        ] {
            assert_eq!(
                owner_pid_from_socket_name(foreign),
                None,
                "{foreign} was not written by this module and must not be touched"
            );
        }
    }

    /// Two opens in one process must never choose the same socket name
    /// (M5 audit B2).
    ///
    /// The nonce used to be `SystemTime::now().subsec_nanos()` read afresh per
    /// call, under a comment claiming it made the name "unique within one
    /// process so two concurrent tunnels never collide". Two opens landing on
    /// the same clock tick — or either side of a backwards clock step — produce
    /// the same name, and the consequence is a silent data-path break rather
    /// than a cosmetic clash: `clear_stale_socket` finds a *socket* at that
    /// path, which is precisely the case it exists to remove, so it unlinks it
    /// and the second ssh binds there while the first tunnel's client still
    /// holds a path that no longer names its listener.
    ///
    /// A monotonic counter makes the claim true by construction, which is what
    /// this asserts. It is driven through the public `open` path rather than
    /// against the private name helper, so it also pins that `open` is what
    /// mints a fresh one.
    #[test]
    fn two_socket_names_from_one_process_are_consecutive_and_never_repeat() {
        fn nonce_of(name: &str) -> u32 {
            let rest = name
                .strip_prefix(&format!("tun-{}-", std::process::id()))
                .unwrap_or_else(|| panic!("{name} must carry this process's pid"));
            let hex = rest.strip_suffix(".sock").expect("the .sock suffix");
            assert_eq!(
                hex.len(),
                8,
                "the nonce is fixed-width so the path stays short"
            );
            u32::from_str_radix(hex, 16).expect("hex")
        }

        let names: Vec<String> = (0..1000).map(|_| socket_file_name()).collect();
        let unique: std::collections::BTreeSet<&String> = names.iter().collect();
        assert_eq!(
            unique.len(),
            names.len(),
            "a repeat here unlinks a live tunnel's socket"
        );

        // **The assertion that a clock read cannot satisfy.** Consecutive
        // nonces are what makes uniqueness a construction rather than a
        // probability, and `SystemTime::now().subsec_nanos()` — the original
        // spelling — is neither consecutive nor monotonic (it wraps every
        // second). So this is the row that goes red if anyone puts a clock back.
        for pair in names.windows(2) {
            let (a, b) = (nonce_of(&pair[0]), nonce_of(&pair[1]));
            assert_eq!(
                b,
                a.wrapping_add(1),
                "nonces must increment: {} then {}",
                pair[0],
                pair[1]
            );
        }

        // And the name must still be the one the sweep can read an owner out of.
        assert_eq!(
            owner_pid_from_socket_name(&names[0]),
            Some(std::process::id() as i32)
        );
    }

    fn is_socket_at(path: &Path) -> bool {
        use std::os::unix::fs::FileTypeExt;
        std::fs::symlink_metadata(path)
            .map(|m| m.file_type().is_socket())
            .unwrap_or(false)
    }

    /// The generated `-F` config is owned with the same discipline as the
    /// socket: written `0600` inside the `0700` directory, and removed at
    /// teardown.
    ///
    /// It is a file this module writes and a later `ssh` would read, so a
    /// leftover is not merely untidy — and `close()` is the only thing that
    /// removes it on the ordinary path.
    #[test]
    fn the_generated_config_is_written_owner_only_and_removed_with_the_tunnel() {
        if !python3_available() {
            println!("SKIP: python3 is not available, so no stand-in can bind a Unix socket");
            return;
        }
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().expect("tempdir");
        let ssh = binding_standin(temp.path());
        let socket = socket_in(temp.path());
        let config = socket.with_extension("conf");
        let mut tunnel = RemoteTunnel::open_at(&ssh, &deck(), socket.clone()).expect("opens");

        let metadata = std::fs::symlink_metadata(&config).expect("the config must be written");
        assert!(metadata.file_type().is_file(), "a regular file, not a link");
        assert_eq!(
            metadata.permissions().mode() & 0o777,
            0o600,
            "mode 0600 rather than the ambient umask"
        );
        let text = std::fs::read_to_string(&config).expect("readable");
        assert!(
            text.contains("ForwardAgent=no") && text.contains("StreamLocalBindMask=0177"),
            "the file the jump hop reads must carry the forced options:\n{text}"
        );

        tunnel.close();
        assert!(
            !config.exists(),
            "the generated config must not outlive its tunnel"
        );
    }

    /// A config that cannot be written fails the tunnel **closed**.
    ///
    /// Without the file, `forced_options` reaches only the direct hop — so a
    /// tunnel that came up anyway would be exactly the silent agent-forward to
    /// a bastion the file exists to prevent. A read-only directory is the
    /// cheapest way to reach the arm.
    #[test]
    fn a_config_that_cannot_be_written_refuses_the_tunnel_rather_than_weakening_it() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().expect("tempdir");
        let locked = temp.path().join("ro");
        std::fs::create_dir(&locked).expect("mkdir");
        let ssh = standin_ssh(temp.path(), "sleep 30");
        let socket = locked.join("t.sock");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500))
            .expect("make it read-only");
        let err = RemoteTunnel::open_at(&ssh, &deck(), socket).expect_err("must refuse");
        // Restore before the tempdir's own cleanup runs.
        let _ = std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700));
        assert!(
            matches!(err, TunnelError::ConfigFile { .. }),
            "the refusal must name the config rather than blaming ssh: {err:?}"
        );
    }

    /// A **regular file** appearing at the forward path is not readiness
    /// (M5 audit B7.1).
    ///
    /// `await_forward` accepted any inode, which was the one filesystem check
    /// in this module without a type guard. The stand-in creates a plain file
    /// where the socket belongs — which `clear_stale_socket` cannot catch,
    /// because it runs before the spawn and the path was empty then — and the
    /// open must time out rather than hand a client an address nothing is
    /// listening on.
    #[test]
    fn a_regular_file_at_the_forward_path_is_not_mistaken_for_a_bound_socket() {
        // The window is paid in full — the open must time out — and its length is
        // not what is asserted. It only has to hold the stand-in's start and its
        // `printf`, and a flat 300 ms did not when 20 copies of this module ran at
        // once: the open timed out before the file existed, so the premise failed
        // with nothing wrong in the code. A load-scaled window does not help, since
        // the load average lags exactly that kind of burst. So the premise is read
        // off the file itself — created before the open returned — and only a run
        // whose stand-in was too slow to meet it tries once more with a wider
        // window. The property is never retried: a build that took the file for a
        // forward fails `expect_err` on the first attempt that saw the file.
        for window in [Duration::from_millis(300), Duration::from_secs(3)] {
            let temp = tempfile::tempdir().expect("tempdir");
            let ssh = standin_ssh(temp.path(), "printf x > \"$local_sock\"\nsleep 30");
            let socket = socket_in(temp.path());
            let err = RemoteTunnel::open_at_within(&ssh, &deck(), socket.clone(), window)
                .expect_err("a regular file must not read as a forward");
            let returned = std::time::SystemTime::now();
            assert!(
                matches!(err, TunnelError::ForwardTimeout { .. }),
                "got {err:?}"
            );
            let made_in_time = std::fs::symlink_metadata(&socket)
                .and_then(|meta| meta.modified())
                .is_ok_and(|made| made <= returned);
            if made_in_time {
                assert!(
                    !is_socket_at(&socket),
                    "the stand-in's inode is a regular file, not a socket"
                );
                return;
            }
        }
        panic!(
            "the premise never held: the stand-in did not create its file before the open \
             timed out, even with a 3 s window"
        );
    }

    /// A client built over a live tunnel must carry
    /// [`crate::platform::ipc::EndpointPresence::Elsewhere`], not the local
    /// answer.
    ///
    /// This is the seam the M5 audit flagged as blocking for M7.
    /// `DaemonClient::for_endpoint` **errors** for the `Remote` arm, because an
    /// `Endpoint` has no address until a tunnel exists, so the only spelling
    /// available to a caller holding a tunnel was
    /// `DaemonClient::new(tunnel.connect_address().to_path_buf())` — which
    /// hard-codes the local presence and thereby restores `exists()`-as-health
    /// on exactly the socket M3 built `Elsewhere` to protect, re-opening the
    /// "treat a forwarded socket as a stale daemon inode and `remove_file` it"
    /// path M2/M3 closed.
    #[test]
    fn a_client_over_a_tunnel_never_reads_the_forwarded_socket_as_a_local_inode() {
        if !python3_available() {
            println!("SKIP: python3 is not available, so no stand-in can bind a Unix socket");
            return;
        }
        use crate::daemon_client::DaemonClient;
        use crate::platform::ipc::EndpointPresence;

        let temp = tempfile::tempdir().expect("tempdir");
        let ssh = binding_standin(temp.path());
        let tunnel = RemoteTunnel::open_at(&ssh, &deck(), socket_in(temp.path())).expect("opens");
        let connection = EndpointConnection::Remote(Box::new(tunnel));
        assert_eq!(connection.presence(), EndpointPresence::Elsewhere);

        let client = DaemonClient::for_connection(&connection);
        assert_eq!(client.socket_path(), connection.connect_address());
        // The observable consequence: a `stat` of that path is not allowed to
        // answer the health question, so this steps aside rather than voting.
        assert!(
            client.ensure_socket_exists().is_ok(),
            "Elsewhere resolves to Unanswerable, which must not be read as absence"
        );

        // And a local connection keeps the answer it always had.
        let local = EndpointConnection::Local(LocalEndpoint::at(temp.path().join("local.sock")));
        assert_eq!(
            local.presence(),
            crate::platform::ipc::LOCAL_ENDPOINT_PRESENCE
        );
        assert!(
            DaemonClient::for_connection(&local)
                .ensure_socket_exists()
                .is_err(),
            "a local endpoint with nothing bound is still genuinely absent"
        );
    }

    /// An orphan's generated config is swept with its socket and its sidecar.
    #[test]
    fn the_sweep_clears_an_orphans_generated_config_too() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path();
        let mut corpse = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .expect("spawn");
        let dead_pid = corpse.id();
        corpse.wait().expect("reap");

        let socket = dir.join(format!("tun-{dead_pid}-0a1b.sock"));
        std::os::unix::net::UnixListener::bind(&socket).expect("bind a leftover");
        let sidecar = socket.with_extension("ssh");
        std::fs::write(&sidecar, "1").expect("write the sidecar");
        let config = socket.with_extension("conf");
        std::fs::write(&config, "Host *\n").expect("write the config");

        assert_eq!(reap_orphaned_tunnels(dir), 1);
        assert!(!socket.exists(), "the socket goes");
        assert!(!sidecar.exists(), "the sidecar goes");
        assert!(
            !config.exists(),
            "and so does the generated ssh config, or a leftover a later ssh would read \
             accumulates forever"
        );
    }

    /// A `ProbeConfig` orphan — a `.conf` and **no socket at all**, which is
    /// what a SIGKILL during `Test connection` leaves — is swept.
    ///
    /// PRD #741 final audit **F6**: the sweep used to key on
    /// `owner_pid_from_socket_name`, which requires a `.sock` suffix, and a
    /// probe never binds a socket — so every probe leftover was skipped
    /// forever while two comments said it was cleared. The test above looks
    /// like it covered this and does not: it writes a real `.sock`.
    #[test]
    fn the_sweep_clears_a_probe_config_that_never_had_a_socket() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path();
        let mut corpse = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .expect("spawn");
        let dead_pid = corpse.id();
        corpse.wait().expect("reap");

        let config = dir.join(format!("tun-{dead_pid}-0a1b.conf"));
        std::fs::write(&config, "Host *\n").expect("write the probe config");
        let foreign = dir.join("not-ours.conf");
        std::fs::write(&foreign, "Host *\n").expect("write a file we did not name");

        assert_eq!(reap_orphaned_tunnels(dir), 1);
        assert!(
            !config.exists(),
            "a probe's orphaned config binds no socket, and is still ours to clear"
        );
        assert!(
            foreign.exists(),
            "a name this module never writes is not touched"
        );
    }

    /// A live owner's probe config is left alone at any age, exactly as a live
    /// owner's socket is — the sweep widened to `.conf` must not widen what it
    /// is willing to delete out from under a running process.
    #[test]
    fn the_sweep_never_clears_a_live_owners_probe_config() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path();
        let config = dir.join(format!("tun-{}-0a1b.conf", std::process::id()));
        std::fs::write(&config, "Host *\n").expect("write the probe config");

        assert_eq!(reap_orphaned_tunnels(dir), 0);
        assert!(
            config.exists(),
            "this process is alive, so its probe config stays"
        );
    }

    /// One leftover is one reap however many of its three names survived, so
    /// the count the caller logs stays a count of leftovers.
    #[test]
    fn the_sweep_counts_a_leftover_once_however_many_of_its_names_remain() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path();
        let mut corpse = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .expect("spawn");
        let dead_pid = corpse.id();
        corpse.wait().expect("reap");

        let socket = dir.join(format!("tun-{dead_pid}-0a1b.sock"));
        std::os::unix::net::UnixListener::bind(&socket).expect("bind a leftover");
        std::fs::write(socket.with_extension("ssh"), "1").expect("write the sidecar");
        std::fs::write(socket.with_extension("conf"), "Host *\n").expect("write the config");

        assert_eq!(reap_orphaned_tunnels(dir), 1);
    }

    /// The hygiene half. A leftover whose owning app is **dead** is cleared,
    /// including the `ssh` child named in its sidecar; a leftover whose owner is
    /// **alive** is left entirely alone at any age, and so is anything this
    /// module did not write.
    #[test]
    fn the_sweep_clears_a_dead_owners_tunnel_and_never_a_live_ones() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path();

        // A pid that is certainly dead: spawn and reap.
        let mut corpse = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .expect("spawn");
        let dead_pid = corpse.id();
        corpse.wait().expect("reap");

        let orphan = dir.join(format!("tun-{dead_pid}-0a1b2c3d.sock"));
        let orphan_sidecar = dir.join(format!("tun-{dead_pid}-0a1b2c3d.ssh"));
        drop(std::os::unix::net::UnixListener::bind(&orphan).expect("bind the orphan"));
        std::fs::write(&orphan_sidecar, dead_pid.to_string()).expect("sidecar");

        let live = dir.join(format!("tun-{}-0a1b2c3e.sock", std::process::id()));
        drop(std::os::unix::net::UnixListener::bind(&live).expect("bind the live one"));

        let stranger = dir.join("someone-elses.sock");
        drop(std::os::unix::net::UnixListener::bind(&stranger).expect("bind a stranger"));

        let reaped = reap_orphaned_tunnels(dir);
        assert_eq!(reaped, 1, "exactly the dead owner's tunnel");
        assert!(!orphan.exists(), "the orphan's socket is cleared");
        assert!(!orphan_sidecar.exists(), "and so is its sidecar");
        assert!(
            live.exists(),
            "a live owner's tunnel is never reaped, at any age"
        );
        assert!(
            stranger.exists(),
            "and nothing this module did not write is touched"
        );
    }

    /// The sweep's kill half: an orphan's `ssh` child is terminated only when
    /// its command line still names that exact socket, which is what makes a
    /// recycled pid harmless.
    #[test]
    fn the_sweep_terminates_an_orphans_ssh_child_when_the_evidence_holds() {
        if !cfg!(target_os = "linux") {
            println!("SKIP: the cmdline evidence this sweep requires is /proc-only");
            return;
        }
        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path();

        let mut corpse = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .expect("spawn");
        let dead_owner = corpse.id();
        corpse.wait().expect("reap");

        let orphan = dir.join(format!("tun-{dead_owner}-0a1b2c3d.sock"));
        drop(std::os::unix::net::UnixListener::bind(&orphan).expect("bind"));

        // A stand-in for the orphaned ssh child, modelling the two things that
        // make the real one reapable: its command line still names the socket
        // (here as `$0`, because a single-command `sh -c` execs and loses the
        // script text), and it is its own session leader, which is what
        // `pre_exec`'s `setsid` gives every tunnel child and what makes the
        // `killpg` reach a `ProxyCommand` helper alongside it.
        let mut stray = {
            let mut command = std::process::Command::new("/bin/sh");
            command
                .arg("-c")
                .arg("while :; do sleep 1; done")
                .arg(orphan.to_string_lossy().into_owned());
            // SAFETY: `setsid(2)` is async-signal-safe and is the only call made
            // between fork and exec.
            unsafe {
                use std::os::unix::process::CommandExt;
                command.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
            command.spawn().expect("spawn the stray")
        };
        let stray_pid = stray.id();
        std::fs::write(
            dir.join(format!("tun-{dead_owner}-0a1b2c3d.ssh")),
            stray_pid.to_string(),
        )
        .expect("sidecar");

        // The premise, waited for rather than assumed: `spawn` returns once the
        // child's close-on-exec status pipe closes, and the kernel closes it in
        // `begin_new_exec`, before the new image's argument area is set up. In
        // that window `/proc/<pid>/cmdline` reads EMPTY, so a sweep run straight
        // after `spawn` correctly declines to kill a process whose command line
        // names nothing — measured under 20 concurrent copies of this module,
        // the stray then outlived the wait below. A real orphan is long past
        // its exec by the time any sweep reaches it.
        let socket_text = orphan.to_string_lossy().into_owned();
        assert!(
            wait_until(
                || {
                    std::fs::read(format!("/proc/{stray_pid}/cmdline"))
                        .is_ok_and(|raw| String::from_utf8_lossy(&raw).contains(&socket_text))
                },
                crate::test_budget::load_scaled(Duration::from_secs(5))
            ),
            "the stand-in's command line never named the socket"
        );

        assert_eq!(reap_orphaned_tunnels(dir), 1);
        assert!(
            wait_until(
                || stray.try_wait().map(|s| s.is_some()).unwrap_or(true),
                Duration::from_secs(5)
            ),
            "an orphaned ssh child whose command line still names the socket is terminated"
        );
        let _ = stray.kill();
        let _ = stray.wait();
    }

    /// A sidecar pointing at a process whose command line does **not** name the
    /// socket is a recycled pid, and the conservative answer is to unlink the
    /// socket and leave the process alone. Killing the wrong process costs more
    /// than a stray tunnel does.
    #[test]
    fn the_sweep_leaves_a_recycled_pid_alone() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path();

        let mut corpse = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .expect("spawn");
        let dead_owner = corpse.id();
        corpse.wait().expect("reap");

        let orphan = dir.join(format!("tun-{dead_owner}-0a1b2c3d.sock"));
        drop(std::os::unix::net::UnixListener::bind(&orphan).expect("bind"));

        // A **session leader**, deliberately: `killpg` is a no-op on a pid that
        // does not lead a process group, so an innocent spawned the ordinary way
        // would survive the sweep whether or not the evidence gate exists — and
        // the test would pass while proving nothing. Measured: without this the
        // mutation that deletes the `process_cmdline_mentions` gate survived.
        // A recycled pid that *does* lead a group is the case that matters,
        // because there `killpg` would take the whole group with it.
        let mut innocent = {
            let mut command = std::process::Command::new("/bin/sh");
            command.arg("-c").arg("sleep 5");
            // SAFETY: `setsid(2)` is async-signal-safe and is the only call made
            // between fork and exec.
            unsafe {
                use std::os::unix::process::CommandExt;
                command.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
            command.spawn().expect("spawn an unrelated process")
        };
        std::fs::write(
            dir.join(format!("tun-{dead_owner}-0a1b2c3d.ssh")),
            innocent.id().to_string(),
        )
        .expect("sidecar");

        assert_eq!(reap_orphaned_tunnels(dir), 1);
        assert!(!orphan.exists(), "the socket is still cleared");
        assert!(
            innocent.try_wait().expect("query").is_none(),
            "a process whose command line does not name the socket must survive"
        );
        // Its whole group, not only the shell: dash forks `sleep` rather than
        // exec it, and a `sleep` that outlived the shell kept this test's
        // captured stdout and stderr open for five seconds, which nextest
        // reported as a leak. The shell leads its own group (`setsid` above).
        // SAFETY: `killpg(2)` on the group this test created; no memory is
        // passed.
        unsafe {
            libc::killpg(innocent.id() as libc::pid_t, libc::SIGKILL);
        }
        let _ = innocent.wait();
    }

    // -- the endpoint seam --------------------------------------------------

    /// A local deck establishes nothing and its address is byte-identical to
    /// the one it always had.
    #[test]
    fn opening_a_local_deck_establishes_nothing() {
        let ssh = SshProgram::at("/usr/bin/ssh").unwrap();
        let endpoint = Endpoint::Local(LocalEndpoint::at("/tmp/attach.sock"));
        let connection = EndpointConnection::open(&endpoint, &ssh).expect("local needs nothing");
        assert!(matches!(connection, EndpointConnection::Local(_)));
        assert_eq!(connection.connect_address(), Path::new("/tmp/attach.sock"));
    }

    /// And a remote deck establishes a tunnel, whose forwarded socket is the
    /// address — handed back as a bare `&Path`, never wearing the type that
    /// would make `run_daemon_stop` compile against it.
    #[test]
    fn opening_a_remote_deck_establishes_a_tunnel_and_yields_its_socket() {
        if !python3_available() {
            println!("SKIP: python3 is not available, so no stand-in can bind a Unix socket");
            return;
        }
        let temp = tempfile::tempdir().expect("tempdir");
        let ssh = binding_standin(temp.path());
        let socket = socket_in(temp.path());
        let tunnel = RemoteTunnel::open_at(&ssh, &deck(), socket.clone()).expect("opens");
        let connection = EndpointConnection::Remote(Box::new(tunnel));
        let address: &Path = connection.connect_address();
        assert_eq!(address, socket.as_path());
    }

    // -- the resolver rung of the discovery probe (issue #1174) -------------
    //
    // These run [`REMOTE_SOCKET_PROBE`] as a *program*, under every `sh` this
    // machine has, against a stand-in `dot-agent-deck`. Executing it is the
    // point: the constant's whole job is to answer with a path, and a
    // substring assertion over its text would pass over a syntax error, an
    // inverted test or a `continue` that never fires.

    /// Every `sh` on this machine worth running the snippet under.
    ///
    /// `/bin/sh` is what `ssh host 'command'` actually reaches and is always
    /// first. `bash` and `busybox sh` are added when present because the far
    /// host is not this machine: `busybox` is what a container image usually
    /// has, and the three disagree about `command -v` on an absolute path,
    /// which is exactly the disagreement the snippet had to be written around.
    /// A machine with only one of them still runs every case below; it just
    /// proves less, which is why the list is not asserted to be long.
    #[cfg(unix)]
    fn probe_shells() -> Vec<Vec<String>> {
        let mut shells = vec![vec!["/bin/sh".to_string()]];
        for candidate in ["/bin/bash", "/bin/dash"] {
            if std::path::Path::new(candidate).exists() {
                shells.push(vec![candidate.to_string()]);
            }
        }
        for busybox in ["/usr/bin/busybox", "/bin/busybox"] {
            if std::path::Path::new(busybox).exists() {
                shells.push(vec![busybox.to_string(), "sh".to_string()]);
                break;
            }
        }
        shells
    }

    /// Run `snippet` under one shell with a fully controlled environment and
    /// return the single line it printed.
    ///
    /// `env_clear` rather than `env_remove` of the three variables the snippet
    /// reads: `HOME` and `PATH` are what select the resolver, so a leaked
    /// ambient one would let this machine's own installed deck answer and the
    /// test would pass while proving nothing about the snippet.
    #[cfg(unix)]
    fn run_probe_under(shell: &[String], snippet: &str, env: &[(&str, &str)]) -> String {
        let mut command = std::process::Command::new(&shell[0]);
        command.args(&shell[1..]);
        command
            .arg("-c")
            .arg(super::tunnel_tests::without_host_homebrew(snippet));
        command.env_clear();
        // The fallback rungs call `id -u`, so the child needs a PATH even
        // when the test is about there being no deck on it.
        command.env("PATH", "/usr/bin:/bin");
        command.envs(env.iter().copied());
        let output = command.output().expect("run the discovery probe");
        assert!(
            output.status.success(),
            "the probe must exit 0 under {shell:?}; stderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// Write an executable stand-in `dot-agent-deck` into `dir` and return the
    /// directory, creating it first.
    #[cfg(unix)]
    fn install_standin(dir: &Path, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).expect("create the stand-in directory");
        let bin = dir.join("dot-agent-deck");
        crate::test_isolation::write_script(&bin, script).expect("write the stand-in");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755))
            .expect("make the stand-in executable");
        dir.to_path_buf()
    }

    /// `snippet` with its Homebrew rungs pointed at a path that cannot exist.
    ///
    /// Those rungs are absolute, so `env_clear` does not reach them: without
    /// this, a machine with the deck installed by Homebrew — an ordinary Mac —
    /// would have its own deck answer in every test that expects a fallback
    /// rung. The same reason the helpers above clear the environment.
    pub(super) fn without_host_homebrew(snippet: &str) -> String {
        crate::remote::HOMEBREW_PREFIXES
            .iter()
            .fold(snippet.to_string(), |snippet, prefix| {
                snippet.replace(
                    &format!("{prefix}/bin/dot-agent-deck"),
                    "/nonexistent-homebrew-prefix/bin/dot-agent-deck",
                )
            })
    }

    /// Every Homebrew prefix the installer knows is a rung of the probe, so a
    /// host `remote add` recorded as a Homebrew install is one the probe can
    /// also find a resolver on.
    #[test]
    fn the_probe_names_every_homebrew_prefix() {
        for prefix in crate::remote::HOMEBREW_PREFIXES {
            assert!(
                REMOTE_SOCKET_PROBE.contains(&format!(" {prefix}/bin/dot-agent-deck")),
                "{prefix} is missing from the probe: {REMOTE_SOCKET_PROBE}"
            );
        }
    }

    /// Issue #1372: a host whose only deck came from Homebrew, with `brew`
    /// not on the non-interactive `PATH` — the ordinary macOS case — still
    /// has its resolver answer.
    #[cfg(unix)]
    #[test]
    fn the_probe_finds_a_homebrew_install_off_path() {
        let temp = tempfile::tempdir().expect("tempdir");
        let empty_home = temp.path().join("empty-home");
        std::fs::create_dir_all(&empty_home).expect("create the empty home");
        let brew_bin = install_standin(
            &temp.path().join("homebrew/bin"),
            &answering_standin("/run/deck/attach.sock"),
        );
        let snippet = REMOTE_SOCKET_PROBE.replace(
            &format!("{}/bin/dot-agent-deck", crate::remote::HOMEBREW_PREFIXES[0]),
            &brew_bin.join("dot-agent-deck").display().to_string(),
        );
        for shell in probe_shells() {
            assert_eq!(
                run_probe_under(
                    &shell,
                    &snippet,
                    &[
                        ("HOME", &empty_home.to_string_lossy()),
                        ("XDG_RUNTIME_DIR", "/run/user/1000"),
                    ]
                ),
                "/run/deck/attach.sock",
                "the Homebrew rung must answer ({shell:?})"
            );
        }
    }

    /// A stand-in that answers `daemon endpoint` with `path` and refuses
    /// anything else, the way the real subcommand does.
    #[cfg(unix)]
    fn answering_standin(path: &str) -> String {
        format!(
            "#!/bin/sh\n\
             [ \"$1\" = daemon ] && [ \"$2\" = endpoint ] || {{ echo 'unexpected argv' >&2; exit 2; }}\n\
             printf '%s\\n' '{path}'\n"
        )
    }

    /// A stand-in for a remote build **older** than the subcommand: clap exits
    /// 2 with an unrecognised-subcommand diagnostic on stderr.
    #[cfg(unix)]
    const OLDER_BUILD_STANDIN: &str = "#!/bin/sh\n\
                                       echo \"error: unrecognized subcommand 'endpoint'\" >&2\n\
                                       exit 2\n";

    /// The answer the fallback rungs give for a given `XDG_RUNTIME_DIR`, which
    /// is what every fall-through case below must land on.
    #[cfg(unix)]
    const XDG_FALLBACK_ANSWER: &str = "/run/user/1000/dot-agent-deck-attach.sock";

    /// A resolver that answers wins outright — ahead of every rung below it,
    /// including an explicit `DOT_AGENT_DECK_ATTACH_SOCKET`.
    ///
    /// That ordering is the fix for issue #1174: the rungs below name a path
    /// without ever observing a process, so a stale inode left by a dead daemon
    /// is named exactly as a live one is. Only the resolver connects.
    #[cfg(unix)]
    #[test]
    fn the_probe_prefers_a_resolver_that_answers() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        install_standin(
            &home.join(".local/bin"),
            &answering_standin("/run/deck/attach.sock"),
        );
        for shell in probe_shells() {
            assert_eq!(
                run_probe_under(
                    &shell,
                    REMOTE_SOCKET_PROBE,
                    &[
                        ("HOME", &home.to_string_lossy()),
                        ("DOT_AGENT_DECK_ATTACH_SOCKET", "/srv/stale.sock"),
                        ("XDG_RUNTIME_DIR", "/run/user/1000"),
                    ]
                ),
                "/run/deck/attach.sock",
                "the resolver's answer must outrank every filesystem rung ({shell:?})"
            );
        }
    }

    /// With no deck installed on the far host at all, the snippet answers
    /// exactly what it answered before issue #1174. This is the compatibility
    /// property the whole rung rests on: the `continue` path is the common one
    /// during a rollout, not an error case.
    #[cfg(unix)]
    #[test]
    fn the_probe_falls_through_when_no_resolver_is_installed() {
        let temp = tempfile::tempdir().expect("tempdir");
        let empty_home = temp.path().join("empty-home");
        std::fs::create_dir_all(&empty_home).expect("create the home");
        for shell in probe_shells() {
            assert_eq!(
                run_probe_under(
                    &shell,
                    REMOTE_SOCKET_PROBE,
                    &[
                        ("HOME", &empty_home.to_string_lossy()),
                        ("XDG_RUNTIME_DIR", "/run/user/1000"),
                    ]
                ),
                XDG_FALLBACK_ANSWER,
                "no deck installed must answer exactly as it did before ({shell:?})"
            );
            assert_eq!(
                run_probe_under(
                    &shell,
                    REMOTE_SOCKET_PROBE,
                    &[
                        ("HOME", &empty_home.to_string_lossy()),
                        ("DOT_AGENT_DECK_ATTACH_SOCKET", "/srv/deck/attach.sock"),
                    ]
                ),
                "/srv/deck/attach.sock",
                "the override rung is untouched ({shell:?})"
            );
        }
    }

    /// A remote build older than the subcommand exits non-zero, and the snippet
    /// drops through rather than reporting nothing.
    ///
    /// This is the case a rollout spends most of its time in — a desktop
    /// updated before the hosts it talks to — so getting it wrong would read to
    /// the user as every remote deck going dark at once.
    #[cfg(unix)]
    #[test]
    fn the_probe_falls_through_when_the_remote_build_is_older_than_the_subcommand() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        install_standin(&home.join(".local/bin"), OLDER_BUILD_STANDIN);
        for shell in probe_shells() {
            assert_eq!(
                run_probe_under(
                    &shell,
                    REMOTE_SOCKET_PROBE,
                    &[
                        ("HOME", &home.to_string_lossy()),
                        ("XDG_RUNTIME_DIR", "/run/user/1000"),
                    ]
                ),
                XDG_FALLBACK_ANSWER,
                "an older remote build must not blank the answer ({shell:?})"
            );
        }
    }

    /// The resolver exiting **0** with nothing on stdout is the shape a refusal
    /// takes when it is the last candidate's turn, and it must fall through
    /// too — `|| continue` catches the non-zero exit, and the emptiness test
    /// catches this one. Without the second test the snippet would print a
    /// blank line and the caller would take the line above it.
    #[cfg(unix)]
    #[test]
    fn the_probe_falls_through_when_the_resolver_prints_nothing() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        install_standin(&home.join(".local/bin"), "#!/bin/sh\nexit 0\n");
        for shell in probe_shells() {
            assert_eq!(
                run_probe_under(
                    &shell,
                    REMOTE_SOCKET_PROBE,
                    &[
                        ("HOME", &home.to_string_lossy()),
                        ("XDG_RUNTIME_DIR", "/run/user/1000"),
                    ]
                ),
                XDG_FALLBACK_ANSWER,
                "an empty answer is a refusal, not a path ({shell:?})"
            );
        }
    }

    /// Both install locations are tried, in order: an older build at
    /// `~/.local/bin` does not hide a newer one on `PATH`.
    ///
    /// Not hypothetical — `~/.local/bin` is where [`crate::remote`]'s installer
    /// writes, so a host that was once set up by the deck and later got a
    /// packaged build has exactly this layout, and the stale copy is the one
    /// with the higher precedence.
    #[cfg(unix)]
    #[test]
    fn the_probe_tries_the_path_candidate_when_the_install_path_holds_an_older_build() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        install_standin(&home.join(".local/bin"), OLDER_BUILD_STANDIN);
        let on_path = install_standin(
            &temp.path().join("usr-bin"),
            &answering_standin("/run/deck/attach.sock"),
        );
        let path = format!("{}:/usr/bin:/bin", on_path.display());
        for shell in probe_shells() {
            assert_eq!(
                run_probe_under(
                    &shell,
                    REMOTE_SOCKET_PROBE,
                    &[
                        ("HOME", &home.to_string_lossy()),
                        ("PATH", &path),
                        ("XDG_RUNTIME_DIR", "/run/user/1000"),
                    ]
                ),
                "/run/deck/attach.sock",
                "the PATH candidate must still get its turn ({shell:?})"
            );
        }
    }

    /// A **non-executable** file at the install path does not break discovery:
    /// the PATH candidate still answers. A half-finished download at
    /// `~/.local/bin/dot-agent-deck` is the ordinary way to get one.
    ///
    /// **What this does not pin is the `[ -x ]` clause**, and the distinction
    /// was measured rather than assumed. Replacing `[ -x "$dad_cmd" ]` with
    /// `command -v "$dad_cmd"` — the spelling that is wrong for an absolute
    /// path in `dash` and `busybox sh`, where it answers about existence — left
    /// all seven of these tests green, because the failed exec that follows
    /// exits `126` and the invocation's own `|| continue` catches it. So this
    /// test guards the *outcome*, and the predicate is chosen for saying what
    /// it means. Anyone tempted to write a test that does distinguish them
    /// should know there is no behavioural difference to assert on.
    #[cfg(unix)]
    #[test]
    fn a_non_executable_file_at_the_install_path_does_not_break_discovery() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        let install = home.join(".local/bin");
        std::fs::create_dir_all(&install).expect("create the install directory");
        std::fs::write(install.join("dot-agent-deck"), "a half-finished download\n")
            .expect("write the non-executable file");
        let on_path = install_standin(
            &temp.path().join("usr-bin"),
            &answering_standin("/run/deck/attach.sock"),
        );
        let path = format!("{}:/usr/bin:/bin", on_path.display());
        for shell in probe_shells() {
            assert_eq!(
                run_probe_under(
                    &shell,
                    REMOTE_SOCKET_PROBE,
                    &[
                        ("HOME", &home.to_string_lossy()),
                        ("PATH", &path),
                        ("XDG_RUNTIME_DIR", "/run/user/1000"),
                    ]
                ),
                "/run/deck/attach.sock",
                "a non-executable file must not break discovery ({shell:?})"
            );
        }
    }

    /// A resolver that refuses **on trust** ends the snippet with no path at
    /// all, rather than falling through to a rung that would print the same
    /// path unchecked.
    ///
    /// This is the review finding the exit codes exist for (PR #1191, P1).
    /// Without it every check the resolver makes is advisory: it rejects a
    /// `0666` listener, the rung below names that same path anyway, and
    /// `discover_socket` forwards it with `ssh -L`. The snippet must still exit
    /// **0** — "this run could not learn a path" is an answer, and
    /// `discover_socket` turns an empty stdout with empty stderr into
    /// `NoRemoteSocket` rather than a transport error.
    #[cfg(unix)]
    #[test]
    fn the_probe_stops_when_the_resolver_refuses_on_trust() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        install_standin(&home.join(".local/bin"), "#!/bin/sh\nexit 1\n");
        for shell in probe_shells() {
            assert_eq!(
                run_probe_under(
                    &shell,
                    REMOTE_SOCKET_PROBE,
                    &[
                        ("HOME", &home.to_string_lossy()),
                        ("DOT_AGENT_DECK_ATTACH_SOCKET", "/srv/untrusted.sock"),
                        ("XDG_RUNTIME_DIR", "/run/user/1000"),
                    ]
                ),
                "",
                "a trust refusal must bind, not fall through to an unchecked rung ({shell:?})"
            );
        }
    }

    /// A resolver that reports **undetermined** falls through, because nothing
    /// was learned.
    ///
    /// The counterpart to the test above, and the reason the two codes are
    /// separate: a path with nothing at it, a stale inode and a timed-out
    /// handshake all exit `3`, so a dead first candidate cannot hide a live
    /// second one, and a version-skewed daemon still reaches the desktop to be
    /// classified there rather than being reported as a missing socket.
    #[cfg(unix)]
    #[test]
    fn the_probe_falls_through_when_the_resolver_cannot_determine() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        install_standin(&home.join(".local/bin"), "#!/bin/sh\nexit 3\n");
        for shell in probe_shells() {
            assert_eq!(
                run_probe_under(
                    &shell,
                    REMOTE_SOCKET_PROBE,
                    &[
                        ("HOME", &home.to_string_lossy()),
                        ("XDG_RUNTIME_DIR", "/run/user/1000"),
                    ]
                ),
                XDG_FALLBACK_ANSWER,
                "an undetermined answer must keep looking ({shell:?})"
            );
        }
    }

    /// Every "this host cannot run it" code falls through, and only `1` binds.
    ///
    /// Enumerated rather than asserted for the one code the older-build test
    /// already covers: `2` is clap's, `126` and `127` are a shell's for a file
    /// that cannot be executed or found, and `101` is a Rust panic. Reading the
    /// rung as "zero or not" would collapse all of these together with `1`,
    /// which is exactly the direction that makes a trust refusal unenforceable.
    #[cfg(unix)]
    #[test]
    fn only_the_untrusted_code_binds_and_every_other_failure_falls_through() {
        let temp = tempfile::tempdir().expect("tempdir");
        for code in [2, 3, 101, 126, 127] {
            let home = temp.path().join(format!("home-{code}"));
            install_standin(
                &home.join(".local/bin"),
                &format!("#!/bin/sh\nexit {code}\n"),
            );
            for shell in probe_shells() {
                assert_eq!(
                    run_probe_under(
                        &shell,
                        REMOTE_SOCKET_PROBE,
                        &[
                            ("HOME", &home.to_string_lossy()),
                            ("XDG_RUNTIME_DIR", "/run/user/1000"),
                        ]
                    ),
                    XDG_FALLBACK_ANSWER,
                    "exit {code} means the host could not answer, so the snippet must keep \
                     going ({shell:?})"
                );
            }
        }
    }

    /// `HOME` unset is an ordinary `ssh host 'command'` condition on some
    /// setups, and the snippet must survive it rather than expanding to a bare
    /// `/.local/bin/...` it then tries to run.
    #[cfg(unix)]
    #[test]
    fn the_probe_survives_an_unset_home() {
        for shell in probe_shells() {
            assert_eq!(
                run_probe_under(
                    &shell,
                    REMOTE_SOCKET_PROBE,
                    &[("XDG_RUNTIME_DIR", "/run/user/1000")]
                ),
                XDG_FALLBACK_ANSWER,
                "an unset HOME must fall through cleanly ({shell:?})"
            );
        }
    }

    /// SEC-1: a Unix proxy probe keeps the generated `-F` config, which carries
    /// the delegation and sharing options to a jump hop too, and adds every
    /// [`PROXY_PROBE_OPTIONS`] entry as `-o` before the destination, so its
    /// direct hop also drops the user's forwards.
    #[test]
    fn a_unix_proxy_probe_adds_the_proxy_policy_to_the_generated_config() {
        let destination = SshDestination::new(Hostname::parse("box.example").unwrap());
        let config = Path::new("/run/user/1000/dot-agent-deck-tunnels/t.conf");
        let args = proxy_command_args(&destination, config, "dot-agent-deck daemon proxy-stdio");
        assert_eq!(
            args[..2],
            ["-F", "/run/user/1000/dot-agent-deck-tunnels/t.conf"]
        );
        let options: Vec<&str> = args
            .windows(2)
            .filter(|pair| pair[0] == "-o")
            .map(|pair| pair[1].as_str())
            .collect();
        for option in PROXY_PROBE_OPTIONS {
            assert!(options.contains(option), "{option} is not forced: {args:?}");
        }
        assert_eq!(
            args[args.len() - 4..],
            [
                "22",
                "--",
                "box.example",
                "dot-agent-deck daemon proxy-stdio"
            ],
            "{args:?}"
        );
    }

    /// SEC-1, against real OpenSSH: a Unix proxy probe's direct hop resolves
    /// every proxy option over a user config that asks for the opposite,
    /// forwards dropped, and keeps the config's own `HostName` and `User`. The
    /// jump hop the user's config adds (`ProxyJump bastion`) resolves the
    /// delegation and sharing options off too, through the generated `-F`.
    #[test]
    fn real_openssh_resolves_the_proxy_policy_on_a_unix_proxy_probe() {
        let Some(ssh) = system_ssh() else {
            println!(
                "SKIP: no OpenSSH client at a standard location, so nothing can resolve a config"
            );
            return;
        };
        let temp = tempfile::tempdir().expect("tempdir");
        let user = temp.path().join("user.conf");
        std::fs::write(
            &user,
            format!(
                "{}Host build-box\n\x20   ProxyJump bastion\n",
                super::tests::HOSTILE_USER_CONFIG
            ),
        )
        .expect("write the hostile user config");
        let empty_system = temp.path().join("system.conf");
        std::fs::write(&empty_system, "").expect("write an empty system config");
        let generated = temp.path().join("generated.conf");
        std::fs::write(
            &generated,
            tunnel_config_text(&user.to_string_lossy(), &empty_system.to_string_lossy()),
        )
        .expect("write the generated config");

        let destination = SshDestination::new(Hostname::parse("build-box").unwrap());
        let mut args = vec!["-G".to_string()];
        args.extend(proxy_command_args(
            &destination,
            &generated,
            "dot-agent-deck daemon proxy-stdio",
        ));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let direct = ssh_resolve(&ssh, &args);
        super::tests::assert_proxy_policy_resolved(&direct, "the direct hop");
        assert_eq!(resolved(&direct, "hostname").as_deref(), Some("127.0.0.3"));
        assert_eq!(resolved(&direct, "user").as_deref(), Some("builder"));
        assert_eq!(
            resolved(&direct, "proxyjump").as_deref(),
            Some("bastion"),
            "the user's own jump route still applies"
        );

        let cfg = generated.to_string_lossy().into_owned();
        let jump = ssh_resolve(&ssh, &["-F", &cfg, "-G", "-W", "[127.0.0.3]:22", "bastion"]);
        super::tests::assert_proxy_policy_resolved(&jump, "the jump hop as -J invokes it");
    }
}
