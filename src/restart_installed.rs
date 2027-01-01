//! The remote half of an upgrade's restart: what `daemon restart-installed`
//! does, run through the build the upgrade just installed.
//!
//! The daemon restarts onto the build at the path it was started from. An
//! upgrade updates `~/.local/bin` or the Homebrew install, and the daemon may
//! have been started from neither: from the desktop app's bundled build, for
//! one (issue #3150). It then refuses, because its own copy is still the old
//! version or is gone. This process is the build that was installed, so it
//! takes the daemon's place itself: it asks the daemon to stop for a client
//! that starts its own build ([`RestartSuccessor::ClientSpawns`], under the
//! same live-agent policy and confirmation), waits for it to leave the
//! endpoint, and starts itself there.
//!
//! Both requests are ones a daemon that advertises the restart already
//! answers, so this needs nothing from the running daemon's release.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::daemon_client::{ClientError, DaemonClient, GatedQuery, RestartDaemonRequest};
use crate::daemon_protocol::{RestartDaemonReply, RestartRefusalReason, RestartSuccessor};

/// How long the daemon that agreed to stop may take to leave its endpoint.
pub const RELEASE_TIMEOUT: Duration = Duration::from_secs(15);
const RELEASE_POLL: Duration = Duration::from_millis(100);
/// Bound on one check of whether the endpoint was left.
const RELEASE_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Whether this build may take over from a daemon that refused to restart onto
/// its own copy.
///
/// - Only when this build is the version the caller installed, so a caller that
///   expects another release never ends up on this one.
/// - Only for a refusal that says the daemon's own copy is not that build: it
///   reports another version, or it is not there.
/// - Never under a service manager: its service names the copy it runs, and
///   would start that one again at the next login.
/// - Not on Windows, where a process started from an ssh session is not known
///   to outlive it.
fn may_take_over(
    reason: RestartRefusalReason,
    expected: Option<&str>,
    this_version: &str,
    supervised: bool,
) -> bool {
    let bare = |v: &str| v.strip_prefix('v').unwrap_or(v).to_string();
    cfg!(unix)
        && !supervised
        && expected.is_some_and(|v| bare(v) == bare(this_version))
        && matches!(
            reason,
            RestartRefusalReason::VersionMismatch
                | RestartRefusalReason::TargetMissing
                | RestartRefusalReason::TargetUnresolvable
        )
}

/// Whether a service manager starts the running daemon, given that the daemon
/// says so (`reported`).
///
/// On macOS a daemon up to 0.52.6 can say so wrongly: one that replaced a
/// daemon the desktop app had started could take the app's own launchd name
/// for a service's ([`crate::daemon_restart::detect_supervisor`]). So there the
/// answer also needs a launchd service that mentions the deck.
pub fn service_starts_the_daemon(reported: bool, home: &Path) -> bool {
    if !reported || !cfg!(target_os = "macos") {
        return reported;
    }
    launchd_service_mentions_the_deck(&[
        home.join("Library/LaunchAgents"),
        "/Library/LaunchAgents".into(),
        "/Library/LaunchDaemons".into(),
    ])
}

/// Whether a file in one of `dirs` mentions the deck's binary. Paths are plain
/// bytes in both plist formats. What cannot be read counts as mentioning it,
/// so a doubt leaves the daemon to its service.
fn launchd_service_mentions_the_deck(dirs: &[PathBuf]) -> bool {
    const NAME: &[u8] = b"dot-agent-deck";
    dirs.iter().any(|dir| match std::fs::read_dir(dir) {
        Ok(mut entries) => entries.any(|entry| {
            let Ok(path) = entry.map(|e| e.path()) else {
                return true;
            };
            path.extension().is_some_and(|e| e == "plist")
                && std::fs::read(&path)
                    .map_or(true, |plist| plist.windows(NAME.len()).any(|w| w == NAME))
        }),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    })
}

/// Ask the daemon behind `client` to restart onto the build at its own path
/// and, when that copy is not the build this process is, to stop so `spawn`
/// can start this one.
///
/// `request.successor` is ignored. An error is [`ClientError::Unanswered`]
/// whenever the daemon may have stopped, so the caller checks what answers
/// before it says what happened.
pub async fn restart_installed(
    client: &DaemonClient,
    request: RestartDaemonRequest,
    supervised: bool,
    spawn: impl FnOnce() -> std::io::Result<()>,
) -> Result<GatedQuery<RestartDaemonReply>, ClientError> {
    let own_copy = RestartDaemonRequest {
        successor: RestartSuccessor::Installed,
        ..request
    };
    let answer = client.restart_daemon(own_copy.clone()).await?;
    let GatedQuery::Answered(RestartDaemonReply::Refused { reason, message }) = &answer else {
        return Ok(answer);
    };
    if !may_take_over(
        *reason,
        own_copy.expected_version.as_deref(),
        crate::daemon_upgrade::CLIENT_VERSION,
        supervised,
    ) {
        return Ok(answer);
    }
    tracing::info!(
        %message,
        "the daemon was started from another copy; asking it to stop so this build replaces it"
    );
    let taking_over = RestartDaemonRequest {
        successor: RestartSuccessor::ClientSpawns,
        ..own_copy
    };
    let answer = client.restart_daemon(taking_over).await;
    // A lost answer may have been an acceptance. A daemon that did not accept
    // keeps its endpoint, so the wait below starts nothing beside it.
    let may_have_stopped = matches!(
        answer,
        Ok(GatedQuery::Answered(RestartDaemonReply::Accepted { .. }))
            | Err(ClientError::Unanswered(_))
    );
    if may_have_stopped {
        let started = match wait_until_released(client).await {
            Ok(()) => spawn().map_err(|e| format!("this build could not be started: {e}")),
            Err(why) => Err(why),
        };
        if let Err(why) = started {
            return Err(ClientError::Unanswered(match answer {
                Err(lost) => format!("{lost}, and {why}"),
                Ok(_) => format!("the daemon agreed to stop, but {why}"),
            }));
        }
    }
    answer
}

/// Wait for the daemon to leave the endpoint. A probe that learned nothing is
/// not an answer: a daemon shutting down can accept a connection and close it.
async fn wait_until_released(client: &DaemonClient) -> Result<(), String> {
    let released = async {
        loop {
            let probe = tokio::time::timeout(RELEASE_PROBE_TIMEOUT, client.probe_running());
            if matches!(probe.await, Ok(Ok(None))) {
                return;
            }
            tokio::time::sleep(RELEASE_POLL).await;
        }
    };
    tokio::time::timeout(RELEASE_TIMEOUT, released)
        .await
        .map_err(|_| {
            format!(
                "it was still at its endpoint {}s later",
                RELEASE_TIMEOUT.as_secs()
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn this_build_takes_over_only_for_its_own_version_and_a_copy_that_is_not_it() {
        use RestartRefusalReason as R;
        for reason in [R::VersionMismatch, R::TargetMissing, R::TargetUnresolvable] {
            assert!(may_take_over(reason, Some("0.2.0"), "0.2.0", false));
            assert!(may_take_over(reason, Some("v0.2.0"), "0.2.0", false));
            assert!(
                !may_take_over(reason, Some("0.2.0"), "0.2.0", true),
                "a service would start its own copy again"
            );
            assert!(!may_take_over(reason, Some("0.3.0"), "0.2.0", false));
            assert!(!may_take_over(reason, None, "0.2.0", false));
        }
        for reason in [R::InProgress, R::TargetDidNotAnswer, R::Unknown] {
            assert!(!may_take_over(reason, Some("0.2.0"), "0.2.0", false));
        }
    }

    #[test]
    fn only_a_launchd_service_that_mentions_the_deck_counts_as_one() {
        let root = tempfile::tempdir().unwrap();
        let agents = root.path().join("LaunchAgents");
        let dirs = [agents.clone(), root.path().join("absent")];
        assert!(!launchd_service_mentions_the_deck(&dirs), "no directory");
        std::fs::create_dir(&agents).unwrap();
        std::fs::write(agents.join("com.example.other.plist"), "/usr/bin/other").unwrap();
        std::fs::write(agents.join("notes.txt"), "dot-agent-deck").unwrap();
        assert!(!launchd_service_mentions_the_deck(&dirs), "another service");
        std::fs::write(
            agents.join("my.deck.plist"),
            b"bplist00\xff/Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck\x00",
        )
        .unwrap();
        assert!(launchd_service_mentions_the_deck(&dirs));
        // A plist that cannot be read is not evidence that there is none.
        std::fs::remove_file(agents.join("my.deck.plist")).unwrap();
        std::fs::create_dir(agents.join("unreadable.plist")).unwrap();
        assert!(launchd_service_mentions_the_deck(&dirs));
    }

    #[test]
    fn a_daemon_that_reports_no_service_has_none_and_a_report_is_checked_on_macos() {
        let home = tempfile::tempdir().unwrap();
        assert!(!service_starts_the_daemon(false, home.path()));
        let agents = home.path().join("Library/LaunchAgents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(agents.join("deck.plist"), "dot-agent-deck").unwrap();
        assert!(service_starts_the_daemon(true, home.path()));
    }

    /// A daemon that answers as released 0.52.4 does when it was started from
    /// the desktop app's bundled build and the upgrade went to Homebrew (issue
    /// #3150): the JSON is what that release writes, spelled out rather than
    /// built from this build's types. It leaves its endpoint once it accepted.
    /// Returns what it was asked.
    #[cfg(unix)]
    async fn bundled_0_52_4_daemon(
        listener: crate::platform::ipc::IpcListener,
        path: std::path::PathBuf,
        busy: bool,
    ) -> Vec<serde_json::Value> {
        use crate::daemon_protocol::{KIND_REQ, KIND_RESP, read_frame, write_frame};
        let mut asked = Vec::new();
        loop {
            let mut stream = listener.accept().await.expect("accept");
            let Some((KIND_REQ, payload)) = read_frame(&mut stream).await.expect("read frame")
            else {
                continue;
            };
            let request: serde_json::Value = serde_json::from_slice(&payload).unwrap();
            let at_stake = serde_json::json!({
                "agents": [{"id": "a1", "label": "coder"}], "roles": []
            });
            let (reply, leaves) = match request["op"].as_str().unwrap() {
                "hello" => (
                    serde_json::json!({
                        "ok": true, "server_version": 12, "daemon_version": "0.52.4",
                        "instance_id": "old", "capabilities": ["restart-daemon"],
                    }),
                    false,
                ),
                "restart-daemon" if request["successor"] == "installed" => (
                    serde_json::json!({
                        "ok": false, "error": "refused",
                        "restart": {
                            "outcome": "refused", "reason": "version-mismatch",
                            "message": "the installed build at /Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck reports 0.52.4, not the expected 0.52.6",
                        },
                    }),
                    false,
                ),
                "restart-daemon" if busy && request["confirm"].is_null() => (
                    serde_json::json!({
                        "ok": false, "error": "needs confirmation",
                        "restart": {
                            "outcome": "needs-confirmation", "at_stake": at_stake, "stale": false,
                        },
                    }),
                    false,
                ),
                "restart-daemon" => (
                    serde_json::json!({
                        "ok": true,
                        "restart": {
                            "outcome": "accepted", "from_version": "0.52.4",
                            "to_version": request["expected_version"],
                            "successor": "client-spawns", "stopping": at_stake,
                        },
                    }),
                    true,
                ),
                other => panic!("0.52.4 was asked {other}"),
            };
            if request["op"] != "hello" {
                asked.push(request);
            }
            write_frame(&mut stream, KIND_RESP, reply.to_string().as_bytes())
                .await
                .expect("write reply");
            if leaves {
                drop(listener);
                let _ = std::fs::remove_file(&path);
                return asked;
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_running_0_52_4_started_from_the_app_bundle_is_replaced_by_this_build() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.sock");
        let listener = crate::daemon_protocol::bind_attach_listener(&path).expect("bind");
        let daemon = tokio::spawn(bundled_0_52_4_daemon(listener, path.clone(), true));
        let client = DaemonClient::new(path.clone());
        let spawned = std::cell::Cell::new(0);
        let ask = |confirm| {
            restart_installed(
                &client,
                RestartDaemonRequest {
                    confirm,
                    expected_version: Some(crate::daemon_upgrade::CLIENT_VERSION.into()),
                    successor: RestartSuccessor::Installed,
                },
                false,
                || {
                    assert!(!path.exists(), "started beside the daemon it replaces");
                    spawned.set(spawned.get() + 1);
                    Ok(())
                },
            )
        };
        // Live work is named first, and nothing is started.
        let confirm = match ask(None).await.unwrap() {
            GatedQuery::Answered(RestartDaemonReply::NeedsConfirmation { at_stake, .. }) => {
                at_stake
            }
            other => panic!("expected the live work to be named, got {other:?}"),
        };
        assert_eq!(spawned.get(), 0);
        let answer = ask(Some(confirm)).await.unwrap();
        assert!(
            matches!(
                answer,
                GatedQuery::Answered(RestartDaemonReply::Accepted { .. })
            ),
            "{answer:?}"
        );
        assert_eq!(spawned.get(), 1);
        let asked = daemon.await.unwrap();
        let successors: Vec<_> = asked.iter().map(|r| r["successor"].clone()).collect();
        assert_eq!(
            successors,
            ["installed", "client-spawns", "installed", "client-spawns"]
        );
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_build_that_cannot_start_after_the_daemon_left_is_not_reported_as_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.sock");
        let listener = crate::daemon_protocol::bind_attach_listener(&path).expect("bind");
        let daemon = tokio::spawn(bundled_0_52_4_daemon(listener, path.clone(), false));
        let answer = restart_installed(
            &DaemonClient::new(path),
            RestartDaemonRequest {
                confirm: None,
                expected_version: Some(crate::daemon_upgrade::CLIENT_VERSION.into()),
                successor: RestartSuccessor::Installed,
            },
            false,
            || Err(std::io::Error::other("no such build")),
        )
        .await;
        daemon.await.unwrap();
        match answer {
            Err(ClientError::Unanswered(why)) => assert!(why.contains("no such build"), "{why}"),
            other => panic!("the daemon is gone and nothing replaced it: {other:?}"),
        }
    }
}
