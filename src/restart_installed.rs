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

#[cfg(unix)]
use std::ffi::OsString;
#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::daemon_client::{ClientError, DaemonClient, GatedQuery, RestartDaemonRequest};
use crate::daemon_protocol::{RestartDaemonReply, RestartRefusalReason, RestartSuccessor};

/// How long the daemon that agreed to stop may take to leave its endpoint.
pub const RELEASE_TIMEOUT: Duration = Duration::from_secs(15);
const RELEASE_POLL: Duration = Duration::from_millis(100);
/// Bound on one check of whether the endpoint was left, and on connecting to the
/// running daemon to look at it ([`RunningDaemon::at`]). What is read from its
/// process after that has no bound of its own.
pub(crate) const RELEASE_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// What a takeover is allowed for its steps without a limit of their own: reading
/// the running daemon's process, starting this build once that daemon has left,
/// and printing the answer.
pub(crate) const LAUNCH_ALLOWANCE: Duration = Duration::from_secs(10);

/// What [`restart_installed`] may take when this build takes over: the request
/// the daemon refuses, the look at the running daemon, the second request, the
/// wait for the daemon to leave, and [`LAUNCH_ALLOWANCE`]. A caller that ends
/// this process must allow all of it: between the daemon agreeing to stop and
/// this build starting, the machine has no daemon (issue #3164).
pub const RESTART_INSTALLED_LIMIT: Duration = crate::daemon_client::RESTART_REQUEST_TIMEOUT
    .saturating_mul(2)
    .saturating_add(RELEASE_PROBE_TIMEOUT)
    .saturating_add(RELEASE_TIMEOUT)
    .saturating_add(LAUNCH_ALLOWANCE);

/// Whether a daemon that refused to restart onto its own copy gave a reason for
/// this build to take over. [`RunningDaemon::is_replaceable`] says whether it can.
///
/// - Only when this build is the version the caller installed, so a caller that
///   expects another release never ends up on this one.
/// - Only for a refusal that says the daemon's own copy is not that build: it
///   reports another version, or it is not there.
/// - Not on Windows, where a process started from an ssh session is not known
///   to outlive it.
fn may_take_over(reason: RestartRefusalReason, expected: Option<&str>, this_version: &str) -> bool {
    let bare = |v: &str| v.strip_prefix('v').unwrap_or(v).to_string();
    cfg!(unix)
        && expected.is_some_and(|v| bare(v) == bare(this_version))
        && matches!(
            reason,
            RestartRefusalReason::VersionMismatch
                | RestartRefusalReason::TargetMissing
                | RestartRefusalReason::TargetUnresolvable
        )
}

/// The daemon that answers at an endpoint on this machine, read from its
/// process rather than asked: what a build that takes its place has to know.
#[cfg(unix)]
pub struct RunningDaemon {
    pid: u32,
    env: Vec<(OsString, OsString)>,
}

#[cfg(unix)]
impl RunningDaemon {
    /// `None` when its process or its environment cannot be read.
    pub async fn at(endpoint: &Path) -> Option<Self> {
        let connect = crate::platform::ipc::IpcStream::connect(endpoint);
        let stream = tokio::time::timeout(RELEASE_PROBE_TIMEOUT, connect)
            .await
            .ok()?
            .ok()?;
        let pid = crate::platform::peercred::peer_pid(&stream).ok()?;
        let env = crate::platform::proc::environment_of(pid)?;
        Some(Self { pid, env })
    }

    fn var(&self, name: &str) -> Option<OsString> {
        let (_, value) = self.env.iter().find(|(n, _)| n == name)?;
        Some(value.clone())
    }

    fn state_dir(&self) -> PathBuf {
        crate::platform::paths::state_dir_in(|name| self.var(name))
    }

    /// Whether this process can start the daemon's replacement as the daemon
    /// itself would: no service starts it, and its state directory means the
    /// same from here. A service names the copy it runs, and would start that
    /// one again at the next login.
    ///
    /// The daemon's own word on the service is not used, because a macOS daemon
    /// up to 0.52.6 that replaced one the desktop app had started could take
    /// the app's launchd name for a service's
    /// ([`crate::daemon_restart::detect_supervisor`]).
    pub fn is_replaceable(&self) -> bool {
        use crate::daemon_restart::{SupervisionFacts, Supervisor, detect_supervisor};
        let ppid = crate::platform::proc::parent_pid_of(self.pid).unwrap_or(0);
        let facts = SupervisionFacts::of(self.pid, ppid, |name| self.var(name)?.into_string().ok());
        ppid != 0 && detect_supervisor(&facts) == Supervisor::None && self.state_dir().is_absolute()
    }

    /// Start this process's own build in the daemon's place, with the daemon's
    /// environment, so it keeps the daemon's state directory and endpoints.
    pub fn replace_with_this_build(&self) -> std::io::Result<()> {
        let exe = std::env::current_exe()?;
        // The Homebrew link rather than the versioned keg Linux reports.
        let exe = crate::daemon_restart::resolve_restart_target(&exe).unwrap_or(exe);
        crate::daemon_attach::spawn_restart_successor_in_env(&self.state_dir(), &exe, &self.env)
            .map(|_| ())
    }
}

/// Ask the daemon behind `client` to restart onto the build at its own path
/// and, when that copy is not the build this process is, to stop so this one
/// can be started.
///
/// `take_over` is awaited only then, while the daemon still runs. It answers
/// how to start this build in the daemon's place, or `None` to leave the daemon
/// alone and report its refusal.
///
/// `request.successor` is ignored. An error is [`ClientError::Unanswered`]
/// whenever the daemon may have stopped, so the caller checks what answers
/// before it says what happened.
pub async fn restart_installed<S: FnOnce() -> std::io::Result<()>>(
    client: &DaemonClient,
    request: RestartDaemonRequest,
    take_over: impl Future<Output = Option<S>>,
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
    ) {
        return Ok(answer);
    }
    let Some(spawn) = take_over.await else {
        return Ok(answer);
    };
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn this_build_takes_over_only_for_its_own_version_and_a_copy_that_is_not_it() {
        use RestartRefusalReason as R;
        for reason in [R::VersionMismatch, R::TargetMissing, R::TargetUnresolvable] {
            assert!(may_take_over(reason, Some("0.2.0"), "0.2.0"));
            assert!(may_take_over(reason, Some("v0.2.0"), "0.2.0"));
            assert!(!may_take_over(reason, Some("0.3.0"), "0.2.0"));
            assert!(!may_take_over(reason, None, "0.2.0"));
        }
        for reason in [R::InProgress, R::TargetDidNotAnswer, R::Unknown] {
            assert!(!may_take_over(reason, Some("0.2.0"), "0.2.0"));
        }
    }

    #[test]
    fn a_daemon_whose_environment_names_its_service_or_a_relative_state_is_not_replaceable() {
        // A live pid whose parent is neither pid 1 nor a service manager.
        let pid = std::process::id();
        let ppid = crate::platform::proc::parent_pid_of(pid).unwrap();
        let daemon = |vars: &[(&str, &str)]| RunningDaemon {
            pid,
            env: vars.iter().map(|(n, v)| (n.into(), v.into())).collect(),
        };
        let home = ("HOME", "/home/u");
        let app = ("XPC_SERVICE_NAME", "application.ai.devopstoolkit.deck.1.2");
        assert!(daemon(&[home, app]).is_replaceable());
        assert!(
            !daemon(&[
                home,
                ("INVOCATION_ID", "x"),
                ("SYSTEMD_EXEC_PID", &pid.to_string())
            ])
            .is_replaceable()
        );
        let supervisor = crate::daemon_restart::SUPERVISOR_PID_ENV;
        assert!(!daemon(&[home, (supervisor, &ppid.to_string())]).is_replaceable());
        assert!(!daemon(&[home, ("DOT_AGENT_DECK_STATE_DIR", "state")]).is_replaceable());
        assert_eq!(
            daemon(&[home, ("XDG_STATE_HOME", "/data")]).state_dir(),
            Path::new("/data/dot-agent-deck")
        );
        assert_eq!(
            daemon(&[home]).state_dir(),
            Path::new("/home/u/.local/state/dot-agent-deck")
        );
    }

    /// A daemon that answers as released 0.52.4 does when it was started from
    /// the desktop app's bundled build and the upgrade went to Homebrew (issue
    /// #3150): the JSON is what that release writes, spelled out rather than
    /// built from this build's types. It leaves its endpoint once it accepted.
    /// With `held_clock`, each restart answer and the leaving take one second
    /// less than this client waits for them. It is what keeps the test's clock
    /// still, and is dropped once the daemon has left.
    /// Returns what it was asked.
    async fn bundled_0_52_4_daemon(
        listener: crate::platform::ipc::IpcListener,
        path: std::path::PathBuf,
        busy: bool,
        held_clock: Option<std::sync::mpsc::Sender<()>>,
    ) -> Vec<serde_json::Value> {
        use crate::daemon_protocol::{KIND_REQ, KIND_RESP, read_frame, write_frame};
        let almost = |limit: Duration| tokio::time::advance(limit - Duration::from_secs(1));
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
                if held_clock.is_some() {
                    almost(crate::daemon_client::RESTART_REQUEST_TIMEOUT).await;
                }
            }
            write_frame(&mut stream, KIND_RESP, reply.to_string().as_bytes())
                .await
                .expect("write reply");
            if leaves {
                if held_clock.is_some() {
                    // The client is waiting for the endpoint once it probes.
                    drop((stream, listener.accept().await.expect("accept")));
                    almost(RELEASE_TIMEOUT).await;
                }
                drop(listener);
                let _ = std::fs::remove_file(&path);
                return asked;
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_running_0_52_4_started_from_the_app_bundle_is_replaced_by_this_build() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.sock");
        let listener = crate::daemon_protocol::bind_attach_listener(&path).expect("bind");
        let daemon = tokio::spawn(bundled_0_52_4_daemon(listener, path.clone(), true, None));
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
                std::future::ready(Some(|| {
                    assert!(!path.exists(), "started beside the daemon it replaces");
                    spawned.set(spawned.get() + 1);
                    Ok(())
                })),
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_build_that_cannot_start_after_the_daemon_left_is_not_reported_as_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.sock");
        let listener = crate::daemon_protocol::bind_attach_listener(&path).expect("bind");
        let daemon = tokio::spawn(bundled_0_52_4_daemon(listener, path.clone(), false, None));
        let answer = restart_installed(
            &DaemonClient::new(path),
            RestartDaemonRequest {
                confirm: None,
                expected_version: Some(crate::daemon_upgrade::CLIENT_VERSION.into()),
                successor: RestartSuccessor::Installed,
            },
            std::future::ready(Some(|| Err(std::io::Error::other("no such build")))),
        )
        .await;
        daemon.await.unwrap();
        match answer {
            Err(ClientError::Unanswered(why)) => assert!(why.contains("no such build"), "{why}"),
            other => panic!("the daemon is gone and nothing replaced it: {other:?}"),
        }
    }

    /// Issue #3164: every step stays within its own limit, and the ssh command
    /// that runs them must not be ended before the last one.
    #[tokio::test(start_paused = true)]
    async fn a_takeover_from_a_slow_daemon_fits_the_limit_of_the_ssh_command() {
        // A paused clock jumps to the next timer whenever the runtime is idle,
        // and waiting for a socket is idle. It does not while a blocking task
        // runs, so only the steps below move it until the daemon has left.
        let (hold_clock, held) = std::sync::mpsc::channel::<()>();
        tokio::task::spawn_blocking(move || held.recv());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.sock");
        let listener = crate::daemon_protocol::bind_attach_listener(&path).expect("bind");
        let daemon = tokio::spawn(bundled_0_52_4_daemon(
            listener,
            path.clone(),
            false,
            Some(hold_clock),
        ));
        let started = tokio::time::Instant::now();
        let replaced_after = std::cell::Cell::new(None);
        let answer = restart_installed(
            &DaemonClient::new(path),
            RestartDaemonRequest {
                confirm: None,
                expected_version: Some(crate::daemon_upgrade::CLIENT_VERSION.into()),
                successor: RestartSuccessor::Installed,
            },
            async {
                // The look at the running daemon, as `RunningDaemon::at` bounds it.
                tokio::time::advance(RELEASE_PROBE_TIMEOUT).await;
                Some(|| {
                    replaced_after.set(Some(started.elapsed()));
                    Ok(())
                })
            },
        )
        .await;
        assert!(
            matches!(
                answer,
                Ok(GatedQuery::Answered(RestartDaemonReply::Accepted { .. }))
            ),
            "{answer:?}"
        );
        assert_eq!(daemon.await.unwrap().len(), 2);
        let took = replaced_after.get().expect("the daemon was replaced");
        // The probe's limit is the allowance for ssh and the binary to start.
        let allowed = crate::remote_daemon::REMOTE_RESTART_DEADLINE
            - crate::remote_daemon::REMOTE_PROBE_DEADLINE;
        assert!(
            took + LAUNCH_ALLOWANCE <= allowed,
            "the replacement is started after {took:?}, and ssh is ended after {allowed:?}"
        );
    }
}
