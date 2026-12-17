//! PRD #164 D5-a — `dot-agent-deck daemon supervise`: what the Windows Task
//! Scheduler logon task that `daemon install` registers runs.
//!
//! systemd and launchd give the service two things Task Scheduler does not:
//!
//! - **An environment.** A unit's `Environment=` lines and a plist's
//!   `EnvironmentVariables` carry the idle-shutdown switch and the installing
//!   shell's endpoint overrides ([`crate::daemon_service::carried_env`]). A
//!   Task Scheduler `Exec` action has a command, arguments and a working
//!   directory, and nothing else. So the task passes each variable as
//!   `--env NAME=VALUE`, and this command sets them on the daemon it starts.
//! - **Restart on failure.** Task Scheduler's own `RestartOnFailure` restarts
//!   a task that could not be started, not one whose process exited with an
//!   error, so a crash and the upgrade hand-off
//!   ([`crate::daemon_restart::SUPERVISED_RESTART_EXIT`]) would leave the
//!   daemon down. This command starts `daemon serve` again after any exit but
//!   a requested stop, [`RESTART_DELAY`] later: `Restart=on-failure` and
//!   `RestartSec=2`. A clean exit (`daemon stop`, the TUI's **Stop**) ends it,
//!   and so does the exit code `daemon stop --force` leaves when it had to
//!   terminate the daemon ([`crate::platform::proc::REQUESTED_STOP_EXIT`]);
//!   the daemon then stays stopped until the next logon or a manual run of
//!   the task.
//!
//! The daemon it starts names it in
//! [`crate::daemon_restart::SUPERVISOR_PID_ENV`], which is how that daemon
//! knows to leave an accepted restart to this command instead of starting its
//! own successor. Its output, and a line for each restart, go to
//! `daemon.log` in the state directory, where a daemon the deck starts on
//! demand writes too.
//!
//! The decisions are pure ([`after_exit`], [`after_spawn_error`],
//! [`parse_env_assignment`], [`log_path`]) so they are tested on every host;
//! [`run`] is the loop around them.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long after an exit `daemon serve` is started again: systemd's
/// `RestartSec=2` in the generated unit.
pub const RESTART_DELAY: Duration = Duration::from_secs(2);

/// How many times in a row `daemon serve` may fail to start at all before
/// this command gives up: a binary that is gone (uninstalled, or moved) would
/// otherwise be retried every [`RESTART_DELAY`] until the next logoff.
pub const MAX_CONSECUTIVE_SPAWN_ERRORS: u32 = 5;

/// What to do once `daemon serve` has ended, or could not be started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterExit {
    /// End this command with this exit code.
    Stop(i32),
    /// Start `daemon serve` again after this long.
    Restart(Duration),
}

/// What follows an exit with `code` (`None`: no code, as for a process a Unix
/// signal ended). A stop somebody asked for ends supervision: a clean exit, or
/// [`crate::platform::proc::REQUESTED_STOP_EXIT`] from a forced stop that had
/// to terminate the daemon. Everything else,
/// [`crate::daemon_restart::SUPERVISED_RESTART_EXIT`] included, restarts.
pub fn after_exit(code: Option<i32>) -> AfterExit {
    match code {
        Some(0 | crate::platform::proc::REQUESTED_STOP_EXIT) => AfterExit::Stop(0),
        _ => AfterExit::Restart(RESTART_DELAY),
    }
}

/// What follows the `consecutive`-th failure in a row to start the binary.
pub fn after_spawn_error(consecutive: u32) -> AfterExit {
    if consecutive >= MAX_CONSECUTIVE_SPAWN_ERRORS {
        AfterExit::Stop(1)
    } else {
        AfterExit::Restart(RESTART_DELAY)
    }
}

/// One `--env` value, `NAME=VALUE`, split at its first `=`. The value may be
/// empty or contain `=`; the name may not be empty.
pub fn parse_env_assignment(arg: &str) -> Result<(String, String), String> {
    match arg.split_once('=') {
        Some((name, value)) if !name.is_empty() => Ok((name.to_string(), value.to_string())),
        _ => Err(format!("`--env {arg}` is not NAME=VALUE")),
    }
}

/// Where the daemon's output goes: `daemon.log` in the state directory the
/// daemon will use, which is `DOT_AGENT_DECK_STATE_DIR` when the task carries
/// it and `default_state_dir` otherwise.
pub fn log_path(env: &[(String, String)], default_state_dir: &Path) -> PathBuf {
    env.iter()
        .rev()
        .find(|(name, value)| name == "DOT_AGENT_DECK_STATE_DIR" && !value.is_empty())
        .map(|(_, value)| PathBuf::from(value))
        .unwrap_or_else(|| default_state_dir.to_path_buf())
        .join("daemon.log")
}

/// Leave the console Task Scheduler gave this process, so no window stays
/// open on the user's desktop for as long as the daemon runs. Its children
/// are started without one ([`spawn_serve`]).
fn detach_from_console() {
    // SAFETY: `FreeConsole` takes no arguments; failing (no console attached)
    // is harmless and is ignored.
    #[cfg(windows)]
    let _ = unsafe { windows_sys::Win32::System::Console::FreeConsole() };
}

fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(dir) = path.parent() {
        crate::platform::fsperm::ensure_owner_only_dir(dir)?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

/// Start `exe daemon serve` with `env` and this process named as its
/// supervisor, its output appended to `log`.
fn spawn_serve(
    exe: &Path,
    env: &[(String, String)],
    log: &Path,
) -> std::io::Result<std::process::Child> {
    let stdout = open_log(log)?;
    let stderr = stdout.try_clone()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("daemon")
        .arg("serve")
        .envs(env.iter().map(|(k, v)| (k, v)))
        .env(
            crate::daemon_restart::SUPERVISOR_PID_ENV,
            std::process::id().to_string(),
        )
        .stdin(std::process::Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};
        // As a daemon the deck starts on demand is (`platform::detach`): no
        // console, and its own process group.
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn()
}

/// Append one line about the supervision itself to the log, best effort.
fn note(log: &Path, line: &str) {
    if let Ok(mut file) = open_log(log) {
        let _ = writeln!(file, "daemon supervise: {line}");
    }
}

/// `dot-agent-deck daemon supervise`. Returns the process's exit code.
pub fn run(env: &[(String, String)]) -> i32 {
    detach_from_console();
    let log = log_path(env, &crate::platform::paths::state_dir());
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            note(&log, &format!("cannot find its own executable: {e}"));
            return 1;
        }
    };
    let mut spawn_errors = 0;
    loop {
        let next = match spawn_serve(&exe, env, &log) {
            Ok(mut child) => {
                spawn_errors = 0;
                match child.wait() {
                    Ok(status) => {
                        let next = after_exit(status.code());
                        if let AfterExit::Restart(delay) = next {
                            note(
                                &log,
                                &format!(
                                    "daemon serve exited ({status}); starting it again in {}s",
                                    delay.as_secs()
                                ),
                            );
                        }
                        next
                    }
                    Err(e) => {
                        note(&log, &format!("lost track of daemon serve: {e}"));
                        AfterExit::Stop(1)
                    }
                }
            }
            Err(e) => {
                spawn_errors += 1;
                let next = after_spawn_error(spawn_errors);
                note(
                    &log,
                    &format!(
                        "could not start {} daemon serve: {e}{}",
                        exe.display(),
                        if matches!(next, AfterExit::Stop(_)) {
                            "; giving up"
                        } else {
                            ""
                        }
                    ),
                );
                next
            }
        };
        match next {
            AfterExit::Stop(code) => return code,
            AfterExit::Restart(delay) => std::thread::sleep(delay),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_requested_stop_ends_supervision() {
        assert_eq!(after_exit(Some(0)), AfterExit::Stop(0));
        assert_eq!(
            after_exit(Some(crate::platform::proc::REQUESTED_STOP_EXIT)),
            AfterExit::Stop(0),
            "`daemon stop --force` that had to terminate the daemon is still a stop"
        );
        let restart = AfterExit::Restart(Duration::from_secs(2));
        assert_eq!(after_exit(Some(1)), restart);
        assert_eq!(
            after_exit(Some(i32::from(
                crate::daemon_restart::SUPERVISED_RESTART_EXIT
            ))),
            restart,
            "the upgrade hand-off must be answered with a restart"
        );
        assert_eq!(after_exit(None), restart);
    }

    #[test]
    fn a_binary_that_cannot_start_is_retried_then_given_up() {
        for n in 1..MAX_CONSECUTIVE_SPAWN_ERRORS {
            assert_eq!(after_spawn_error(n), AfterExit::Restart(RESTART_DELAY));
        }
        assert_eq!(
            after_spawn_error(MAX_CONSECUTIVE_SPAWN_ERRORS),
            AfterExit::Stop(1)
        );
    }

    #[test]
    fn env_assignments_split_at_the_first_equals() {
        assert_eq!(
            parse_env_assignment("A=b=c").unwrap(),
            ("A".to_string(), "b=c".to_string())
        );
        assert_eq!(
            parse_env_assignment("A=").unwrap(),
            ("A".to_string(), String::new())
        );
        assert!(parse_env_assignment("=x").is_err());
        assert!(parse_env_assignment("novalue").is_err());
    }

    #[test]
    fn the_log_follows_a_carried_state_dir() {
        let default = Path::new("default-state");
        assert_eq!(log_path(&[], default), default.join("daemon.log"));
        let env = vec![(
            "DOT_AGENT_DECK_STATE_DIR".to_string(),
            "carried-state".to_string(),
        )];
        assert_eq!(
            log_path(&env, default),
            Path::new("carried-state").join("daemon.log")
        );
        let empty = vec![("DOT_AGENT_DECK_STATE_DIR".to_string(), String::new())];
        assert_eq!(log_path(&empty, default), default.join("daemon.log"));
    }
}
