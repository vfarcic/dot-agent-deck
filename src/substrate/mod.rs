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
pub mod discovery;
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

/// PRD #2662 M5c fix round 6: [`save_within`] for the Cluster step's
/// `kubeconfig` (`None` keeps the saved one) and `context`, saved as one
/// choice: the daemon refuses a context the kubeconfig it leaves in effect
/// does not offer, when it can read that kubeconfig. [`crate::daemon_client::GatedQuery::Unsupported`] from a
/// daemon without [`crate::daemon_protocol::CAP_SUBSTRATE_SETUP`]; the guides
/// then save the two one at a time ([`save_cluster_one_by_one`]).
pub async fn save_cluster_within(
    client: &crate::daemon_client::DaemonClient,
    kubeconfig: Option<&str>,
    context: &str,
    timeout: std::time::Duration,
) -> Result<crate::daemon_client::GatedQuery<settings::SubstrateSettingsView>, SaveFailure> {
    if let Some(error) =
        crate::daemon_client::DaemonClient::substrate_cluster_unsendable(kubeconfig, context)
    {
        return Err(SaveFailure::NotSent(error));
    }
    save_staged(
        timeout,
        client.substrate_cluster_connection(),
        |connection| connection.send_cluster(kubeconfig, context),
    )
    .await
}

/// PRD #2662 M5c fix round 6: how a guide saves `key` = `value` when `key`
/// is half of the Cluster step's choice, as the kubeconfig and context pair
/// [`save_cluster`] sends, given the settings `view` shows: a context with
/// the saved kubeconfig, which the daemon judges it against; a kubeconfig
/// with the saved context when it is the saved kubeconfig, and otherwise
/// with the context cleared, since the saved one named a context of another
/// kubeconfig ([`CONTEXT_CLEARED`]). An empty kubeconfig, or one of only
/// spaces, is the saved one when none is saved (fix round 7, R7-1): both
/// leave the daemon's own lookup in effect. A withheld value
/// ([`settings::WITHHELD_VALUE`]) is not saved here (MD1 fix round 4, R4-2):
/// the placeholder is never sent as a value. `None` for any other key.
pub fn cluster_pair_for(
    view: &settings::SubstrateSettingsView,
    key: &str,
    value: &str,
) -> Option<(Option<String>, String)> {
    let saved = |key: &str| {
        view.entry(key)
            .filter(|entry| entry.source == settings::SettingSource::Set)
            .and_then(|entry| entry.value.clone())
            .filter(|value| value != settings::WITHHELD_VALUE)
    };
    match key {
        "context" => Some((None, value.to_string())),
        "kubeconfig" => {
            let unchanged = match saved("kubeconfig") {
                Some(saved) => saved == value,
                None => value.chars().all(|c| c == ' '),
            };
            let context = if unchanged {
                saved("context").unwrap_or_default()
            } else {
                String::new()
            };
            Some((Some(value.to_string()), context))
        }
        _ => None,
    }
}

/// [`cluster_pair_for`]'s answer for a kubeconfig, which is always a pair.
fn kubeconfig_pair(view: &settings::SubstrateSettingsView, kubeconfig: &str) -> (String, String) {
    match cluster_pair_for(view, "kubeconfig", kubeconfig) {
        Some((Some(kubeconfig), context)) => (kubeconfig, context),
        _ => (kubeconfig.to_string(), String::new()),
    }
}

/// What the guides say when saving another kubeconfig cleared the saved
/// context ([`cluster_pair_for`]).
pub const CONTEXT_CLEARED: &str = "The saved context was cleared with it: it named a context of the kubeconfig before. The new kubeconfig's current-context is used unless you choose another.";

/// Whether the save of `key` that turned the settings `before` into `after`
/// cleared the context with a new kubeconfig ([`CONTEXT_CLEARED`]).
pub fn context_cleared_by(
    key: &str,
    before: Option<&settings::SubstrateSettingsView>,
    after: &settings::SubstrateSettingsView,
) -> bool {
    let set = |view: &settings::SubstrateSettingsView| {
        view.entry("context")
            .is_some_and(|entry| entry.source == settings::SettingSource::Set)
    };
    key == "kubeconfig" && before.is_some_and(set) && !set(after)
}

/// [`save_cluster_within`] where the daemon cannot save the pair: the
/// kubeconfig (when given), then the context, each by [`save_within`]; the
/// first failure stops it.
pub async fn save_cluster_one_by_one(
    client: &crate::daemon_client::DaemonClient,
    kubeconfig: Option<&str>,
    context: &str,
    timeout: std::time::Duration,
) -> Result<crate::daemon_client::GatedQuery<settings::SubstrateSettingsView>, SaveFailure> {
    if let Some(kubeconfig) = kubeconfig
        && let crate::daemon_client::GatedQuery::Unsupported =
            save_within(client, "kubeconfig", kubeconfig, timeout).await?
    {
        return Ok(crate::daemon_client::GatedQuery::Unsupported);
    }
    save_within(client, "context", context, timeout).await
}

/// PRD #2662 M5c fix round 7 (A7-1): save `kubeconfig` with the context
/// [`cluster_pair_for`] pairs it with, judged against the settings the
/// daemon holds now, as stored: the saved context when `kubeconfig` is the
/// saved kubeconfig, else none. For a client that shows the settings
/// escaped or shortened, whose own copy cannot tell two kubeconfigs apart
/// (the desktop app). A settings read that fails or runs out of time sends
/// nothing ([`SaveFailure::NotSent`]); a daemon without the settings is
/// `Unsupported`.
pub async fn save_kubeconfig_keeping_context(
    client: &crate::daemon_client::DaemonClient,
    kubeconfig: &str,
    timeout: std::time::Duration,
) -> Result<crate::daemon_client::GatedQuery<settings::SubstrateSettingsView>, SaveFailure> {
    use crate::daemon_client::{ClientError, GatedQuery};
    let deadline = tokio::time::Instant::now() + timeout;
    let view = match tokio::time::timeout_at(deadline, client.substrate_settings()).await {
        Err(_) => return Err(SaveFailure::NotSent(ClientError::TimedOut(timeout))),
        Ok(Err(error)) => return Err(SaveFailure::NotSent(error)),
        Ok(Ok(GatedQuery::Unsupported)) => return Ok(GatedQuery::Unsupported),
        Ok(Ok(GatedQuery::Answered(view))) => view,
    };
    let (kubeconfig, context) = kubeconfig_pair(&view, kubeconfig);
    let left = deadline.saturating_duration_since(tokio::time::Instant::now());
    save_cluster(client, Some(&kubeconfig), &context, left).await
}

/// [`save_cluster_within`], falling back to [`save_cluster_one_by_one`] on a
/// daemon that cannot save the pair.
pub async fn save_cluster(
    client: &crate::daemon_client::DaemonClient,
    kubeconfig: Option<&str>,
    context: &str,
    timeout: std::time::Duration,
) -> Result<crate::daemon_client::GatedQuery<settings::SubstrateSettingsView>, SaveFailure> {
    match save_cluster_within(client, kubeconfig, context, timeout).await? {
        crate::daemon_client::GatedQuery::Unsupported => {
            save_cluster_one_by_one(client, kubeconfig, context, timeout).await
        }
        answered => Ok(answered),
    }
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

    /// PRD #2662 M5c fix round 6: the guides save a kubeconfig or a context
    /// with the other half of the Cluster step's choice. Another kubeconfig
    /// goes with the context cleared, since the saved one named a context of
    /// the kubeconfig before; the same kubeconfig keeps it; a context goes
    /// with the saved kubeconfig, which the deck judges it against.
    #[test]
    fn a_kubeconfig_and_its_context_are_saved_as_one_choice() {
        let shown = |text: &str| {
            settings::view(
                &settings::parse(text).unwrap(),
                std::path::Path::new("/cfg/substrate.toml"),
                "deck",
                Vec::new(),
            )
        };
        let both = shown("kubeconfig = \"/k/A\"\ncontext = \"a1\"\n");
        assert_eq!(
            cluster_pair_for(&both, "kubeconfig", "/k/B"),
            Some((Some("/k/B".into()), String::new()))
        );
        assert_eq!(
            cluster_pair_for(&both, "kubeconfig", "/k/A"),
            Some((Some("/k/A".into()), "a1".into()))
        );
        assert_eq!(
            cluster_pair_for(&both, "kubeconfig", ""),
            Some((Some(String::new()), String::new()))
        );
        assert_eq!(
            cluster_pair_for(&both, "context", "a2"),
            Some((None, "a2".into()))
        );
        assert_eq!(cluster_pair_for(&both, "image", "x"), None);
        let after = shown("kubeconfig = \"/k/B\"\n");
        assert!(context_cleared_by("kubeconfig", Some(&both), &after));
        assert!(!context_cleared_by("context", Some(&both), &after));
        assert!(!context_cleared_by("kubeconfig", Some(&after), &after));
    }

    /// PRD #2662 M5c fix round 7 (R7-1): with no kubeconfig saved, an empty
    /// one, or one of only spaces, is no change: the saved context stays,
    /// as the desktop keeps it. A saved kubeconfig emptied is a change.
    #[test]
    fn an_unset_kubeconfig_saved_empty_keeps_the_context() {
        let view = settings::view(
            &settings::parse("context = \"prod\"\n").unwrap(),
            std::path::Path::new("/cfg/substrate.toml"),
            "deck",
            Vec::new(),
        );
        for typed in ["", "  "] {
            assert_eq!(
                cluster_pair_for(&view, "kubeconfig", typed),
                Some((Some(typed.into()), "prod".into())),
                "{typed:?}"
            );
        }
        assert_eq!(
            cluster_pair_for(&view, "kubeconfig", "/k/A"),
            Some((Some("/k/A".into()), String::new()))
        );
    }

    /// MD1 fix round 4 (R4-2): a saved context that is not valid is withheld,
    /// and saving the saved kubeconfig unchanged sends an empty context, as
    /// the desktop's guide does, never the placeholder the view shows.
    #[test]
    fn a_withheld_context_is_not_sent_with_the_saved_kubeconfig() {
        // As TOML writes them: spaces at either end, and a direction character.
        for context in ["\" prod \"", "\"pro\\u202Ed\""] {
            let view = settings::view(
                &settings::parse(&format!("kubeconfig = \"/k/A\"\ncontext = {context}\n")).unwrap(),
                std::path::Path::new("/cfg/substrate.toml"),
                "deck",
                Vec::new(),
            );
            assert_eq!(
                view.entry("context").and_then(|e| e.value.as_deref()),
                Some(settings::WITHHELD_VALUE),
                "{context:?} is withheld"
            );
            assert_eq!(
                cluster_pair_for(&view, "kubeconfig", "/k/A"),
                Some((Some("/k/A".into()), String::new())),
                "{context:?}"
            );
            assert_eq!(
                kubeconfig_pair(&view, "/k/A"),
                ("/k/A".into(), String::new()),
                "{context:?}"
            );
        }
        // A withheld kubeconfig is not the saved one either: emptying the
        // field keeps a valid saved context, as with no kubeconfig saved.
        let view = settings::view(
            &settings::parse("kubeconfig = \" /k/A \"\ncontext = \"prod\"\n").unwrap(),
            std::path::Path::new("/cfg/substrate.toml"),
            "deck",
            Vec::new(),
        );
        assert_eq!(
            cluster_pair_for(&view, "kubeconfig", ""),
            Some((Some(String::new()), "prod".into()))
        );
    }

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
