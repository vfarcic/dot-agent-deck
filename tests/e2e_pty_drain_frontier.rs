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
use std::path::PathBuf;
use std::time::Instant;

struct Fixture {
    capture: WireCapture,
    agent: Peer,
    daemon: common::DaemonProc,
    generation: u64,
    gate: PathBuf,
    /// The daemon's tracing log, kept for [`Fixture::taken`]'s census check.
    log: PathBuf,
    /// The census lines of `log` already accounted for by a retried request.
    census_misses: std::cell::Cell<usize>,
    /// This fixture's own processes: the agent and every child it reaped.
    /// A census can always read them, or find them gone, so none of them is
    /// ever the reason a census was incomplete.
    own: std::cell::RefCell<std::collections::HashSet<u64>>,
    /// The pids of the daemon's `ps` children, one a line ([`recording_ps`]).
    samplers: PathBuf,
    /// Holds `log`'s directory; declared last, so it outlives the daemon.
    _logs: tempfile::TempDir,
}

/// The daemon's warning, before a frontier is published, that its census of
/// the master's holders found one or couldn't complete; the frontier is then
/// `missing` (`src/agent_pty_frontier.rs`, `zero_step`).
const CENSUS_MISSING: &str = "another process may hold the master; the frontier is missing";

/// Put a `ps` in `dir` that records its pid in the returned file, then runs
/// the real one. The daemon runs `ps` twice a second while a pane is live
/// (its shell-activity monitor), and until that child's `exec` it has the
/// daemon's descriptors, the master among them: a census in that gap finds a
/// real holder, as it should, and the frontier is `missing`. The pid is the
/// same on both sides of the `exec`, so the file says which found holders
/// were that child and not something else with the master.
fn recording_ps(dir: &std::path::Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|entry| entry.join("ps"))
        .find(|path| path.is_file())
        .expect("a `ps` on PATH, which the daemon runs");
    let pids = dir.join("ps-pids");
    let ps = dir.join("ps");
    std::fs::write(
        &ps,
        format!(
            "#!/bin/sh\necho $$ >> {}\nexec {} \"$@\"\n",
            quote(&pids),
            quote(&real)
        ),
    )
    .unwrap();
    std::fs::set_permissions(&ps, std::fs::Permissions::from_mode(0o755)).unwrap();
    pids
}

impl Fixture {
    fn start(gated: bool) -> Self {
        // The gate directory is test-owned and lives until after the daemon.
        // The tracing log records why a frontier was missing: the census of
        // the master's holders warns under the `composer_frontier` target,
        // which the default filter's `error` floor would drop.
        let logs = tempfile::tempdir_in(common::harness_temp_root()).unwrap();
        let log = logs.path().join("daemon-tracing.log");
        let samplers = recording_ps(logs.path());
        let path = std::env::join_paths(
            std::iter::once(logs.path().to_path_buf())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        let daemon = common::spawn_daemon_serve_with_env(
            None,
            "0",
            &[
                ("DOT_AGENT_DECK_E2E_ASSUME_EDITOR_PROBE", "claude@2.1.310"),
                ("DOT_AGENT_DECK_LOG", log.to_str().unwrap()),
                ("RUST_LOG", "composer_frontier=warn"),
                ("PATH", path.to_str().unwrap()),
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
        let own = agent.ready["pid"].as_u64().into_iter().collect();
        Self {
            capture,
            agent,
            daemon,
            generation,
            gate,
            own: std::cell::RefCell::new(own),
            log,
            samplers,
            census_misses: std::cell::Cell::new(0),
            _logs: logs,
        }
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

    /// The offset a live, quiet reader takes for `request`, nothing having
    /// been written since it was asked. A request is `missing` legitimately
    /// in two cases, both of which a loaded machine produces and production
    /// publishes as `missing` by design
    /// (`src/composer_probe/master_holders.rs`): the census of the master's
    /// holders couldn't complete (more of this user's tasks started since the
    /// spawn than its budget, or one it couldn't read), which the daemon logs
    /// as `Unknown`, or it found the daemon's own `ps` child before its
    /// `exec` ([`recording_ps`]), logged as `Other`. Then the same frontier is
    /// asked again, within the same wait. Any other `missing` fails
    /// ([`census_line_refusal`]): a census that found another holder, or one
    /// that called a gone task (`ENOENT`, `ESRCH`) or this fixture's own agent
    /// or reaped child incomplete, which its contract never does.
    fn taken(&self, request: &Value) -> u64 {
        let request = std::cell::RefCell::new(request.clone());
        let answer = std::cell::RefCell::new(Value::Null);
        assert!(
            common::wait_until(WAIT, || {
                let state = self.status(&request.borrow());
                if state["state"] == "missing" {
                    if let Err(why) = self.census_explains_it() {
                        panic!(
                            "a live, quiet reader must take this frontier unless its census of \
                             the master's holders was incomplete or found the daemon's `ps` \
                             child: {state}\n{why}\ncensus lines: {:?}",
                            self.census_lines()
                        );
                    }
                    *request.borrow_mut() = self.enqueue();
                    return false;
                }
                let done = state["state"] == "taken";
                *answer.borrow_mut() = state;
                done
            }),
            "frontier pending set must progress without a fresh wake (census retries: {})",
            self.census_misses.get()
        );
        answer.into_inner()["offset"]
            .as_u64()
            .expect("taken byte offset")
    }

    /// The daemon log's census warnings, in order.
    fn census_lines(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains(CENSUS_MISSING))
            .map(str::to_string)
            .collect()
    }

    /// `Ok` when every census line not yet accounted for is one `taken` may
    /// ask again after ([`census_line_refusal`]), else why not. Accounts for
    /// every line read. The daemon writes the line, synchronously, before it
    /// settles the request, so a `missing` status already has its line.
    fn census_explains_it(&self) -> Result<(), String> {
        let lines = self.census_lines();
        let new = &lines[self.census_misses.get().min(lines.len())..];
        self.census_misses.set(lines.len());
        if new.is_empty() {
            return Err("no census line explains it".into());
        }
        let own = self.own.borrow();
        for holder in new.iter().filter_map(|line| census_holder(line)) {
            // Found before its `exec`, so it may not have recorded itself yet.
            if !own.contains(&holder) {
                common::wait_until(WAIT, || self.sampler_pids().contains(&holder));
            }
        }
        let samplers = self.sampler_pids();
        match new
            .iter()
            .find_map(|line| census_line_refusal(line, &own, &samplers))
        {
            Some(why) => Err(why),
            None => Ok(()),
        }
    }

    /// The `ps` children the daemon has started, by pid.
    fn sampler_pids(&self) -> std::collections::HashSet<u64> {
        std::fs::read_to_string(&self.samplers)
            .unwrap_or_default()
            .split_inclusive('\n')
            .filter_map(|line| line.strip_suffix('\n')?.parse().ok())
            .collect()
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

/// The holder census warning `line` found: `holders=Other(<pid>)`.
fn census_holder(line: &str) -> Option<u64> {
    let (_, rest) = line.split_once("Other(")?;
    rest.split(')').next()?.parse().ok()
}

/// Why census warning `line` is not one to ask again after, or `None` when
/// it is: a genuinely incomplete reading, or one that found a `ps` child of
/// the daemon's (`samplers`) before its `exec`. The daemon logs the census as
/// `holders=Unknown { pid: <pid>, step: "<step>", errno: <Some(n)|None> }`.
/// Only `Unknown` is incomplete: `Other` found a holder. And by
/// `master_holders`' contract a task, process or descriptor that went away
/// (`ENOENT`, `ESRCH`) holds nothing and is never `Unknown`, nor is one of
/// this fixture's own processes (`own`), which it can always read or find
/// gone, so either means the census misclassified. A spent budget, or a
/// same-user task it can't read (`EACCES`), is a census that couldn't
/// complete on a busy machine.
fn census_line_refusal(
    line: &str,
    own: &std::collections::HashSet<u64>,
    samplers: &std::collections::HashSet<u64>,
) -> Option<String> {
    if let Some(holder) = census_holder(line) {
        return (own.contains(&holder) || !samplers.contains(&holder))
            .then(|| format!("the census found a holder that is no `ps` of the daemon's: {line}"));
    }
    let Some(at) = line.find("Unknown {") else {
        return Some(format!("not an incomplete census (no Unknown): {line}"));
    };
    let fields = &line[at..];
    let field = |name: &str| {
        fields
            .find(&format!("{name}: "))
            .map(|i| &fields[i + name.len() + 2..])
            .map(|rest| rest.split([',', ' ', '}']).next().unwrap_or(""))
    };
    let pid = field("pid").and_then(|pid| pid.parse::<u64>().ok());
    let errno = field("errno").unwrap_or("");
    let gone = match errno {
        "Some(2)" => Some("ENOENT"),
        "Some(3)" => Some("ESRCH"),
        _ => None,
    };
    if let Some(gone) = gone {
        return Some(format!(
            "the census called a gone task ({gone}) incomplete, which its contract never does: \
             {line}"
        ));
    }
    if let Some(pid) = pid.filter(|pid| own.contains(pid)) {
        return Some(format!(
            "the census could not read pid {pid}, this fixture's own agent or reaped child, \
             which it can always read or find gone: {line}"
        ));
    }
    if pid.is_none() {
        return Some(format!("a census line with no pid: {line}"));
    }
    None
}

fn burst(trial: usize) -> Vec<u8> {
    let mut bytes = format!("\x1b[?2004hREAPED-CHILD-{trial:04}-").into_bytes();
    bytes.extend(std::iter::repeat_n(b'X', 32 * 1024));
    bytes.extend_from_slice(format!("-END-{trial:04}\x1b[?2026h").as_bytes());
    bytes
}

/// The reaped-child trials, over all [`LANES`].
const TRIALS: usize = 1000;

/// How many fixtures share the trials, each on a thread with its own daemon,
/// pane, reader and capture. A frontier costs the daemon a census that reads
/// every process's `/proc/<pid>/stat`: 20-40 ms on an idle box with 700
/// processes and 150-300 ms with 64 CPU spinners on its 16 CPUs, most of a
/// trial there, so 1,000 in a row outran nextest's 180 s.
const LANES: usize = 8;

fn trials(check_frontier: bool) {
    let start = Instant::now();
    let test = std::thread::current();
    let asked_again: usize = std::thread::scope(|scope| {
        let lanes: Vec<_> = (0..LANES)
            .map(|lane| {
                // Named for the test, which the harness's reports read.
                std::thread::Builder::new()
                    .name(test.name().unwrap_or_default().to_string())
                    .spawn_scoped(scope, move || lane_trials(lane, check_frontier))
                    .unwrap()
            })
            .collect();
        lanes
            .into_iter()
            .map(|lane| {
                lane.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .sum()
    });
    eprintln!(
        "{TRIALS} reaped-child split-write trials over {LANES} lanes, \
         frontier={check_frontier}: {:?}, {asked_again} asked again after the census",
        start.elapsed(),
    );
}

/// Every [`LANES`]th trial from `lane` on, one after another in one fixture,
/// then the exact comparison of its raw capture. Returns how often a frontier
/// was asked again after a census that published it `missing`.
fn lane_trials(lane: usize, check_frontier: bool) -> usize {
    let mut fixture = Fixture::start(false);
    if check_frontier {
        let initial = fixture.enqueue();
        assert_eq!(
            fixture.taken(&initial),
            0,
            "quiet empty master starts at offset zero"
        );
    }
    let mut expected = Vec::new();
    for trial in (lane..TRIALS).step_by(LANES) {
        let data = burst(trial);
        let reaped = fixture.agent.command("burst", &data);
        assert_eq!(
            reaped["status"], 0,
            "child reaped after all three split writes"
        );
        assert_eq!(reaped["count"], data.len());
        if let Some(child) = reaped["child"].as_u64() {
            fixture.own.borrow_mut().insert(child);
        }
        expected.extend_from_slice(&data);
        if check_frontier {
            let request = fixture.enqueue(); // strictly after waitpid, not a timer
            let offset = fixture.taken(&request);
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
        "lane {lane}: raw master capture differs: actual length {}, expected {}, first mismatch \
         {:?}",
        actual.len(),
        expected.len(),
        actual.iter().zip(&expected).position(|(a, b)| a != b)
    );
    fixture.census_misses.get()
}

/// Scenario: Ask eight quiet synthetic panes, each in its own daemon, for their frontiers, then share 1,000 trials between them, each reaping a child that writes more than the line-discipline buffer in three split writes. Each request follows its child's reap and must place every byte its pane captured behind its offset, with an exact raw master-stream comparison per pane after a final capture barrier.
#[spec("inbox/probe/062")]
#[test]
fn probe_062_reaped_split_bursts_are_behind_the_reader_frontier() {
    trials(true);
}

/// Scenario: Run the same 1,000 reaped-child, large split-write trials in the same eight panes through the existing master reader without requesting a frontier. Compare every output byte of each pane after a final capture barrier and report the fixture loop's time; this is a fixture and runtime-budget control, not frontier evidence.
#[spec("inbox/probe/062")]
#[test]
fn probe_062_burst_fixture_and_capture_control() {
    trials(false);
}

/// Scenario: Pause each zero-poll attempt and let a foreign slave writer fill the master until its actual write returns EAGAIN. Three nonempty attempts must keep the request pending; when that writer stops adding bytes, the original request must settle after the reader drains, without another wake.
#[spec("inbox/probe/062")]
#[test]
fn probe_062_a_backpressured_foreign_writer_delays_the_frontier() {
    let mut fixture = Fixture::start(true);
    let listen = listener(&fixture.daemon.home, "writer");
    let spawned = fixture.agent.command("retain", b"");
    let mut foreign = Peer::accept(&listen, true);
    assert_eq!(foreign.ready["pid"], spawned["writer"]);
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
    let offset = fixture.taken(&request);
    let barrier = b"FOREIGN-WRITER-STOPPED-CAPTURE-BARRIER";
    fixture.agent.command("write", barrier);
    fixture.capture.through(barrier);
    assert_eq!(
        offset as usize + barrier.len(),
        fixture.capture.len(),
        "frontier follows every actually written foreign byte"
    );
}

/// [`census_line_refusal`] on the line the daemon logs, built from the real
/// `Holders` value it formats: what a regression in `master_holders`' `gone`
/// classification would print (a gone task as `Unknown` with `ENOENT` or
/// `ESRCH`), a census stuck on one of the fixture's own processes, and a
/// holder that is not the daemon's own `ps` child are refused, so the frontier
/// test fails on them instead of asking again; a spent budget, an unreadable
/// foreign task and that `ps` child stay retries.
#[test]
fn census_line_refusal_tells_an_incomplete_census_from_a_misclassified_one() {
    use dot_agent_deck::composer_probe::master_holders::Holders;
    let line = |holders: Holders| {
        format!("WARN composer_frontier: {CENSUS_MISSING} generation=1 holders={holders:?}")
    };
    let unknown = |pid, step, errno| Holders::Unknown { pid, step, errno };
    let own: std::collections::HashSet<u64> = [4100, 4101].into_iter().collect();
    let samplers: std::collections::HashSet<u64> = [4100, 5000].into_iter().collect();
    for (holders, refused) in [
        (unknown(0, "budget", None), false),
        (unknown(9000, "fd", Some(libc::EACCES)), false),
        (unknown(9000, "status", Some(libc::EIO)), false),
        (unknown(9000, "stat", Some(libc::ENOENT)), true),
        (unknown(9000, "fd", Some(libc::ESRCH)), true),
        (unknown(4101, "fd", Some(libc::EACCES)), true),
        (Holders::Other(9000), true),
        (Holders::Other(4100), true),
        (Holders::Other(5000), false),
    ] {
        let line = line(holders);
        assert_eq!(
            census_line_refusal(&line, &own, &samplers).is_some(),
            refused,
            "{line}: {:?}",
            census_line_refusal(&line, &own, &samplers)
        );
    }
}
