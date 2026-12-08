//! In an `e2e` build only: what the docs screenshots use to put the Substrate
//! form in states a real daemon reaches only by chance or with a cluster.
//!
//! - [`SET_BARRIER_ENV`] names a file; while it exists, a person's settings
//!   change waits before it is applied, so a client shows a save that was sent
//!   and not yet answered. The wait gives up after [`BARRIER_LIMIT`], so a
//!   test that died cannot hold the daemon's answer for good.
//! - [`REPORT_ENV`] names a JSON file holding a
//!   [`super::check::SubstrateTestReport`]; a person's connection check
//!   answers it instead of reaching a cluster. A file that cannot be read as
//!   a report is ignored, and the real check runs.
//!
//! Both act after the daemon has refused an agent's pane, so neither changes
//! who may change the settings or run the check.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::check::SubstrateTestReport;

/// The file whose existence holds a settings change back.
pub const SET_BARRIER_ENV: &str = "DOT_AGENT_DECK_TEST_SUBSTRATE_SET_BARRIER";

/// The JSON report a connection check answers instead of running.
pub const REPORT_ENV: &str = "DOT_AGENT_DECK_TEST_SUBSTRATE_REPORT";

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
