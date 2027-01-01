//! PRD #2662 M9b: the heartbeat a cluster deck's liveness probe checks.
//!
//! The deck's pod has no listener the kubelet can reach (its link is on the
//! pod's loopback) and no shell, so its probe runs the deck's own binary:
//! `dot-agent-deck daemon alive` ([`check`]), which passes while the daemon
//! has written [`FILE`] in its state directory within [`STALE_AFTER`]. The
//! daemon writes it every [`INTERVAL`] ([`run`]), after taking its state's lock,
//! so a daemon whose state is stuck stops beating and the kubelet replaces
//! the pod.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::state::SharedState;

/// The file, in the daemon's state directory.
pub const FILE: &str = "heartbeat";

/// How often a cluster deck's daemon writes it.
pub const INTERVAL: Duration = Duration::from_secs(10);

/// How old it may be before the daemon counts as stuck: several missed beats,
/// so one slow write does not restart the pod.
pub const STALE_AFTER: Duration = Duration::from_secs(60);

/// [`FILE`] in `state_dir`.
pub fn path_in(state_dir: &Path) -> PathBuf {
    state_dir.join(FILE)
}

/// Blocking: write one beat to `path`. The file's modification time is the
/// beat; it holds nothing else.
pub fn beat(path: &Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, b"")?;
    // A rewrite of an empty file to an empty file may leave the time as it
    // was on some filesystems: set it.
    std::fs::File::options()
        .write(true)
        .open(path)?
        .set_modified(SystemTime::now())
}

/// Whether the daemon beat at `path` within [`STALE_AFTER`] of `now`. The
/// error says why not, for the probe's output.
pub fn check(path: &Path, now: SystemTime) -> Result<(), String> {
    let modified = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!("the daemon has not written {} yet", path.display())
            } else {
                format!("{} could not be read: {e}", path.display())
            }
        })?;
    // A beat from the future (a clock set back) counts as fresh.
    let age = now.duration_since(modified).unwrap_or_default();
    if age > STALE_AFTER {
        return Err(format!(
            "the daemon last wrote {} {}s ago, more than {}s",
            path.display(),
            age.as_secs(),
            STALE_AFTER.as_secs()
        ));
    }
    Ok(())
}

/// A cluster deck's daemon: beat to `path` every [`INTERVAL`], each time once
/// it holds `state`'s lock, until the task is aborted. A failed write is
/// logged and tried again at the next beat.
pub async fn run(path: PathBuf, state: SharedState) {
    let mut ticker = tokio::time::interval(INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        drop(state.read().await);
        let file = path.clone();
        match tokio::task::spawn_blocking(move || beat(&file)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                tracing::warn!(path = %path.display(), error = %e, "heartbeat not written")
            }
            Err(e) => tracing::warn!(error = %e, "heartbeat write did not finish"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    /// Scenario: A deck's state directory has no heartbeat yet, then one just written, then one older than the limit, then one from a clock set back. The probe fails with a reason until the first beat, passes on a fresh one, fails naming the age on the old one, and passes on the one from the future.
    #[spec("substrate/install/002")]
    #[test]
    fn install_002_the_liveness_probe_passes_on_a_fresh_heartbeat_only() {
        let dir = crate::test_temp::tempdir().unwrap();
        let path = path_in(&dir.path().join("state"));
        let now = SystemTime::now();
        let missing = check(&path, now).unwrap_err();
        assert!(missing.contains("not written"), "{missing}");

        beat(&path).unwrap();
        assert_eq!(check(&path, now), Ok(()));
        assert_eq!(check(&path, now + STALE_AFTER - INTERVAL), Ok(()));

        let late = now + STALE_AFTER + Duration::from_secs(30);
        let stale = check(&path, late).unwrap_err();
        assert!(stale.contains("ago") && stale.contains("60s"), "{stale}");

        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(now + Duration::from_secs(3600))
            .unwrap();
        assert_eq!(
            check(&path, now),
            Ok(()),
            "a clock set back is not a stuck daemon"
        );
    }

    /// Scenario: The daemon's heartbeat task runs on a paused clock. Its first beat is written at once and the file is fresh; a beat is written again after each interval.
    #[tokio::test(start_paused = true)]
    async fn the_daemon_beats_at_once_and_then_every_interval() {
        let dir = crate::test_temp::tempdir().unwrap();
        let path = path_in(dir.path());
        let state: SharedState = Default::default();
        let task = tokio::spawn(run(path.clone(), state));
        for _ in 0..50 {
            tokio::task::yield_now().await;
            if path.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(check(&path, SystemTime::now()), Ok(()));
        std::fs::remove_file(&path).unwrap();
        tokio::time::sleep(INTERVAL).await;
        for _ in 0..50 {
            if path.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert!(path.exists(), "a second beat after the interval");
        task.abort();
    }
}
