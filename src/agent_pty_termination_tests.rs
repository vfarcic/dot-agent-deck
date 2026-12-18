//! PRD #1666 part 3, round 5-wake (plan rev 2 §6): what the deck captures as
//! a generation's termination, through the real reader (`pump_reader`) and
//! capture (`capture_termination`): read faults, the wrapper's report of the
//! command it ran against the wrapper's own status, and removal.

use std::io::{self, Read};
use std::sync::Arc;
use std::time::Duration;

use spec::spec;

use super::*;
use crate::inbox_display::{PaneTermination, TerminationSource};

/// A reader that answers each `read` with the next scripted step, then EOF.
struct Scripted(std::collections::VecDeque<io::Result<Vec<u8>>>);

impl Read for Scripted {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.pop_front() {
            None => Ok(0),
            Some(Err(error)) => Err(error),
            Some(Ok(bytes)) => {
                buf[..bytes.len()].copy_from_slice(&bytes);
                Ok(bytes.len())
            }
        }
    }
}

fn spawn_on(registry: &Arc<AgentPtyRegistry>, pane: &str, command: &str) -> String {
    registry
        .spawn_agent(SpawnOptions {
            command: Some(command),
            env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane.to_string())],
            ..SpawnOptions::default()
        })
        .expect("spawn")
}

/// What `agent_id`'s reader captured, once it has.
fn captured(registry: &AgentPtyRegistry, agent_id: &str) -> Termination {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(termination) = registry.terminations.lock().unwrap().get(agent_id) {
            return termination.clone();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{agent_id}'s reader captured no termination"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Hold `agent` before its bounded termination observation starts.
fn hold_capture(
    registry: &AgentPtyRegistry,
    agent: &str,
) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
    let (reached_tx, reached) = std::sync::mpsc::channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    registry
        .termination_holds
        .lock()
        .unwrap()
        .insert(agent.to_string(), (reached_tx, release_rx));
    (reached, release)
}

/// Run the real reader over `steps` for a generation the registry holds
/// with its child still running, and return the bytes it published and what
/// it captured.
fn pump(steps: Vec<io::Result<Vec<u8>>>) -> (Vec<u8>, Termination) {
    let registry = Arc::new(AgentPtyRegistry::new());
    let pane = "termination-reader-pane";
    let agent = spawn_on(&registry, pane, "sleep 30");
    let bus = Arc::new(AgentBus::new());
    pump_reader(
        Box::new(Scripted(steps.into())),
        Arc::clone(&bus),
        Arc::new(AtomicBool::new(false)),
        Arc::default(),
        Arc::new(Notify::new()),
        Arc::downgrade(&registry),
        agent.clone(),
        Some(pane.to_string()),
        None,
        // A scripted reader has no master to poll: the plain loop.
        #[cfg(target_os = "linux")]
        None,
        #[cfg(feature = "e2e")]
        None,
    );
    let termination = captured(&registry, &agent);
    registry.shutdown_all();
    (bus.snapshot(), termination)
}

/// Scenario: The pane's reader fails with an I/O error while the command the deck started is still running. The capture must say the connection ended, naming the read error, rather than that the command exited.
#[spec("inbox/status/032")]
#[test]
fn status_032_an_injected_read_error_ends_the_connection() {
    let (bytes, termination) = pump(vec![
        Ok(b"before the fault".to_vec()),
        Err(io::Error::from(io::ErrorKind::BrokenPipe)),
        Ok(b"never read".to_vec()),
    ]);
    assert!(String::from_utf8_lossy(&bytes).contains("before the fault"));
    assert!(!String::from_utf8_lossy(&bytes).contains("never read"));
    assert_eq!(
        termination,
        Termination::ConnectionEnded {
            read_end: ReadEnd::Error(io::ErrorKind::BrokenPipe)
        }
    );
    assert_eq!(
        termination.wire(),
        PaneTermination::ConnectionEnded {
            read_end: "broken_pipe".to_string()
        }
    );
}

/// Scenario: The pane's reader is interrupted by a signal and then reads more output before its end. The interruption must be retried, so the later output is published and the capture names the end of the stream, not the interruption.
#[spec("inbox/status/032")]
#[test]
fn status_032_an_interrupted_read_is_retried() {
    let (bytes, termination) = pump(vec![
        Err(io::Error::from(io::ErrorKind::Interrupted)),
        Ok(b"after the interrupt".to_vec()),
    ]);
    assert!(
        String::from_utf8_lossy(&bytes).contains("after the interrupt"),
        "the read after the interrupt was published"
    );
    assert_eq!(
        termination,
        Termination::ConnectionEnded {
            read_end: ReadEnd::Eof
        }
    );
}

/// A generation whose child the deck treats as its wrapper and which exits
/// with code 3, with `report` (if any) recorded as the wrapper's account of
/// the command it ran, before the child exits.
fn wrapped_exit(report: Option<&str>) -> Termination {
    let registry = Arc::new(AgentPtyRegistry::new());
    let pane = "termination-wrapper-pane";
    let agent = spawn_on(&registry, pane, "sh -c 'sleep 1; exit 3'");
    registry
        .inner
        .lock()
        .agents
        .get_mut(&agent)
        .expect("registered")
        .child_role = ChildRole::Wrapper;
    // Another pane's and another generation's reports are not this one's.
    registry.note_wrapper_child_exit("another-pane", &agent, "9");
    registry.note_wrapper_child_exit(pane, "another-agent", "9");
    if let Some(report) = report {
        registry.note_wrapper_child_exit(pane, &agent, report);
        // Only the first report counts.
        registry.note_wrapper_child_exit(pane, &agent, "8");
    }
    let termination = captured(&registry, &agent);
    registry.shutdown_all();
    termination
}

/// Scenario: A wrapper reports that the command it ran exited with code 5, while the wrapper itself exits with code 3. The capture must name the child's code 5 as reported by the wrapper, not the wrapper's own status.
#[spec("inbox/status/032")]
#[test]
fn status_032_the_wrappers_report_wins_over_its_own_status() {
    assert_eq!(
        wrapped_exit(Some("5")),
        Termination::PaneCommandExited {
            code: 5,
            role: ChildRole::Wrapper,
            reported_by: TerminationSource::Wrapper,
        }
    );
}

/// Scenario: A wrapper exits with code 3 without reporting how the command it ran exited, or reporting a signal. The capture must fall back to the wrapper's own status, as the deck observed it.
#[spec("inbox/status/032")]
#[test]
fn status_032_without_a_report_the_wrappers_status_is_the_decks() {
    for report in [None, Some("signal:9")] {
        assert_eq!(
            wrapped_exit(report),
            Termination::PaneCommandExited {
                code: 3,
                role: ChildRole::Wrapper,
                reported_by: TerminationSource::Deck,
            },
            "{report:?}"
        );
    }
}

/// Scenario: One generation is respawned in its pane, with its termination observation held until the successor publishes, even when publication is delayed beyond the capture bound. Another generation is closed and the successor is still running when the deck shuts down; the captures must say replaced, closed, and closed respectively.
#[spec("inbox/status/032")]
#[tokio::test]
async fn status_032_removal_is_replaced_or_closed() {
    let registry = Arc::new(AgentPtyRegistry::new());
    let replaced = spawn_on(&registry, "termination-respawn-pane", "sleep 30");
    let (capture_reached_tx, capture_reached) = std::sync::mpsc::channel();
    let (release_capture, capture_release_rx) = std::sync::mpsc::channel();
    registry
        .termination_holds
        .lock()
        .unwrap()
        .insert(replaced.clone(), (capture_reached_tx, capture_release_rx));
    let (publish_reached, release_publish) = registry.pause_next_publish_for_test();
    let delayed_publication = std::thread::spawn(move || {
        capture_reached
            .recv_timeout(Duration::from_secs(10))
            .expect("the predecessor's reader reached its capture");
        publish_reached
            .recv_timeout(Duration::from_secs(10))
            .expect("the successor reached publication");
        // Expose the original race without relying on a slow host: the
        // predecessor's capture would expire while publication is held.
        std::thread::sleep(TERMINATION_WAIT * 2);
        release_publish.send(()).expect("release publication");
    });
    let successor = registry
        .respawn_agent_for_pane("termination-respawn-pane", "sleep 30")
        .await
        .expect("respawn");
    delayed_publication.join().expect("delayed publication");
    release_capture
        .send(())
        .expect("release the capture after publication");
    assert_ne!(successor, replaced);
    let closed = spawn_on(&registry, "termination-close-pane", "sleep 30");
    registry.close_agent(&closed).expect("close");
    let (replaced, closed) = tokio::task::spawn_blocking({
        let registry = Arc::clone(&registry);
        move || (captured(&registry, &replaced), captured(&registry, &closed))
    })
    .await
    .unwrap();
    assert_eq!(replaced, Termination::Replaced);
    assert_eq!(closed, Termination::Closed);
    registry.shutdown_all();
    let shut_down = tokio::task::spawn_blocking({
        let registry = Arc::clone(&registry);
        move || captured(&registry, &successor)
    })
    .await
    .unwrap();
    assert_eq!(shut_down, Termination::Closed, "the shutdown closed it");
}

/// Scenario: A respawn replaces a pane with a command that exits at once, holding the predecessor's termination observation until the successor publishes even when publication is delayed beyond the capture bound. The removed generation's capture must still say it was replaced, however soon the successor ended.
#[spec("inbox/status/032")]
#[tokio::test]
async fn status_032_a_successor_that_exits_at_once_still_replaced_its_predecessor() {
    let registry = Arc::new(AgentPtyRegistry::new());
    let pane = "termination-brief-successor-pane";
    let replaced = spawn_on(&registry, pane, "sleep 30");
    let (capture_reached, release_capture) = hold_capture(&registry, &replaced);
    let (publish_reached, release_publish) = registry.pause_next_publish_for_test();
    let delayed_publication = std::thread::spawn(move || {
        capture_reached
            .recv_timeout(Duration::from_secs(10))
            .expect("the predecessor's reader reached its capture");
        publish_reached
            .recv_timeout(Duration::from_secs(10))
            .expect("the successor reached publication");
        std::thread::sleep(TERMINATION_WAIT * 2);
        release_publish.send(()).expect("release publication");
    });
    let successor = registry
        .respawn_agent_for_pane(pane, "exit 7")
        .await
        .expect("respawn");
    delayed_publication.join().expect("delayed publication");
    release_capture
        .send(())
        .expect("release the capture after publication");
    let (replaced, successor) = tokio::task::spawn_blocking({
        let registry = Arc::clone(&registry);
        move || {
            (
                captured(&registry, &replaced),
                captured(&registry, &successor),
            )
        }
    })
    .await
    .unwrap();
    assert_eq!(replaced, Termination::Replaced);
    assert!(
        matches!(successor, Termination::PaneCommandExited { code: 7, .. }),
        "{successor:?}"
    );
    registry.shutdown_all();
}

/// A lifted generation is outside registry shutdown's reach. Kill and reap
/// its child when its test scope ends, including on an assertion panic.
///
/// The cleanup is the registry's own force-kill teardown: on Unix a SIGKILL
/// to the process group named by the child's own pid, then a blocking wait.
/// It is best-effort, not a guarantee. Errors are discarded so `Drop` never
/// panics; without a usable pid it falls back to portable-pty's SIGHUP; and
/// the wait does not return for a child the kernel has not yet torn down.
struct LiftedAgent(RunningAgent);

impl std::ops::Deref for LiftedAgent {
    type Target = RunningAgent;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for LiftedAgent {
    fn drop(&mut self) {
        crate::platform::proc::force_kill_child_and_wait(&mut self.0.child, &self.0.process_group);
    }
}

/// Lift `agent` out of the registry as a respawn does before it terminates
/// the old child: its record counted as respawning, under a real
/// [`RespawnTicket`]. The lifted generation is returned with its child still
/// running, so its own reader stays quiet while the test captures for it.
fn lift_for_respawn<'a>(
    registry: &'a AgentPtyRegistry,
    agent: &str,
) -> (RespawnTicket<'a>, LiftedAgent) {
    let mut inner = registry.inner.lock();
    let lifted = LiftedAgent(inner.agents.remove(agent).expect("registered"));
    let record = AgentPtyRegistry::cleanup_record(agent, &lifted);
    lifted.removal.respawning();
    inner.respawning_members.insert(agent.to_string(), record);
    inner.respawns_in_flight += 1;
    drop(inner);
    (
        RespawnTicket {
            registry,
            agent_id: agent.to_string(),
            removal: Arc::clone(&lifted.removal),
        },
        lifted,
    )
}

/// Publish `command` on `pane` as the successor of the respawn holding
/// `ticket`, through the spawn path a respawn takes.
fn publish_successor(
    registry: &Arc<AgentPtyRegistry>,
    ticket: &RespawnTicket<'_>,
    pane: &str,
    command: &str,
) -> String {
    registry
        .spawn_agent_with_dir(
            SpawnOptions {
                command: Some(command),
                env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane.to_string())],
                ..SpawnOptions::default()
            },
            None,
            Admission::Respawn {
                ticket,
                replacement: None,
                host: &None,
            },
        )
        .expect("publish the successor")
}

/// What the removed generation `lifted` captures, while `settle` runs beside
/// the capture on another thread.
fn capture_removed(
    registry: &AgentPtyRegistry,
    agent: &str,
    lifted: &RunningAgent,
    settle: impl FnOnce(),
) -> Termination {
    let removal = Arc::clone(&lifted.removal);
    std::thread::scope(|scope| {
        let capture =
            scope.spawn(|| registry.capture_termination(agent, &removal, false, ReadEnd::Eof));
        settle();
        capture.join().expect("capture")
    })
}

/// What the removed generation `lifted` captures now.
fn capture_now(registry: &AgentPtyRegistry, agent: &str, lifted: &RunningAgent) -> Termination {
    capture_removed(registry, agent, lifted, || {})
}

/// Scenario: A respawn removes a generation and publishes its successor before its held observation starts despite a delay beyond the capture bound, publishes it only after an unheld capture's bound, or fails after capture is called but held or before capture is called. Only the published successor reads as replaced; a replacement still pending at the bound, or one that failed, reads as the pane having ended, in words that say neither replaced nor closed. Lifted children are killed and reaped even if an assertion fails.
#[spec("inbox/status/032")]
#[test]
fn status_032_a_replacement_counts_only_once_its_successor_is_published() {
    let registry = Arc::new(AgentPtyRegistry::new());
    let pane = "termination-pending-pane";
    let ended = |termination: &Termination| {
        assert_eq!(termination.wire(), PaneTermination::Unknown);
        assert_eq!(
            serde_json::to_value(termination.wire()).unwrap(),
            serde_json::json!({ "kind": "unknown" })
        );
        assert_eq!(
            termination.wire().words(),
            crate::inbox_display::TERMINATION_UNKNOWN
        );
    };

    // Published before observation: hold the capture across a slow spawn.
    let first = spawn_on(&registry, pane, "cat");
    let (ticket, lifted) = lift_for_respawn(&registry, &first);
    let (capture_reached, release_capture) = hold_capture(&registry, &first);
    let termination = capture_removed(&registry, &first, &lifted, || {
        capture_reached
            .recv_timeout(Duration::from_secs(10))
            .expect("the predecessor reached its capture");
        std::thread::sleep(TERMINATION_WAIT * 2);
        publish_successor(&registry, &ticket, pane, "cat");
        release_capture
            .send(())
            .expect("release the capture after publication");
    });
    assert_eq!(termination, Termination::Replaced);
    drop(ticket);
    assert_eq!(
        capture_now(&registry, &first, &lifted),
        Termination::Replaced,
        "the respawn returning after its successor changes nothing"
    );
    drop(lifted);
    let successor = registry.pane_current_agent_id(pane).expect("successor");

    // Delayed: nothing is published by the bound, and the replacement then
    // succeeds. The capture had already said only that the pane ended.
    let (ticket, lifted) = lift_for_respawn(&registry, &successor);
    let termination = capture_now(&registry, &successor, &lifted);
    assert_eq!(termination, Termination::ReplacementPending);
    ended(&termination);
    publish_successor(&registry, &ticket, pane, "cat");
    drop(ticket);
    drop(lifted);
    let late = registry
        .pane_current_agent_id(pane)
        .expect("late successor");

    // Failed while the capture is held: the respawn returns, publishing nothing.
    let (ticket, lifted) = lift_for_respawn(&registry, &late);
    let (capture_reached, release_capture) = hold_capture(&registry, &late);
    let termination = capture_removed(&registry, &late, &lifted, || {
        capture_reached
            .recv_timeout(Duration::from_secs(10))
            .expect("the failed replacement's predecessor reached its capture");
        drop(ticket);
        release_capture
            .send(())
            .expect("release the capture after failure");
    });
    assert_eq!(termination, Termination::ReplacementFailed);
    ended(&termination);
    drop(lifted);

    // Failed before the capture starts: the ticket is gone, and the
    // generation's own evidence still tells the failure from a close, as
    // often as it is read.
    let again = spawn_on(&registry, pane, "cat");
    let (ticket, lifted) = lift_for_respawn(&registry, &again);
    drop(ticket);
    for _ in 0..2 {
        assert_eq!(
            capture_now(&registry, &again, &lifted),
            Termination::ReplacementFailed
        );
    }
    drop(lifted);
    registry.shutdown_all();
}

/// Scenario: A respawn fails with its removed generation's reader blocked on PTY input while a hundred later respawns fail on synthetic generations with no background reader. When the delayed reader finally captures, it must still say the replacement failed, never that the pane was closed, and so must each later one when it captures after it; the real child is killed and reaped even on assertion failure.
#[spec("inbox/status/032")]
#[test]
fn status_032_a_delayed_reader_keeps_its_failed_respawn_however_many_follow() {
    let registry = Arc::new(AgentPtyRegistry::new());
    let delayed = spawn_on(&registry, "termination-delayed-pane", "cat");
    let (ticket, delayed_lifted) = lift_for_respawn(&registry, &delayed);
    drop(ticket);
    // The delayed generation's cat blocks on untouched PTY input while its
    // lifted record holds the master. Later generations use the existing
    // no-PTY seam, which starts no reader: their failed tickets still pass
    // through the real Drop, but no background capture can consume them.
    // This leaves 101 failures outstanding while holding just one PTY,
    // reducing pressure on macOS's shared pool during concurrent tests.
    let mut later = Vec::new();
    for n in 0..100 {
        let agent = registry.insert_idle_member_for_test(
            &format!("termination-later-{n}"),
            "termination-later-instance",
            false,
        );
        let (ticket, lifted) = lift_for_respawn(&registry, &agent);
        drop(ticket);
        later.push((agent, lifted));
    }
    assert!(
        registry.terminations.lock().unwrap().is_empty(),
        "no reader may capture a failure before the delayed assertion"
    );
    let termination = capture_now(&registry, &delayed, &delayed_lifted);
    assert_eq!(termination, Termination::ReplacementFailed);
    assert_eq!(termination.wire(), PaneTermination::Unknown);
    drop(delayed_lifted);
    for (agent, lifted) in later {
        assert_eq!(
            capture_now(&registry, &agent, &lifted),
            Termination::ReplacementFailed,
            "{agent}"
        );
    }
    registry.shutdown_all();
}

/// Scenario: The deck shuts down gracefully with a generation still running in its pane. The capture must say the pane was closed.
#[spec("inbox/status/032")]
#[test]
fn status_032_a_graceful_shutdown_closes_what_it_drains() {
    let registry = Arc::new(AgentPtyRegistry::new());
    let agent = spawn_on(&registry, "termination-graceful-pane", "sleep 30");
    registry.shutdown_all_graceful(Duration::from_millis(500));
    assert_eq!(captured(&registry, &agent), Termination::Closed);
}

/// Scenario: A respawn publishes a successor that exits straight away, before the respawn returns and before the removed generation's reader captures. The removed generation must still read as replaced, not closed or failed, and its lifted child is killed and reaped even if an assertion fails.
#[spec("inbox/status/032")]
#[test]
fn status_032_a_successor_already_exited_at_capture_still_counts() {
    let registry = Arc::new(AgentPtyRegistry::new());
    let pane = "termination-exited-successor-pane";
    let first = spawn_on(&registry, pane, "cat");
    let (ticket, lifted) = lift_for_respawn(&registry, &first);
    let successor = publish_successor(&registry, &ticket, pane, "exit 7");
    assert!(
        matches!(
            captured(&registry, &successor),
            Termination::PaneCommandExited { code: 7, .. }
        ),
        "the successor exited before the capture"
    );
    drop(ticket);
    assert_eq!(
        capture_now(&registry, &first, &lifted),
        Termination::Replaced
    );
    drop(lifted);
    registry.shutdown_all();
}

/// Scenario: A reader ends for a generation the registry does not hold and that nothing recorded removing. The capture must say only that the pane ended, never that it was closed or replaced.
#[spec("inbox/status/032")]
#[test]
fn status_032_a_removal_nothing_recorded_is_unknown() {
    let registry = AgentPtyRegistry::new();
    let termination = registry.capture_termination(
        "termination-unrecorded",
        &RemovalEvidence::default(),
        false,
        ReadEnd::Eof,
    );
    assert_eq!(termination, Termination::Unknown);
    assert_eq!(termination.wire(), PaneTermination::Unknown);
}

/// Issue #2028 (review U2): spawn a command that exits with 7 on `pane`, as
/// the deck's wrapper with `report` noted for it when `wrapper` is set, and
/// hold its reader before its capture. Returns once the reader reached that
/// hold and the child's exit status is there to be read, with the generation
/// ended by itself, and the hold's release.
///
/// The reader's EOF is not the child's exit: the terminal hangs up before
/// the exiting child can be waited on, and a loaded machine stretches that
/// gap (the flake on `main`: the capture read `ConnectionEnded`). A close or
/// respawn that removed the record inside it would find no status, and with
/// its reap held, the capture would rightly read the stream's end rather
/// than the exit these tests are about. So the command closes its terminal
/// half a second before it exits, opening that gap on every run, and this
/// waits for the status: without the wait these tests fail every time
/// rather than now and then. `exec` keeps the shell the deck runs it under
/// from holding the terminal open.
fn ended_by_itself(
    registry: &Arc<AgentPtyRegistry>,
    pane: &str,
    wrapper: Option<Option<&str>>,
) -> (String, std::sync::mpsc::Sender<()>) {
    let agent = spawn_on(
        registry,
        pane,
        "exec sh -c 'sleep 1; exec <&- >&- 2>&-; sleep 0.5; exit 7'",
    );
    let removal = Arc::clone(&registry.inner.lock().agents[&agent].removal);
    let (reached, release) = hold_capture(registry, &agent);
    if let Some(report) = wrapper {
        registry
            .inner
            .lock()
            .agents
            .get_mut(&agent)
            .expect("registered")
            .child_role = ChildRole::Wrapper;
        if let Some(report) = report {
            registry.note_wrapper_child_exit(pane, &agent, report);
        }
    }
    reached
        .recv_timeout(Duration::from_secs(20))
        .expect("the reader reached its capture");
    // Polled on the record, which keeps the status once it has it.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while registry.exit_status_after_eof(&agent, &removal).is_none() {
        assert!(
            registry.is_agent_still_registered(&agent),
            "test prerequisite: nothing removed the generation"
        );
        assert!(
            std::time::Instant::now() < deadline,
            "test prerequisite: the child exited"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        registry.is_agent_still_registered(&agent),
        "test prerequisite: the generation ended by itself"
    );
    (agent, release)
}

/// Close `agent` and capture its termination while the close is held after
/// removing the record and before terminating and reaping the child.
fn capture_under_held_close(
    registry: &Arc<AgentPtyRegistry>,
    agent: &str,
    release_capture: std::sync::mpsc::Sender<()>,
) -> Termination {
    let (close_reached, release_close) = registry.hold_close_before_reap_for_test(agent);
    let closer = std::thread::spawn({
        let registry = Arc::clone(registry);
        let agent = agent.to_string();
        move || registry.close_agent(&agent)
    });
    close_reached
        .recv_timeout(Duration::from_secs(20))
        .expect("the close removed the record");
    assert!(!registry.is_agent_still_registered(agent));
    release_capture.send(()).expect("release the capture");
    let termination = captured(registry, agent);
    release_close.send(()).expect("release the close");
    closer.join().unwrap().expect("close");
    termination
}

/// Scenario: A pane command exits with code 7 by itself, and a close removes the pane before the reader captures how it ended, held after the removal and before it terminates and reaps the child. The capture must say the command exited with 7, not that the pane was closed. A wrapper's report, or the wrapper's own status without one, is kept the same way; a close of a running command, under the same hold, still reads as closed.
#[spec("inbox/status/032")]
#[test]
fn status_032_a_close_after_a_natural_exit_keeps_how_it_ended() {
    let registry = Arc::new(AgentPtyRegistry::new());
    let (agent, release) = ended_by_itself(&registry, "termination-eof-close-pane", None);
    assert_eq!(
        capture_under_held_close(&registry, &agent, release),
        Termination::PaneCommandExited {
            code: 7,
            role: ChildRole::PaneCommand,
            reported_by: TerminationSource::Deck,
        }
    );

    let (agent, release) =
        ended_by_itself(&registry, "termination-eof-close-report", Some(Some("5")));
    assert_eq!(
        capture_under_held_close(&registry, &agent, release),
        Termination::PaneCommandExited {
            code: 5,
            role: ChildRole::Wrapper,
            reported_by: TerminationSource::Wrapper,
        },
        "the wrapper's report survives the removal"
    );

    let (agent, release) = ended_by_itself(&registry, "termination-eof-close-wrapper", Some(None));
    assert_eq!(
        capture_under_held_close(&registry, &agent, release),
        Termination::PaneCommandExited {
            code: 7,
            role: ChildRole::Wrapper,
            reported_by: TerminationSource::Deck,
        },
        "without a report, the wrapper's own status, as the deck's"
    );

    // Control: a close of a running command is the close.
    let live = spawn_on(&registry, "termination-live-close-pane", "sleep 30");
    let (reached, release) = hold_capture(&registry, &live);
    let (close_reached, release_close) = registry.hold_close_before_reap_for_test(&live);
    let closer = std::thread::spawn({
        let registry = Arc::clone(&registry);
        let live = live.clone();
        move || registry.close_agent(&live)
    });
    close_reached
        .recv_timeout(Duration::from_secs(20))
        .expect("the close removed the record");
    // The running child is terminated only once the close is released, so
    // its reader's end, and its capture, come after.
    release_close.send(()).expect("release the close");
    closer.join().unwrap().expect("close");
    reached
        .recv_timeout(Duration::from_secs(20))
        .expect("the closed generation's reader reached its capture");
    release.send(()).expect("release the capture");
    assert_eq!(captured(&registry, &live), Termination::Closed);
    registry.shutdown_all();
}

/// Scenario: A pane command exits with code 7 by itself, and a respawn removes it before the reader captures how it ended, held after the removal and before it terminates and reaps the old child. The capture must say the command exited with 7, not that it was replaced; a respawn of a running command, in the same pane, with its capture held until the respawn publishes even when publication is delayed beyond the capture bound, still reads as replaced.
#[spec("inbox/status/032")]
#[tokio::test(flavor = "multi_thread")]
async fn status_032_a_respawn_after_a_natural_exit_keeps_how_it_ended() {
    let registry = Arc::new(AgentPtyRegistry::new());
    let pane = "termination-eof-respawn-pane";
    let (agent, release_capture) = tokio::task::spawn_blocking({
        let registry = Arc::clone(&registry);
        move || ended_by_itself(&registry, pane, None)
    })
    .await
    .unwrap();
    let (respawn_reached, release_respawn) = registry.pause_next_respawn_for_test();
    let respawn = tokio::spawn({
        let registry = Arc::clone(&registry);
        async move { registry.respawn_agent_for_pane(pane, "sleep 30").await }
    });
    respawn_reached
        .await
        .expect("the respawn removed the record");
    assert!(!registry.is_agent_still_registered(&agent));
    release_capture.send(()).expect("release the capture");
    let termination = tokio::task::spawn_blocking({
        let registry = Arc::clone(&registry);
        let agent = agent.clone();
        move || captured(&registry, &agent)
    })
    .await
    .unwrap();
    release_respawn.send(()).expect("release the respawn");
    let successor = respawn.await.unwrap().expect("respawn");
    assert_eq!(
        termination,
        Termination::PaneCommandExited {
            code: 7,
            role: ChildRole::PaneCommand,
            reported_by: TerminationSource::Deck,
        }
    );

    // Control: the running successor, respawned in turn, was replaced. Its
    // capture is held until the respawn has published, as in the tests above:
    // unheld, its bound runs from its EOF and a slow spawn outlasts it
    // (`ReplacementPending`, seen on macOS CI). Publication is delayed past
    // that bound on purpose, so the hold is what this half depends on.
    let (capture_reached, release_capture) = hold_capture(&registry, &successor);
    let (publish_reached, release_publish) = registry.pause_next_publish_for_test();
    let delayed_publication = std::thread::spawn(move || {
        capture_reached
            .recv_timeout(Duration::from_secs(10))
            .expect("the successor's reader reached its capture");
        publish_reached
            .recv_timeout(Duration::from_secs(10))
            .expect("the successor's successor reached publication");
        std::thread::sleep(TERMINATION_WAIT * 2);
        release_publish.send(()).expect("release publication");
    });
    let next = registry
        .respawn_agent_for_pane(pane, "sleep 30")
        .await
        .expect("respawn the running successor");
    delayed_publication.join().expect("delayed publication");
    release_capture
        .send(())
        .expect("release the capture after publication");
    assert_ne!(next, successor);
    let replaced = tokio::task::spawn_blocking({
        let registry = Arc::clone(&registry);
        move || captured(&registry, &successor)
    })
    .await
    .unwrap();
    assert_eq!(replaced, Termination::Replaced);
    registry.shutdown_all();
}
