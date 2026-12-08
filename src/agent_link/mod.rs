//! PRD #2662 M2: the agent link — the wire between the daemon and the agent
//! host (`dot-agent-deck agent-host`, [`crate::agent_host`]) that runs an
//! agent somewhere other than the daemon's machine, in a Substrate actor.
//!
//! One binary WebSocket per pane carries everything a local PTY would:
//! the agent's start, keystrokes, size and signals one way; its output, its
//! hooks and its exit the other. Each direction is one ordered log
//! ([`log`]): frames are numbered, kept until acknowledged, and replayed
//! after a reconnect, and the receiver drops what it already applied, so a
//! cut link loses and doubles nothing ([`session`]).
//!
//! - [`frame`]: the frames and their codec.
//! - [`log`]: the sequenced log and its bounds.
//! - [`session`]: replay and pump over one connection, shared by both ends.
//! - [`transport`]: the stream under the WebSocket.
//! - `remote_pty`: the daemon's side, a PTY whose far end is the link.
//! - `direct` (`e2e` builds): the direct provisioner, a real agent host on
//!   the test machine instead of an actor.
//!
//! The link protocol is versioned on its own ([`frame::LINK_VERSION`]),
//! apart from the TUI↔daemon `PROTOCOL_VERSION`:
//! `docs/develop/agent-link.md` documents it.

#[cfg(all(unix, feature = "e2e"))]
pub mod direct;
pub mod frame;
pub mod log;
#[cfg(unix)]
pub mod remote_pty;
pub mod session;
pub mod transport;

/// A fresh 256-bit key from the OS, hex: the session key, a boot id.
pub fn random_hex(bytes: usize) -> std::io::Result<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Compare two keys in time that does not depend on where they differ.
pub fn keys_match(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_match_only_when_equal() {
        assert!(super::keys_match("abcd", "abcd"));
        assert!(!super::keys_match("abcd", "abce"));
        assert!(!super::keys_match("abcd", "abc"));
    }

    #[test]
    fn random_hex_is_fresh_and_sized() {
        let a = super::random_hex(32).unwrap();
        assert_eq!(a.len(), 64);
        assert_ne!(a, super::random_hex(32).unwrap());
    }
}
