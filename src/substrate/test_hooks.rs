//! In an `e2e` build only: what the docs screenshots use to put the Substrate
//! form in states a real daemon reaches only by chance or with a cluster.
//!
//! - [`SET_BARRIER_ENV`] names a file; while it exists, a person's settings
//!   change waits before it is applied, so a client shows a save that was sent
//!   and not yet answered. The wait gives up after [`BARRIER_LIMIT`], so a
//!   test that died cannot hold the daemon's answer for good.
//! - [`SET_UNANSWERED_ENV`] names a file; while it exists, a person's
//!   settings change is applied and its connection closed with no answer, so
//!   a client shows a save whose reply was lost: not confirmed, read back.
//! - [`HELLO_REFUSED_ENV`] names a file; while it exists, the daemon refuses
//!   the capability exchange of every follow-on connection (a `Hello` with
//!   `follow_on`), so a client's settings change is never sent: not saved,
//!   the edit kept open.
//! - [`GET_UNANSWERED_ENV`] names a file; while it exists, a reading of the
//!   settings is closed with no answer, so a client cannot read them back
//!   after a save whose reply was lost.
//! - [`REPORT_ENV`] names a JSON file holding a
//!   [`super::check::SubstrateTestReport`]; a person's connection check
//!   answers it instead of reaching a cluster. A file that cannot be read as
//!   a report is ignored, and the real check runs.
//! - [`ATESPACE_ENV`] lists the sandboxes and templates a removal of the
//!   stand-in deck finds and deletes; without it there are none.
//! - [`LOOK_EVERY_ENV`] shortens the hour between two looks for what the deck
//!   cleans up ([`super::tidy`]), in seconds.
//!
//! The change and check hooks act after the daemon has refused an agent's
//! pane, so none changes who may change the settings or run the check; the
//! other two only refuse or drop, so neither lets anything through.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::check::SubstrateTestReport;

/// The file whose existence holds a settings change back.
pub const SET_BARRIER_ENV: &str = "DOT_AGENT_DECK_TEST_SUBSTRATE_SET_BARRIER";

/// The file whose existence drops a settings change's answer.
pub const SET_UNANSWERED_ENV: &str = "DOT_AGENT_DECK_TEST_SUBSTRATE_SET_UNANSWERED";

/// The file whose existence refuses every follow-on connection's `Hello`.
pub const HELLO_REFUSED_ENV: &str = "DOT_AGENT_DECK_TEST_SUBSTRATE_HELLO_REFUSED";

/// What the daemon answers a follow-on `Hello` it refuses for
/// [`HELLO_REFUSED_ENV`].
pub const HELLO_REFUSED_MESSAGE: &str = "the deck is not accepting new connections right now";

/// The file whose existence drops a settings reading's answer.
pub const GET_UNANSWERED_ENV: &str = "DOT_AGENT_DECK_TEST_SUBSTRATE_GET_UNANSWERED";

/// The JSON report a connection check answers instead of running.
pub const REPORT_ENV: &str = "DOT_AGENT_DECK_TEST_SUBSTRATE_REPORT";

/// What the stand-in deck's atespace holds: `actor/<name>` and
/// `template/<name>`, separated by commas.
pub const ATESPACE_ENV: &str = "DOT_AGENT_DECK_TEST_SUBSTRATE_ATESPACE";

/// The names [`ATESPACE_ENV`] lists: the actors, then the templates.
pub fn atespace_objects() -> (Vec<String>, Vec<String>) {
    let listed = std::env::var(ATESPACE_ENV).unwrap_or_default();
    let of = |kind: &str| {
        listed
            .split(',')
            .filter_map(|object| Some(object.strip_prefix(kind)?.to_string()))
            .collect()
    };
    (of("actor/"), of("template/"))
}

/// How many seconds pass between two looks for what the deck cleans up.
pub const LOOK_EVERY_ENV: &str = "DOT_AGENT_DECK_TEST_SUBSTRATE_LOOK_SECS";

/// What [`LOOK_EVERY_ENV`] sets.
pub fn look_every() -> Option<Duration> {
    let set = std::env::var(LOOK_EVERY_ENV).ok()?;
    Some(Duration::from_secs(set.parse().ok().filter(|s| *s > 0)?))
}

/// The longest a settings change waits at the barrier.
pub const BARRIER_LIMIT: Duration = Duration::from_secs(60);

/// Wait while [`SET_BARRIER_ENV`]'s file exists, at most [`BARRIER_LIMIT`].
pub async fn set_barrier() {
    let Some(path) = std::env::var_os(SET_BARRIER_ENV).map(PathBuf::from) else {
        return;
    };
    let deadline = Instant::now() + BARRIER_LIMIT;
    while tokio::fs::try_exists(&path).await.unwrap_or(false) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Whether [`SET_UNANSWERED_ENV`]'s file exists: a change that was applied
/// then goes unanswered.
pub async fn set_unanswered() -> bool {
    named_file_exists(SET_UNANSWERED_ENV).await
}

/// Whether [`HELLO_REFUSED_ENV`]'s file exists: a follow-on `Hello` is
/// refused.
pub async fn hello_refused() -> bool {
    named_file_exists(HELLO_REFUSED_ENV).await
}

/// Whether [`GET_UNANSWERED_ENV`]'s file exists: a settings reading goes
/// unanswered.
pub async fn get_unanswered() -> bool {
    named_file_exists(GET_UNANSWERED_ENV).await
}

async fn named_file_exists(env: &str) -> bool {
    match std::env::var_os(env) {
        Some(path) => tokio::fs::try_exists(PathBuf::from(path))
            .await
            .unwrap_or(false),
        None => false,
    }
}

/// The report [`REPORT_ENV`] names, when it names one that reads as a report.
pub async fn fixture_report() -> Option<SubstrateTestReport> {
    let path = std::env::var_os(REPORT_ENV)?;
    let text = tokio::fs::read_to_string(&path).await.ok()?;
    match serde_json::from_str(&text) {
        Ok(report) => Some(report),
        Err(e) => {
            tracing::warn!("{REPORT_ENV} is not a Substrate check report ({e}); running the check");
            None
        }
    }
}
