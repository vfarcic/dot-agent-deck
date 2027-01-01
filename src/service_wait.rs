//! Issue #2861: leave the sockets to the deck's systemd service while systemd
//! is still stopping or starting it.
//!
//! An upgrade hands a supervised daemon back to its service: the daemon exits
//! and systemd starts the installed build. Before it does, systemd stops what
//! is left in the unit's cgroup, and one process that ignores SIGTERM holds
//! that for the unit's whole `TimeoutStopSec` (90 s unless the unit says
//! otherwise). Nothing answers at the sockets meanwhile, so a client that
//! starts a daemon takes them, and the service then finds them taken.
//!
//! `daemon serve` is where that is prevented ([`leave_to_service`]), because
//! every client's start runs it on the daemon's own host: the TUI's lazy
//! spawn, the desktop app's, and **Start daemon** on a remote deck, whose
//! client may be older than the deck it starts. Local clients also use
//! [`ServiceWait`] to keep waiting for as long as that start does, rather than
//! report a failure while the service is on its way.
//!
//! Both are bounded ([`Bounds`]): a service that stays stuck, or fails over
//! and over, does not leave the user without a daemon.
//!
//! macOS needs none of this. launchd has no cgroup to empty: when a job's
//! process exits it starts the job again without waiting for what that
//! process left behind.

use std::path::Path;
use std::time::{Duration, Instant};

/// What systemd is doing with the deck's service, as far as a start beside it
/// is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// systemd is stopping it, and may start it again afterwards.
    Stopping,
    /// systemd is about to start it, or has: its daemon runs a login shell and
    /// installs hooks before it listens.
    Starting,
    /// It is stopped, failed, not installed, or serves other sockets.
    Settled,
    /// systemd had not answered in time, so this says nothing about the
    /// service. It is not [`Phase::Settled`]: on a starved machine that
    /// started a daemon beside a service systemd was still stopping.
    Unanswered,
}

/// How long a start waits for the service before it goes ahead anyway.
#[derive(Debug, Clone, Copy)]
pub struct Bounds {
    /// In all.
    pub total: Duration,
    /// Since the service was first seen starting. A service that fails at once
    /// is "starting" again every `RestartSec`, so this is what ends the wait
    /// for one that never comes up.
    pub starting: Duration,
    /// While systemd has never said what the service is doing. [`ServiceWait`]
    /// counts it from the first question that came back unanswered, and
    /// [`leave_to_service`] from the start of its wait, so that the time of
    /// that question counts too. This is what lets a daemon start on a machine
    /// whose systemd never answers.
    pub unanswered: Duration,
}

/// `total` covers systemd's default 90 s stop, which units installed before
/// `TimeoutStopSec` was written into them have, plus the restart. `starting`
/// covers `RestartSec` and the work a daemon does before it listens.
/// `unanswered` is three or four questions ([`QUESTION_TIMEOUT`]), and with the
/// login shell a daemon then reads it stays within what a client gives a remote
/// deck's start ([`crate::daemon_start::REMOTE_START_WAIT`]).
pub const BOUNDS: Bounds = Bounds {
    total: Duration::from_secs(120),
    starting: crate::daemon_attach::DAEMON_START_POLL_TIMEOUT
        .saturating_add(Duration::from_secs(5)),
    unanswered: Duration::from_secs(10),
};

/// How long one question to systemd may take.
const QUESTION_TIMEOUT: Duration = Duration::from_secs(3);

/// The time [`wait_for_service`] runs on, so that its tests need not wait.
trait Clock {
    fn now(&self) -> Instant;
    fn sleep(&self, time: Duration);
}

struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&self, time: Duration) {
        std::thread::sleep(time);
    }
}

/// One wait for the service, bounded by [`Bounds`].
#[derive(Debug)]
pub struct ServiceWait {
    bounds: Bounds,
    began: Instant,
    starting_since: Option<Instant>,
    unanswered_since: Option<Instant>,
    /// What systemd last said, when that was a reason to wait.
    last: Option<Phase>,
}

impl ServiceWait {
    pub fn new(bounds: Bounds) -> Self {
        Self::new_at(bounds, Instant::now())
    }

    fn new_at(bounds: Bounds, now: Instant) -> Self {
        Self {
            bounds,
            began: now,
            starting_since: None,
            unanswered_since: None,
            last: None,
        }
    }

    /// Whether to go on waiting, given that nothing answers at the sockets and
    /// the service is in `phase`. While systemd does not answer, what it last
    /// said stands, under that phase's own bounds.
    pub fn goes_on(&mut self, phase: Phase) -> bool {
        self.goes_on_at(phase, Instant::now())
    }

    fn goes_on_at(&mut self, phase: Phase, now: Instant) -> bool {
        let phase = match (phase, self.last) {
            (Phase::Unanswered, Some(last)) => last,
            (said, _) => said,
        };
        match phase {
            Phase::Settled => return false,
            Phase::Unanswered => {
                let since = *self.unanswered_since.get_or_insert(now);
                if now.duration_since(since) >= self.bounds.unanswered {
                    return false;
                }
            }
            Phase::Stopping => {}
            Phase::Starting => {
                let since = *self.starting_since.get_or_insert(now);
                if now.duration_since(since) >= self.bounds.starting {
                    return false;
                }
            }
        }
        if phase != Phase::Unanswered {
            self.last = Some(phase);
        }
        now.duration_since(self.began) < self.bounds.total
    }

    /// How much of the wait is left at `now` if systemd says nothing more.
    fn left_at(&self, now: Instant) -> Duration {
        let left = |since: Option<Instant>, bound: Duration| {
            bound.saturating_sub(since.map_or(Duration::ZERO, |since| now.duration_since(since)))
        };
        let phase = match self.last {
            None => left(self.unanswered_since, self.bounds.unanswered),
            Some(Phase::Starting) => left(self.starting_since, self.bounds.starting),
            Some(_) => Duration::MAX,
        };
        phase.min(left(Some(self.began), self.bounds.total))
    }
}

/// Wait while the service is stopping or starting. `true` when its daemon came
/// up meanwhile, so there is nothing left to start; `false` when the caller
/// should start a daemon. A daemon that already answers before the wait begins
/// is the caller's conflict to report, not a service to wait for.
///
/// `phase` is told how long its question may take. Questions and pauses both
/// end with the wait, so a systemd that does not answer cannot stretch it.
fn wait_for_service(
    bounds: Bounds,
    poll: Duration,
    clock: &impl Clock,
    mut phase: impl FnMut(Duration) -> Phase,
    mut serving: impl FnMut() -> bool,
) -> bool {
    if serving() {
        return false;
    }
    let began = clock.now();
    let mut wait = ServiceWait::new_at(bounds, began);
    wait.unanswered_since = Some(began);
    let mut told = false;
    loop {
        let left = wait.left_at(clock.now());
        if left.is_zero() {
            break;
        }
        let said = phase(left.min(QUESTION_TIMEOUT));
        if !wait.goes_on_at(said, clock.now()) {
            break;
        }
        if !told {
            told = true;
            tracing::info!(
                unit = crate::daemon_service::SYSTEMD_UNIT,
                "systemd is still stopping or starting the deck's service, or has not answered; \
                 waiting for its daemon instead of starting one beside it (issue #2861)"
            );
        }
        clock.sleep(poll.min(wait.left_at(clock.now())));
        if serving() {
            return true;
        }
    }
    if told {
        tracing::warn!(
            unit = crate::daemon_service::SYSTEMD_UNIT,
            waited_secs = clock.now().duration_since(began).as_secs(),
            "the deck's service did not bring its daemon up; starting one without it"
        );
    }
    false
}

/// For `daemon serve`, before it does anything else: `true` when the service's
/// daemon took the sockets while this start waited for it, so this process
/// must exit. Never waits in a daemon a service manager started.
pub fn leave_to_service() -> bool {
    if !cfg!(target_os = "linux") || under_service_manager() {
        return false;
    }
    let socket = crate::platform::paths::socket_path();
    wait_for_service(
        BOUNDS,
        Duration::from_millis(250),
        &SystemClock,
        |within| phase_within(&socket, within),
        || listening(&socket),
    )
}

/// Whether a service manager started this process, so that a failure exit is
/// answered with another start.
pub fn under_service_manager() -> bool {
    use crate::daemon_restart::{SupervisionFacts, Supervisor, detect_supervisor};
    detect_supervisor(&SupervisionFacts::capture()) != Supervisor::None
}

/// The service's [`Phase`], for a deck whose hook or attach socket is
/// `socket`. [`Phase::Settled`] when the service's daemon listens elsewhere,
/// and when systemd cannot be asked: a start must not depend on it.
/// [`Phase::Unanswered`] when it was asked and had not answered after
/// [`QUESTION_TIMEOUT`], which is how long this waits for it.
pub fn phase_at(socket: &Path) -> Phase {
    phase_within(socket, QUESTION_TIMEOUT)
}

/// [`phase_at`], with `within` for the answer.
fn phase_within(socket: &Path, within: Duration) -> Phase {
    #[cfg(target_os = "linux")]
    {
        use crate::run_cgroup::{Manager, ShowError, systemctl_show};
        match systemctl_show(
            Manager::User,
            crate::daemon_service::SYSTEMD_UNIT,
            &["ActiveState", "Environment", "EnvironmentFiles"],
            within,
        ) {
            Ok(shown) => phase_from(&shown, socket, crate::platform::paths::current_uid()),
            Err(ShowError::TimedOut) => Phase::Unanswered,
            Err(ShowError::Failed(_)) => Phase::Settled,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (socket, within);
        Phase::Settled
    }
}

/// [`phase_at`] from what `systemctl show` prints for those properties.
#[cfg(target_os = "linux")]
fn phase_from(shown: &str, socket: &Path, uid: u32) -> Phase {
    let property = |name: &str| {
        shown
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
            .unwrap_or_default()
    };
    let mut environment = shlex::split(property("Environment")).unwrap_or_default();
    // `EnvironmentFiles=<path> (ignore_errors=<yes|no>)`, one line per file. A
    // later setting wins, and a file wins over `Environment=`.
    for file in shown
        .lines()
        .filter_map(|line| line.strip_prefix("EnvironmentFiles="))
    {
        let path = file
            .rsplit_once(" (ignore_errors=")
            .map_or(file, |(path, _)| path);
        let text = std::fs::read_to_string(path).unwrap_or_default();
        environment.extend(
            text.lines()
                .filter_map(|line| Some(shlex::split(line)?.join(" "))),
        );
    }
    // systemd gives a user service this runtime directory whatever the shell
    // that installed it had, so `daemon install` does not carry it.
    let serves = [
        ("DOT_AGENT_DECK_SOCKET=", "dot-agent-deck.sock"),
        (
            "DOT_AGENT_DECK_ATTACH_SOCKET=",
            "dot-agent-deck-attach.sock",
        ),
    ]
    .iter()
    .any(|(variable, default)| {
        let set = environment
            .iter()
            .rev()
            .find_map(|e| e.strip_prefix(variable));
        match set {
            Some(path) => Path::new(path) == socket,
            None => Path::new(&format!("/run/user/{uid}/{default}")) == socket,
        }
    });
    if !serves {
        return Phase::Settled;
    }
    match property("ActiveState") {
        "deactivating" => Phase::Stopping,
        "activating" | "active" | "reloading" => Phase::Starting,
        _ => Phase::Settled,
    }
}

#[cfg(unix)]
fn listening(socket: &Path) -> bool {
    std::os::unix::net::UnixStream::connect(socket).is_ok()
}

#[cfg(not(unix))]
fn listening(_socket: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const POLL: Duration = Duration::from_millis(1);

    /// A clock that moves only when something waits on it.
    struct TestClock(Cell<Instant>);

    impl Clock for TestClock {
        fn now(&self) -> Instant {
            self.0.get()
        }

        fn sleep(&self, time: Duration) {
            self.0.set(self.0.get() + time);
        }
    }

    fn bounds(total: u64, starting: u64) -> Bounds {
        Bounds {
            total: Duration::from_millis(total),
            starting: Duration::from_millis(starting),
            unanswered: Duration::from_millis(30),
        }
    }

    /// Issue #2861: the sockets are left to a service systemd is stopping, for
    /// as long as it takes, and its daemon is the one that ends the wait.
    #[test]
    fn a_start_waits_for_a_slow_stop_and_leaves_the_sockets_to_the_service() {
        let asked = Cell::new(0);
        let came_up = wait_for_service(
            bounds(60_000, 60_000),
            POLL,
            &SystemClock,
            |_| {
                asked.set(asked.get() + 1);
                if asked.get() < 20 {
                    Phase::Stopping
                } else {
                    Phase::Starting
                }
            },
            || asked.get() >= 25,
        );
        assert!(came_up);
        assert_eq!(asked.get(), 25);
    }

    /// The bounded way out: a stop that never ends, and a service that fails
    /// and is started again for ever, each end the wait with a start.
    #[test]
    fn a_stuck_or_failing_service_does_not_leave_the_user_without_a_daemon() {
        for (phase, bounds) in [
            (Phase::Stopping, bounds(30, 60_000)),
            (Phase::Starting, bounds(60_000, 30)),
        ] {
            let began = Instant::now();
            assert!(!wait_for_service(
                bounds,
                POLL,
                &SystemClock,
                |_| phase,
                || false
            ));
            let waited = began.elapsed();
            assert!(waited >= Duration::from_millis(30), "{phase:?}: {waited:?}");
            assert!(waited < Duration::from_secs(30), "{phase:?}: {waited:?}");
        }
    }

    /// A systemd that answers late, as on a starved machine, has not said that
    /// the service is gone: the wait goes on under what it said before, past
    /// the bound for one that never answered, and ends with the service's
    /// daemon.
    #[test]
    fn a_late_systemd_does_not_end_the_wait_for_a_stopping_service() {
        let asked = Cell::new(0);
        let came_up = wait_for_service(
            bounds(60_000, 60_000),
            Duration::from_millis(5),
            &SystemClock,
            |_| {
                asked.set(asked.get() + 1);
                match asked.get() {
                    1 => Phase::Stopping,
                    _ => Phase::Unanswered,
                }
            },
            || asked.get() >= 20,
        );
        assert!(came_up, "gave up after {} questions", asked.get());
    }

    /// One late answer at the start does not end the wait either, and a
    /// systemd that never answers does not leave the user without a daemon.
    #[test]
    fn a_systemd_that_has_not_answered_yet_is_asked_again_for_a_while() {
        let asked = Cell::new(0);
        assert!(wait_for_service(
            Bounds {
                unanswered: Duration::from_secs(60),
                ..bounds(60_000, 60_000)
            },
            POLL,
            &SystemClock,
            |_| {
                asked.set(asked.get() + 1);
                match asked.get() {
                    1 => Phase::Unanswered,
                    _ => Phase::Stopping,
                }
            },
            || asked.get() >= 5,
        ));

        let began = Instant::now();
        assert!(!wait_for_service(
            bounds(60_000, 60_000),
            POLL,
            &SystemClock,
            |_| Phase::Unanswered,
            || false
        ));
        let waited = began.elapsed();
        assert!(waited >= Duration::from_millis(30), "{waited:?}");
        assert!(waited < Duration::from_secs(30), "{waited:?}");
    }

    /// The time systemd takes not to answer counts too, however long the
    /// questions take. A first answer that names a phase comes at once here, so
    /// each bound is the whole wait; a slow one would start the bound for a
    /// starting service later.
    #[test]
    fn a_question_that_is_not_answered_does_not_stretch_the_wait() {
        for (said, bound) in [
            (None, BOUNDS.unanswered),
            (Some(Phase::Starting), BOUNDS.starting),
            (Some(Phase::Stopping), BOUNDS.total),
        ] {
            let clock = TestClock(Cell::new(Instant::now()));
            let began = clock.now();
            let mut asked = Vec::new();
            assert!(!wait_for_service(
                BOUNDS,
                Duration::from_millis(250),
                &clock,
                |within| {
                    asked.push(within);
                    match said {
                        Some(said) if asked.len() == 1 => said,
                        _ => {
                            clock.sleep(within);
                            Phase::Unanswered
                        }
                    }
                },
                || false,
            ));
            assert_eq!(
                clock.now().duration_since(began),
                bound,
                "{said:?}: {asked:?}"
            );
            assert_eq!(asked[0], QUESTION_TIMEOUT, "{said:?}");
            assert!(asked.len() > 3, "{said:?}: {asked:?}");
            assert!(
                asked
                    .iter()
                    .all(|within| !within.is_zero() && *within <= QUESTION_TIMEOUT),
                "{said:?}: {asked:?}"
            );
        }
    }

    /// The bound for a systemd that has not answered runs inside the one for
    /// the whole wait, and does not extend it.
    #[test]
    fn an_unanswered_question_does_not_outlast_the_whole_wait() {
        let mut over = ServiceWait::new(Bounds {
            unanswered: Duration::from_secs(60),
            ..bounds(0, 60_000)
        });
        assert!(!over.goes_on(Phase::Unanswered));
    }

    #[test]
    fn nothing_waits_for_a_settled_service_or_beside_a_daemon_that_already_answers() {
        let wait = |phase, serving| {
            wait_for_service(
                bounds(60_000, 60_000),
                POLL,
                &SystemClock,
                |_| phase,
                || serving,
            )
        };
        assert!(!wait(Phase::Settled, false));
        assert!(!wait(Phase::Starting, true), "a conflict is still reported");
    }

    /// The bounds cover the stop of a unit installed before `TimeoutStopSec`
    /// was written into it, and the work a started daemon does before it
    /// listens. A daemon that waited for a systemd that never answers still
    /// comes up within a client's wait for a remote deck's start.
    #[test]
    fn the_bounds_cover_systemds_default_stop_and_a_daemons_start() {
        let restart = Duration::from_secs(2);
        assert!(
            BOUNDS.total
                > Duration::from_secs(90)
                    + restart
                    + crate::daemon_attach::DAEMON_START_POLL_TIMEOUT
        );
        assert!(BOUNDS.starting > restart + crate::daemon_attach::DAEMON_START_POLL_TIMEOUT);
        assert!(
            BOUNDS.unanswered + crate::login_shell::CAPTURE_TIMEOUT
                < crate::daemon_start::REMOTE_START_WAIT
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_phase_is_read_from_systemctl_show() {
        let default = Path::new("/run/user/1000/dot-agent-deck.sock");
        let shown = |state: &str| {
            format!("ActiveState={state}\nEnvironment=DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0\n")
        };
        for (state, phase) in [
            ("deactivating", Phase::Stopping),
            ("activating", Phase::Starting),
            ("active", Phase::Starting),
            ("inactive", Phase::Settled),
            ("failed", Phase::Settled),
            ("", Phase::Settled),
        ] {
            assert_eq!(phase_from(&shown(state), default, 1000), phase, "{state}");
        }
        assert_eq!(phase_from("", default, 1000), Phase::Settled);
        assert_eq!(
            phase_from(
                &shown("deactivating"),
                Path::new("/run/user/1000/dot-agent-deck-attach.sock"),
                1000
            ),
            Phase::Stopping
        );
    }

    /// Another deck on the machine — a sandbox, a second socket — is not held
    /// up by this user's service.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_service_at_other_sockets_is_not_waited_for() {
        let shown = "ActiveState=deactivating\nEnvironment=A=b \"DOT_AGENT_DECK_SOCKET=/s/my deck.sock\" DOT_AGENT_DECK_ATTACH_SOCKET=/s/attach.sock\n";
        let phase = |socket: &str| phase_from(shown, Path::new(socket), 1000);
        assert_eq!(phase("/s/my deck.sock"), Phase::Stopping);
        assert_eq!(phase("/s/attach.sock"), Phase::Stopping);
        assert_eq!(phase("/run/user/1000/dot-agent-deck.sock"), Phase::Settled);
        assert_eq!(phase("/tmp/other.sock"), Phase::Settled);
    }

    /// The docs suggest an `EnvironmentFile=` for the service's variables, and
    /// it can move the sockets too.
    #[cfg(target_os = "linux")]
    #[test]
    fn sockets_set_in_an_environment_file_are_the_services() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("daemon.env");
        std::fs::write(
            &file,
            "# deck\nKEY=a b\nDOT_AGENT_DECK_SOCKET=\"/f/my deck.sock\"\n",
        )
        .expect("write the file");
        let shown = format!(
            "ActiveState=deactivating\nEnvironment=DOT_AGENT_DECK_SOCKET=/s/deck.sock\n\
             EnvironmentFiles=/missing (ignore_errors=yes)\n\
             EnvironmentFiles={} (ignore_errors=no)\n",
            file.display()
        );
        let phase = |socket: &str| phase_from(&shown, Path::new(socket), 1000);
        assert_eq!(phase("/f/my deck.sock"), Phase::Stopping);
        assert_eq!(phase("/s/deck.sock"), Phase::Settled);
    }
}
