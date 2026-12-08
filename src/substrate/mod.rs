//! PRD #2662: running deck agents in Agent Substrate. This first part
//! connects a deck to a Substrate cluster: the daemon-owned settings
//! ([`settings`]), the connection check ([`check`]) and the clients it needs —
//! Kubernetes ([`kube`], [`cluster`]), the control API ([`control`]) and the
//! router ([`router`]). The `substrate` command group is [`cli`].
//!
//! The daemon is the only Substrate client; no agent receives any of this.

// PRD #2662 M2: an agent's actor, its template and the transport to it.
#[cfg(unix)]
pub mod actors;
// Generated from Substrate's ateapi.proto by scripts/substrate-proto-gen.sh.
#[allow(
    clippy::all,
    clippy::pedantic,
    rustdoc::all,
    missing_docs,
    dead_code,
    unused_qualifications
)]
#[rustfmt::skip]
pub mod ateapi_v1;
pub mod check;
pub mod cli;
pub mod cluster;
pub mod control;
pub mod kube;
pub mod placement;
pub mod router;
pub mod settings;
#[cfg(feature = "e2e")]
pub mod test_hooks;

/// How long a client (the CLI, the TUI, the desktop app) waits for the
/// daemon to read or write the Substrate settings, from connecting through
/// the capability exchange to the answer.
pub const SETTINGS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// How long a client waits for the connection check, end to end. Longer
/// than the daemon's own [`check::CHECK_BUDGET`], so a check that runs its
/// whole course still answers.
pub const TEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// What the desktop app and the TUI say when the deck they are attached to
/// runs a daemon that predates the Substrate settings (it does not advertise
/// `substrate-settings`). The CLI's own sentence is [`cli`]'s, since it also
/// names the exit code's meaning.
pub const OLDER_DAEMON: &str = "This deck's daemon is too old for Substrate: restart it on this version (dot-agent-deck daemon restart), then open this again.";

/// Whether a failed save leaves it unknown whether the daemon wrote it: the
/// request went out, or may have, and no readable answer came back (it timed
/// out, the connection broke after sending, or the answer could not be
/// read). Only a refusal in the daemon's words, or a daemon that could not
/// be reached at all, means nothing was saved.
pub fn save_unconfirmed(error: &crate::daemon_client::ClientError) -> bool {
    use crate::daemon_client::ClientError;
    matches!(
        error,
        ClientError::TimedOut(_) | ClientError::Unanswered(_) | ClientError::Malformed(_)
    )
}

/// Why a save got no answer when the client stopped waiting after `timeout`.
pub fn save_not_answered(timeout: std::time::Duration) -> String {
    format!("the deck did not answer within {}s", timeout.as_secs())
}

/// What the TUI and the desktop app say about a save of `key` that the
/// daemon did not confirm, `why` being why there was no answer. Both reload
/// the stored settings after saying it.
pub fn save_unconfirmed_sentence(key: &str, why: &str) -> String {
    format!(
        "{key} was not confirmed: {why}. It may or may not have been saved; the settings shown are read again from the deck."
    )
}

/// The connection check's last sentence when every piece passed, as the CLI,
/// the TUI and the desktop app write it.
pub const VERDICT_OK: &str = "The deck can reach Substrate.";

/// The connection check's last sentence when a piece did not pass.
pub const VERDICT_NOT_YET: &str =
    "The deck cannot use Substrate yet: fix what failed above, then test again.";

/// The mark a check line starts with, as the CLI, the TUI and the desktop app
/// write it: `ok  `, `FAIL`, `skip` or `note`.
pub fn piece_mark(state: check::PieceState) -> &'static str {
    match state {
        check::PieceState::Pass => "ok  ",
        check::PieceState::Fail => "FAIL",
        check::PieceState::Skipped => "skip",
        check::PieceState::Info => "note",
    }
}
