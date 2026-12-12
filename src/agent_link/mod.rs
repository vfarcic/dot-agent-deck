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
//! - [`mail`]: the deck's mail receipts for an agent on an agent host (M3).
//! - `remote_pty`: the daemon's side, a PTY whose far end is the link.
//! - `direct` (`e2e` builds): the direct provisioner, a real agent host on
//!   the test machine instead of an actor.
//!
//! The link protocol is versioned on its own ([`frame::LINK_VERSION`]),
//! apart from the TUI↔daemon `PROTOCOL_VERSION`:
//! `docs/develop/agent-link.md` documents it.

/// Set (to `1`) in the environment of an agent an agent host runs, by the
/// host ([`crate::agent_host`]): the deck's commands read it to know that
/// they run beside the agent, not on the daemon's machine, and refuse what
/// would act on that machine's files (`dispatch --dir`, schedule authoring)
/// before sending anything. The daemon makes its own decision for every
/// request it is sent; this only lets the command say why at once. A hook
/// process reads it to wait for the host to close its connection before it
/// exits ([`crate::hook::send_to_socket`]), so the host can check who sent it.
pub const IN_AGENT_HOST_ENV: &str = "DOT_AGENT_DECK_IN_AGENT_HOST";

/// The pane and agent a generation's start environment names
/// (`DOT_AGENT_DECK_PANE_ID`, `DOT_AGENT_DECK_AGENT_ID`), each when set and
/// not empty.
pub fn remote_pty_owner(env: &[(String, String)]) -> (Option<String>, Option<String>) {
    let get = |name: &str| {
        env.iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .filter(|v| !v.is_empty())
    };
    (
        get(crate::agent_pty::DOT_AGENT_DECK_PANE_ID),
        get(crate::agent_pty::DOT_AGENT_DECK_AGENT_ID),
    )
}

/// Whether this process runs beside an agent an agent host started
/// ([`IN_AGENT_HOST_ENV`]).
pub fn in_agent_host() -> bool {
    std::env::var_os(IN_AGENT_HOST_ENV).is_some_and(|v| v == "1")
}

#[cfg(all(unix, feature = "e2e"))]
pub mod direct;
pub mod frame;
pub mod log;
pub mod mail;
#[cfg(unix)]
pub mod remote_pty;
pub mod session;
pub mod transport;

/// Cleanups spawned in the background ([`spawn_cleanup`]) that have not
/// finished, with the runtime each runs on.
static CLEANUPS: std::sync::LazyLock<std::sync::Mutex<Vec<Cleanup>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(Vec::new()));

/// One background cleanup and the runtime it runs on.
type Cleanup = (tokio::runtime::Id, tokio::task::JoinHandle<()>);

/// Spawn `cleanup` on the current runtime, where a runtime about to be
/// dropped waits for it ([`settle_cleanups`]) rather than aborting it.
pub fn spawn_cleanup(
    handle: &tokio::runtime::Handle,
    cleanup: impl std::future::Future<Output = ()> + Send + 'static,
) {
    let task = handle.spawn(cleanup);
    let mut cleanups = CLEANUPS.lock().unwrap_or_else(|e| e.into_inner());
    cleanups.retain(|(_, task)| !task.is_finished());
    cleanups.push((handle.id(), task));
}

/// Wait, at most `limit`, for the cleanups spawned on the current runtime:
/// what the runtime's owner calls before dropping it, which would abort
/// them.
pub async fn settle_cleanups(limit: std::time::Duration) {
    let here = tokio::runtime::Handle::current().id();
    let mine: Vec<tokio::task::JoinHandle<()>> = {
        let mut cleanups = CLEANUPS.lock().unwrap_or_else(|e| e.into_inner());
        let (mine, others): (Vec<_>, Vec<_>) = std::mem::take(&mut *cleanups)
            .into_iter()
            .filter(|(_, task)| !task.is_finished())
            .partition(|(id, _)| *id == here);
        *cleanups = others;
        mine.into_iter().map(|(_, task)| task).collect()
    };
    if mine.is_empty() {
        return;
    }
    let _ = tokio::time::timeout(limit, futures_util::future::join_all(mine)).await;
}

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

/// How many hex characters of a [`claim_commitment`] an actor's name
/// carries: 128 bits.
pub const CLAIM_HEX: usize = 32;

/// What the provisioning daemon puts in a host's creation spec (for an
/// actor, the last part of its name) so the host admits only that daemon's
/// first attach: the first 128 bits of SHA-256 of the session key's text,
/// in hex. Not a secret: it lets a host check a key, and nobody recover one.
pub fn claim_commitment(session_key: &str) -> String {
    use sha2::{Digest as _, Sha256};
    let digest = Sha256::digest(format!("dot-agent-deck claim\0{session_key}").as_bytes());
    digest[..CLAIM_HEX / 2]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The commitment `text` carries: its last `-`-separated part, when that is
/// [`CLAIM_HEX`] lowercase hex characters.
pub fn claim_in(text: &str) -> Option<&str> {
    let last = text.trim().rsplit('-').next()?;
    (last.len() == CLAIM_HEX
        && last
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then_some(last)
}

/// Whether `session_key` is the key `commitment` commits to.
pub fn claim_matches(commitment: &str, session_key: &str) -> bool {
    keys_match(commitment, &claim_commitment(session_key))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_claim_admits_only_its_own_key() {
        let key = super::random_hex(32).unwrap();
        let commitment = super::claim_commitment(&key);
        assert_eq!(commitment.len(), super::CLAIM_HEX);
        assert!(super::claim_matches(&commitment, &key));
        assert!(!super::claim_matches(
            &commitment,
            &super::random_hex(32).unwrap()
        ));
        let name = format!("dabcdefgh-p1-{commitment}");
        assert_eq!(super::claim_in(&name), Some(commitment.as_str()));
        assert_eq!(
            super::claim_in(&format!("{name}\n")),
            Some(commitment.as_str())
        );
        assert_eq!(super::claim_in("p1-0123abcd"), None);
        assert_eq!(super::claim_in(&"A".repeat(32)), None);
    }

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
