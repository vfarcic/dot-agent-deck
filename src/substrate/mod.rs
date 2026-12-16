//! PRD #2662: running deck agents in Agent Substrate. This first part
//! connects a deck to a Substrate cluster: the daemon-owned settings
//! ([`settings`]), the connection check ([`check`]) and the clients it needs —
//! Kubernetes ([`kube`], [`cluster`]), the control API ([`control`]) and the
//! router ([`router`]). The `substrate` command group is [`cli`].
//!
//! The daemon is the only Substrate client; no agent receives any of this.

// PRD #2662 M2: an agent's actor, its template and the transport to it.
pub mod actor_env;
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
pub mod cluster_deck;
pub mod control;
pub mod credentials;
pub mod deck_network;
pub mod egress;
pub mod kube;
#[cfg(unix)]
pub mod launch;
pub mod placement;
pub mod router;
pub mod saved_work;
pub mod settings;
pub mod sleep;
#[cfg(unix)]
pub mod sleep_monitor;
#[cfg(feature = "e2e")]
pub mod test_hooks;
pub mod work;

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

/// Why a save of one setting has no answer a client can show, by how far
/// the request got (PR #2732 review).
#[derive(Debug)]
pub enum SaveFailure {
    /// Nothing was sent, so nothing was saved: the daemon could not be
    /// reached, the capability exchange failed or ran out of time, or the
    /// request could not be written at all (it is over the frame limit).
    /// The TUI and the desktop app keep the edit open to save again.
    NotSent(crate::daemon_client::ClientError),
    /// The daemon refused it, in its own words: nothing was saved.
    Refused(String),
    /// The request was sent, or may have been, and no readable answer came
    /// back (it timed out, the connection broke after sending, or the answer
    /// could not be read): it may or may not have been saved.
    Unconfirmed(crate::daemon_client::ClientError),
}

/// Save `key` = `value` through `client` within `timeout`, from connecting
/// through the capability exchange to the answer, telling a save that never
/// left ([`SaveFailure::NotSent`]) from one that may have been written
/// ([`SaveFailure::Unconfirmed`]). The CLI, the TUI and the desktop app all
/// save through this.
pub async fn save_within(
    client: &crate::daemon_client::DaemonClient,
    key: &str,
    value: &str,
    timeout: std::time::Duration,
) -> Result<crate::daemon_client::GatedQuery<settings::SubstrateSettingsView>, SaveFailure> {
    if let Some(error) = crate::daemon_client::DaemonClient::substrate_set_unsendable(key, value) {
        return Err(SaveFailure::NotSent(error));
    }
    save_staged(timeout, client.substrate_set_connection(), |connection| {
        connection.send(key, value)
    })
    .await
}

/// [`save_within`]'s two stages under one deadline: `connect` (nothing
/// sent; `None` is a daemon that does not advertise the settings), then
/// `send` on the connection it answered.
pub async fn save_staged<C, T, Connect, Send>(
    timeout: std::time::Duration,
    connect: Connect,
    send: impl FnOnce(C) -> Send,
) -> Result<crate::daemon_client::GatedQuery<T>, SaveFailure>
where
    Connect: std::future::Future<Output = Result<Option<C>, crate::daemon_client::ClientError>>,
    Send: std::future::Future<Output = Result<T, crate::daemon_client::ClientError>>,
{
    use crate::daemon_client::{ClientError, GatedQuery};
    let deadline = tokio::time::Instant::now() + timeout;
    let connection = match tokio::time::timeout_at(deadline, connect).await {
        Err(_) => return Err(SaveFailure::NotSent(ClientError::TimedOut(timeout))),
        Ok(Err(error)) => return Err(SaveFailure::NotSent(error)),
        Ok(Ok(None)) => return Ok(GatedQuery::Unsupported),
        Ok(Ok(Some(connection))) => connection,
    };
    match tokio::time::timeout_at(deadline, send(connection)).await {
        Err(_) => Err(SaveFailure::Unconfirmed(ClientError::TimedOut(timeout))),
        Ok(Ok(answer)) => Ok(GatedQuery::Answered(answer)),
        Ok(Err(ClientError::Server(reason))) => Err(SaveFailure::Refused(reason)),
        Ok(Err(error)) => Err(SaveFailure::Unconfirmed(error)),
    }
}

/// Why a save got no answer, as the TUI and the desktop app word it: a
/// timeout is [`save_not_answered`], anything else the error itself.
pub fn save_failure_why(error: &crate::daemon_client::ClientError) -> String {
    match error {
        crate::daemon_client::ClientError::TimedOut(timeout) => save_not_answered(*timeout),
        other => other.to_string(),
    }
}

/// Why a save got no answer when the client stopped waiting after `timeout`.
pub fn save_not_answered(timeout: std::time::Duration) -> String {
    format!("the deck did not answer within {}s", timeout.as_secs())
}

/// Why a save that was never sent saved nothing, `why` being what stopped
/// it, as the TUI and the desktop app put it after "`key` was not saved: ".
pub fn save_not_sent_reason(why: &str) -> String {
    format!("it was not sent to the deck ({why}). The edit is still open: save it again.")
}

/// What the TUI and the desktop app say about a save of `key` that was never
/// sent, `why` being what stopped it.
pub fn save_not_sent_sentence(key: &str, why: &str) -> String {
    format!("{key} was not saved: {}", save_not_sent_reason(why))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon_client::ClientError;

    /// The desktop fixture's sentences for a save that was not sent and a
    /// reading closed without an answer (`FIXTURE_NOT_SENT` and
    /// `FIXTURE_UNREADABLE` in desktop/src/lib/substrate.ts, pinned there to
    /// the same text) are what the bridge writes for those outcomes.
    #[test]
    fn the_screenshot_sentences_are_the_bridge_s() {
        let refused =
            ClientError::Server("the deck is not accepting new connections right now".into());
        assert_eq!(
            save_not_sent_reason(&save_failure_why(&refused)),
            "it was not sent to the deck (daemon returned error: the deck is not accepting new connections right now). The edit is still open: save it again."
        );
        let unread = ClientError::Unanswered(
            ClientError::Malformed("daemon closed connection before sending RESP".into())
                .to_string(),
        );
        assert_eq!(
            unread.to_string(),
            "no answer was read after the request was sent (malformed daemon response: daemon closed connection before sending RESP); unknown whether the daemon acted on it"
        );
    }
}
