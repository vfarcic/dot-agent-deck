#![cfg(all(feature = "e2e", target_os = "linux"))]

//! Real slave writes and the daemon's real master reader; no agent credential.
//! Assumed Q35-20a e2e surface (not implemented by this test slice):
//! `e2e-composer-control` operations `frontier-enqueue` and
//! `frontier-status:<request_id>` return `composer_frontier` with `request_id`,
//! `state` (`pending`, `taken`, `missing`) and `offset` for `taken`. Enqueue
//! uses the same shared outstanding request and reader as production, never
//! an alternate drain or a fixture-computed offset. Status is read-only.
//!
//! With DOT_AGENT_DECK_E2E_FRONTIER_GATE set, only a requested frontier pauses
//! immediately before each zero poll: publish its monotonically increasing
//! attempt in <dir>/arrived; wait until <dir>/release >= that attempt. A
//! release of u64::MAX opens subsequent attempts. This pause precedes poll,
//! not A6's separate after-zero/before-publication seam (coder-owned).
//!
//! Preserved RED mutant: DAD_TEST_FRONTIER_MUTANT=1 forwards
//! DOT_AGENT_DECK_E2E_FRONTIER_NO_ZERO_POLL=1 to this sandbox daemon. The
//! implementation's e2e-only mutant skips the zero poll and publishes the
//! current offset. The nonempty-master test below must fail on that mutant;
//! the mutation is not part of production and is not claimed executed yet.

dot_agent_deck_test_harness::link!();
#[path = "support/pty_frontier.rs"]
mod fixture;
#[path = "support/inbox_doorbell.rs"]
mod inbox;

use fixture::{Peer, WAIT, WireCapture, listener, quote, script};
use serde_json::{Value, json};
use spec::spec;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long one trial asks again for a frontier that a process outside this
/// fixture keeps missing (see [`Fixture::foreign_cause`]).
const FOREIGN_PATIENCE: Duration = Duration::from_secs(30);
/// The reader's log line for a frontier the census left missing.
const CENSUS_MISSING: &str = "another process may hold the master; the frontier is missing";
/// The most of the 1,000 trials whose frontier may be asked for again past
/// processes outside this fixture: such a trial no longer asks right after
/// its reap, so a run needs most of its trials without one. How often one
/// trial asks is bounded by [`FOREIGN_PATIENCE`] instead, so a process that
/// lives a few seconds counts once. Runs beside the fast tier's non-dumpable
/// test asked again two or three times.
const MAX_TRIALS_ASKED_AGAIN: usize = 100;

struct Fixture {
    capture: WireCapture,
    agent: Peer,
    daemon: common::DaemonProc,
    generation: u64,
    gate: PathBuf,
    /// The daemon's frontier log, which says why a frontier was missing.
    log: PathBuf,
    /// Holds [`Self::log`]; dropped after the daemon.
    _log_dir: tempfile::TempDir,
    /// How many [`CENSUS_MISSING`] lines a trial has accounted for.
    census_missing_seen: Cell<usize>,
    /// The daemon, the agent and their descendants, recorded while they
    /// lived ([`Self::record_ours`]), so one that has exited by the time the
    /// census names it still reads as this fixture's.
    recorded: RefCell<HashSet<u32>>,
}

impl Fixture {
    fn start(gated: bool) -> Self {
        // The gate directory is test-owned and lives until after the daemon.
        let log_dir = common::harness_tempdir().expect("frontier log dir");
        let log = log_dir.path().join("deck.log");
        let daemon = common::spawn_daemon_serve_with_env(
            None,
            "0",
            &[
                ("DOT_AGENT_DECK_E2E_ASSUME_EDITOR_PROBE", "claude@2.1.310"),
                ("RUST_LOG", "composer_frontier=debug"),
                ("DOT_AGENT_DECK_LOG", log.to_str().expect("UTF-8 log path")),
            ],
        );
        let gate = daemon.home.join("frontier-gate");
        std::fs::create_dir(&gate).unwrap();
        let listen = listener(&daemon.home, "agent");
        let script = script(&daemon.home);
        let mut env = vec![json!(["DOT_AGENT_DECK_PANE_ID", "frontier-pane"])];
        // The e2e reader captures these per-spawn values. They are never set
        // in the test process or inherited by a production daemon.
        if gated {
            env.push(json!(["DOT_AGENT_DECK_E2E_FRONTIER_GATE", gate]));
        }
        if std::env::var("DAD_TEST_FRONTIER_MUTANT").as_deref() == Ok("1") {
            env.push(json!(["DOT_AGENT_DECK_E2E_FRONTIER_NO_ZERO_POLL", "1"]));
        }
        let started = inbox::attach(
            &daemon,
            json!({
                "op":"start-agent", "command":format!("python3 {} {} agent", quote(&script), quote(&daemon.home)),
                "agent_type":"claude_code", "cwd":daemon.home, "env":env,
            }),
        );
        assert_eq!(
            started["ok"], true,
            "start only our Python stand-in: {started}"
        );
        let agent = Peer::accept(&listen, false);
        let generation = agent.ready["generation"]
            .as_str()
            .expect("installed generation")
            .parse()
            .unwrap();
        let capture = WireCapture::new(&daemon.attach_socket, started["id"].as_str().unwrap());
        Self {
            capture,
            agent,
            daemon,
            generation,
            gate,
            log,
            _log_dir: log_dir,
            census_missing_seen: Cell::new(0),
            recorded: RefCell::new(HashSet::new()),
        }
    }

    /// The daemon's frontier lines: why a frontier was missing.
    fn frontier_log(&self) -> String {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains("composer_frontier"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn control(&self, operation: &str) -> Value {
        let reply = inbox::attach(
            &self.daemon,
            json!({
                "op":"e2e-composer-control", "pane_id":"frontier-pane",
                "generation":self.generation, "operation":operation,
            }),
        );
        assert_eq!(
            reply["ok"], true,
            "Q35-20a must expose the generation-bound {operation} reader control: {reply}"
        );
        reply["composer_frontier"].clone()
    }

    /// Asks for a frontier at once: the trials' point is a request that
    /// follows the reap while the child's last bytes may still be unread, so
    /// nothing slow, such as [`Self::record_ours`]'s walk of `/proc`, may
    /// stand here.
    fn enqueue(&self) -> Value {
        let reply = self.control("frontier-enqueue");
        assert!(
            reply["request_id"].as_u64().is_some(),
            "shared request identity: {reply}"
        );
        reply
    }

    fn status(&self, request: &Value) -> Value {
        self.control(&format!(
            "frontier-status:{}",
            request["request_id"].as_u64().unwrap()
        ))
    }

    /// The offset `request` was taken at, or its state once it is missing.
    fn settled(&self, request: &Value) -> Result<u64, Value> {
        let answer = std::cell::RefCell::new(Value::Null);
        assert!(
            common::wait_until(WAIT, || {
                let state = self.status(request);
                let done = state["state"] == "taken" || state["state"] == "missing";
                *answer.borrow_mut() = state;
                done
            }),
            "frontier pending set must progress without a fresh wake"
        );
        let state = answer.into_inner();
        if state["state"] == "missing" {
            return Err(state);
        }
        Ok(state["offset"].as_u64().expect("taken byte offset"))
    }

    /// [`Self::settled`] for a trial, which must be taken. The census behind a frontier reads every
    /// process started since the spawn, machine-wide, and a frontier is
    /// missing while it can't rule one out (`master_holders`): a same-user
    /// process it may not read, such as one that made itself non-dumpable
    /// (the fast tier's `a_non_dumpable_process_of_the_own_user_is_read_as_that_user`
    /// does), or more tasks than its budget. Such a frontier, from a process
    /// outside this fixture, is asked for again, still after the same reap,
    /// so the next request must place every byte behind its offset just the
    /// same. Any other missing frontier fails. Returns the offset and how
    /// many times it was asked again.
    fn taken_past_foreign(&self, first: Value) -> (u64, usize) {
        let deadline = Instant::now() + common::load_scaled(FOREIGN_PATIENCE);
        let mut request = first;
        let mut again = 0;
        loop {
            let state = match self.settled(&request) {
                Ok(offset) => return (offset, again),
                Err(state) => state,
            };
            let cause = self.foreign_cause().unwrap_or_else(|why| {
                panic!(
                    "a live, quiet reader must take this frontier: {state}; {why}\n{}",
                    self.frontier_log()
                )
            });
            assert!(
                Instant::now() < deadline,
                "{cause} kept the frontier missing past {FOREIGN_PATIENCE:?}"
            );
            // No pause: the new request waits for its own settling.
            request = self.enqueue();
            again += 1;
        }
    }

    /// Why the frontier that just went missing did, when that is a process
    /// outside this fixture (or the census's task budget); `Err` with the
    /// reason otherwise. Reads the reader's newest [`CENSUS_MISSING`] line,
    /// which it writes before it settles the request, and accounts for it.
    fn foreign_cause(&self) -> Result<String, String> {
        let log = self.frontier_log();
        let lines: Vec<&str> = log.lines().filter(|l| l.contains(CENSUS_MISSING)).collect();
        if lines.len() <= self.census_missing_seen.get() {
            return Err("the census logged no reason for it".into());
        }
        self.census_missing_seen.set(lines.len());
        let line = lines[lines.len() - 1];
        let holders = line
            .split("holders=")
            .nth(1)
            .ok_or_else(|| format!("no census reading in {line:?}"))?;
        let Some(rest) = holders.strip_prefix("Unknown { pid: ") else {
            return Err(format!("the census read {holders}"));
        };
        let pid: u32 = rest
            .split(',')
            .next()
            .and_then(|p| p.trim().parse().ok())
            .ok_or_else(|| format!("no pid in {holders}"))?;
        let step = rest
            .split("step: \"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or_default();
        if step == "budget" {
            return Ok(format!("the census's task budget ({holders})"));
        }
        if matches!(step, "fd" | "stat" | "status" | "task") && !self.ours(pid) {
            let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
            return Ok(format!(
                "process {pid} ({}) outside this fixture ({holders})",
                comm.trim()
            ));
        }
        Err(format!("the census read {holders}"))
    }

    /// Records the daemon, the agent and every process now descending from
    /// either, while they live. It reads `/proc` for every process of the
    /// machine, so a trial calls it before its burst, never between the reap
    /// and the request.
    fn record_ours(&self) {
        let parents: HashMap<u32, u32> = std::fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
                Some((pid, parent_of(pid)?))
            })
            .collect();
        let mut recorded = self.recorded.borrow_mut();
        recorded.insert(self.daemon.pid());
        recorded.insert(self.agent.ready["pid"].as_u64().unwrap_or(0) as u32);
        // To a fixed point: each pass adds the children of what is recorded.
        loop {
            let found: Vec<u32> = parents
                .iter()
                .filter(|(pid, parent)| recorded.contains(parent) && !recorded.contains(pid))
                .map(|(pid, _)| *pid)
                .collect();
            if found.is_empty() {
                break;
            }
            recorded.extend(found);
        }
    }

    /// Whether `pid` is this fixture's daemon or agent, or descends from one:
    /// recorded while it lived, or by its parents now.
    fn ours(&self, pid: u32) -> bool {
        if self.recorded.borrow().contains(&pid) {
            return true;
        }
        let mine = [
            self.daemon.pid(),
            self.agent.ready["pid"].as_u64().unwrap_or(0) as u32,
        ];
        // Up the parent chain to init; `seen` ends it should a parent ever
        // repeat.
        let mut seen = std::collections::HashSet::new();
        let mut at = pid;
        while seen.insert(at) {
            if mine.contains(&at) {
                return true;
            }
            let Some(parent) = parent_of(at) else {
                return false;
            };
            if parent <= 1 {
                return false;
            }
            at = parent;
        }
        false
    }

    fn release(&self, attempt: u64) {
        let temporary = self.gate.join("release.tmp");
        std::fs::write(&temporary, attempt.to_string()).unwrap();
        std::fs::rename(temporary, self.gate.join("release")).unwrap();
    }

    fn arrived(&self, attempt: u64, request: &Value) {
        assert!(
            common::wait_until(WAIT, || {
                assert_eq!(
                    self.status(request)["state"],
                    "pending",
                    "frontier settled while the next zero poll still had a slave burst waiting"
                );
                std::fs::read_to_string(self.gate.join("arrived"))
                    .is_ok_and(|value| value.trim().parse::<u64>().unwrap() >= attempt)
            }),
            "reader must reach zero-poll attempt {attempt} without needing another wake"
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Release on assertion failure too: never leave the fixture reader
        // parked while its sandbox daemon is being torn down.
        self.release(u64::MAX);
    }
}

fn burst(trial: usize) -> Vec<u8> {
    let mut bytes = format!("\x1b[?2004hREAPED-CHILD-{trial:04}-").into_bytes();
    bytes.extend(std::iter::repeat_n(b'X', 32 * 1024));
    bytes.extend_from_slice(format!("-END-{trial:04}\x1b[?2026h").as_bytes());
    bytes
}

/// `pid`'s parent, from `/proc/<pid>/stat`, or `None` once it is gone.
fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(1)?.parse::<u32>().ok()
}

fn trials(check_frontier: bool) {
    let mut fixture = Fixture::start(false);
    // Trials whose frontier was asked for again, and how often in all.
    let (mut trials_asked_again, mut asked_again) = (0, 0);
    if check_frontier {
        fixture.record_ours();
        let initial = fixture.enqueue();
        let (offset, again) = fixture.taken_past_foreign(initial);
        asked_again += again;
        assert_eq!(offset, 0, "quiet empty master starts at offset zero");
    }
    let start = Instant::now();
    let mut expected = Vec::new();
    for trial in 0..1000 {
        let data = burst(trial);
        if check_frontier {
            fixture.record_ours();
        }
        let reaped = fixture.agent.command("burst", &data);
        assert_eq!(
            reaped["status"], 0,
            "child reaped after all three split writes"
        );
        assert_eq!(reaped["count"], data.len());
        expected.extend_from_slice(&data);
        if check_frontier {
            let request = fixture.enqueue(); // strictly after waitpid, not a timer
            let (offset, again) = fixture.taken_past_foreign(request);
            asked_again += again;
            trials_asked_again += usize::from(again > 0);
            assert!(
                trials_asked_again <= MAX_TRIALS_ASKED_AGAIN,
                "trial {trial}: {trials_asked_again} trials asked again past processes outside the fixture, more than {MAX_TRIALS_ASKED_AGAIN}:\n{}",
                fixture.frontier_log()
            );
            assert_eq!(
                offset,
                expected.len() as u64,
                "trial {trial}: every completed slave byte must be behind frontier o"
            );
        }
    }
    let barrier = b"FINAL-PRODUCTION-MASTER-CAPTURE-BARRIER";
    fixture.agent.command("write", barrier);
    fixture.capture.through(barrier);
    expected.extend_from_slice(barrier);
    let actual = fixture.capture.bytes();
    assert!(
        actual == expected,
        "raw master capture differs: actual length {}, expected {}, first mismatch {:?}",
        actual.len(),
        expected.len(),
        actual.iter().zip(&expected).position(|(a, b)| a != b)
    );
    eprintln!(
        "1000 reaped-child split-write trials, frontier={check_frontier}: {:?}; trials that asked again past a process outside the fixture: {trials_asked_again} ({asked_again} asks)",
        start.elapsed()
    );
}

/// Scenario: Ask a quiet synthetic pane for its frontier, then reap a child that writes more than the line-discipline buffer in three split writes on each of 1,000 trials. Each request follows its child's reap and must place every captured byte behind its offset, with an exact raw master-stream comparison after a final capture barrier. A frontier the deck leaves missing because of a process elsewhere on the machine that it can't read is asked for again after the same reap; any other missing frontier fails.
#[spec("inbox/probe/062")]
#[test]
fn probe_062_reaped_split_bursts_are_behind_the_reader_frontier() {
    trials(true);
}

/// Scenario: Start a quiet synthetic pane, then, outside it, a process of the same user that makes itself non-dumpable, as the fast tier's telemetry test does, and ask for the pane's frontier. The deck leaves it missing, naming that process (asked again while it names another one it can't read); the test then ends the process and asks again, and the frontier is taken at offset zero.
#[spec("inbox/probe/062")]
#[test]
fn probe_062_a_process_elsewhere_the_census_cannot_read_is_asked_past() {
    use std::io::BufRead;
    let fixture = Fixture::start(false);
    // It lives until its stdin closes, which the test does once the deck
    // has named it: its life follows the test, not a clock.
    let mut unreadable = std::process::Command::new("python3")
        .args([
            "-I",
            "-c",
            "import ctypes,sys\n\
             ctypes.CDLL(None).prctl(4, 0, 0, 0, 0)\n\
             print('ready', flush=True)\n\
             sys.stdin.read()",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("start a non-dumpable python3");
    let mut ready = String::new();
    std::io::BufReader::new(unreadable.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(
        ready.trim(),
        "ready",
        "the process made itself non-dumpable"
    );
    let named = format!("Unknown {{ pid: {}, step: \"fd\"", unreadable.id());
    fixture.record_ours();
    // The census names one process it can't read, which may be another one
    // of the machine's: ask until it names this test's own.
    let deadline = Instant::now() + common::load_scaled(FOREIGN_PATIENCE);
    loop {
        let missing = fixture.settled(&fixture.enqueue());
        assert!(
            missing.is_err(),
            "no frontier is taken while the unreadable process lives: {missing:?}\n{}",
            fixture.frontier_log()
        );
        let cause = fixture.foreign_cause().unwrap_or_else(|why| {
            panic!(
                "the reader names a process outside the fixture: {why}\n{}",
                fixture.frontier_log()
            )
        });
        if cause.contains(&named) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the reader never named {named} within {FOREIGN_PATIENCE:?}, last {cause}"
        );
    }
    drop(unreadable.stdin.take());
    let status = unreadable.wait().unwrap();
    assert!(status.success(), "{status}");
    let (offset, _) = fixture.taken_past_foreign(fixture.enqueue());
    assert_eq!(offset, 0, "quiet empty master starts at offset zero");
}

/// Scenario: Run the same 1,000 reaped-child, large split-write trials through the existing master reader without requesting a frontier. Compare every output byte after a final capture barrier and report the fixture loop's time; this is a fixture and runtime-budget control, not frontier evidence.
#[spec("inbox/probe/062")]
#[test]
fn probe_062_burst_fixture_and_capture_control() {
    trials(false);
}

/// Scenario: Pause each zero-poll attempt and let a foreign slave writer fill the master until its actual write returns EAGAIN. Three nonempty attempts must keep the request pending; when that writer stops adding bytes, the original request must settle after the reader drains, without another wake. When the deck leaves it missing because of a process elsewhere on the machine that it can't read, the whole case runs again.
#[spec("inbox/probe/062")]
#[test]
fn probe_062_a_backpressured_foreign_writer_delays_the_frontier() {
    // The census can leave the original request missing for a process
    // outside this fixture (`Fixture::foreign_cause`); a new request would
    // not show that the original settles, so the whole case runs again.
    let deadline = Instant::now() + common::load_scaled(FOREIGN_PATIENCE);
    while let Err(cause) = backpressured_once() {
        assert!(
            Instant::now() < deadline,
            "{cause} kept the frontier missing past {FOREIGN_PATIENCE:?}"
        );
        eprintln!("the original request went missing for {cause}: running the case again");
    }
}

/// One run of [`probe_062_a_backpressured_foreign_writer_delays_the_frontier`]:
/// `Err` with the cause when the census left the original request missing
/// for a process outside the fixture.
fn backpressured_once() -> Result<(), String> {
    let mut fixture = Fixture::start(true);
    let listen = listener(&fixture.daemon.home, "writer");
    let spawned = fixture.agent.command("retain", b"");
    let mut foreign = Peer::accept(&listen, true);
    assert_eq!(foreign.ready["pid"], spawned["writer"]);
    fixture.record_ours();
    let request = fixture.enqueue();
    for attempt in 1..=3 {
        fixture.arrived(attempt, &request);
        let written = foreign.command("fill", &burst(attempt as usize));
        assert_eq!(written["errno"], libc::EAGAIN);
        assert!(
            written["count"].as_u64().unwrap() > 0,
            "positive foreign-write control"
        );
        assert_eq!(fixture.status(&request)["state"], "pending");
        fixture.release(attempt);
    }
    fixture.arrived(4, &request);
    fixture.release(u64::MAX);
    let offset = match fixture.settled(&request) {
        Ok(offset) => offset,
        Err(state) => {
            return Err(fixture.foreign_cause().unwrap_or_else(|why| {
                panic!(
                    "a live, quiet reader must take this frontier: {state}; {why}\n{}",
                    fixture.frontier_log()
                )
            }));
        }
    };
    let barrier = b"FOREIGN-WRITER-STOPPED-CAPTURE-BARRIER";
    fixture.agent.command("write", barrier);
    fixture.capture.through(barrier);
    assert_eq!(
        offset as usize + barrier.len(),
        fixture.capture.len(),
        "frontier follows every actually written foreign byte"
    );
    Ok(())
}
