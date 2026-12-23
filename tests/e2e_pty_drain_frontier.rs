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
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// How long one trial asks again for a frontier that a cause
/// [`census_line_refusal`] allows keeps missing (see
/// [`Fixture::missing_cause`]).
const FOREIGN_PATIENCE: Duration = Duration::from_secs(30);
/// The most of the [`TRIALS`], over all lanes, whose frontier may be asked
/// for again: such a trial no longer asks right after its reap, so a run
/// needs most of its trials without one. How often one trial asks is bounded
/// by [`FOREIGN_PATIENCE`] instead, so a process that lives a few seconds
/// counts once a lane.
const MAX_TRIALS_ASKED_AGAIN: usize = 100;

struct Fixture {
    capture: WireCapture,
    agent: Peer,
    daemon: common::DaemonProc,
    generation: u64,
    gate: PathBuf,
    /// The daemon's frontier log, which says why a frontier was missing.
    log: PathBuf,
    /// How many [`CENSUS_MISSING`] lines of `log` are accounted for.
    census_missing_seen: Cell<usize>,
    /// The agent and every child it reaped. A census can always read them,
    /// or find them gone, so none of them is ever the reason a frontier may
    /// be missing.
    own: RefCell<HashSet<u32>>,
    /// The daemon, the agent and their descendants, recorded while they
    /// lived ([`Self::record_ours`]), so one that has exited by the time the
    /// census names it still reads as this fixture's.
    recorded: RefCell<HashSet<u32>>,
    /// What each of the daemon's `ps` children recorded ([`recording_ps`]).
    samplers: PathBuf,
    /// Holds `log`'s directory; declared last, so it outlives the daemon.
    _logs: tempfile::TempDir,
}

/// The daemon's warning, before a frontier is published, that its census of
/// the master's holders found one or couldn't complete; the frontier is then
/// `missing` (`src/agent_pty_frontier.rs`, `zero_step`).
const CENSUS_MISSING: &str = "another process may hold the master; the frontier is missing";

/// Put a `ps` in `dir` that records itself in the returned file, then runs the
/// real one. The daemon runs `ps` twice a second while a pane is live
/// (its shell-activity monitor), and until that child's `exec` it has the
/// daemon's descriptors, the master among them: a census in that gap finds a
/// real holder, as it should, and the frontier is `missing`. The pid is the
/// same on both sides of the `exec`, so the pid on record says which found
/// holders were that child and not something else with the master. It can't
/// say that the child let go of the master at its `exec`, so the record also
/// lists the descriptors the child has after it, which [`sampler_pid`]
/// refuses when one is a pty master or when the listing isn't whole.
///
/// A record is one line, written at once: the pid, `ls`'s exit status, and
/// `ls -l` of the child's own `/proc/<pid>/fd`, its whitespace folded. `ls`
/// writes to a file first: inside `$(...)` it would race the shell closing its
/// end of that pipe, and fail on a descriptor that went away.
fn recording_ps(dir: &std::path::Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|entry| entry.join("ps"))
        .find(|path| path.is_file())
        .expect("a `ps` on PATH, which the daemon runs");
    let records = dir.join("ps-records");
    let ps = dir.join("ps");
    std::fs::write(
        &ps,
        format!(
            "#!/bin/sh\nset -f\nrecords={}\nls -l /proc/$$/fd > \"$records.$$\"\nstatus=$?\n\
             echo $$ $status $(cat \"$records.$$\") >> \"$records\"\nexec {} \"$@\"\n",
            quote(&records),
            quote(&real)
        ),
    )
    .unwrap();
    std::fs::set_permissions(&ps, std::fs::Permissions::from_mode(0o755)).unwrap();
    records
}

/// The pid in a [`recording_ps`] record, or why the record doesn't show that
/// this `ps` child has no pty master after its `exec`: a descriptor open on a
/// `ptmx`, or a listing that failed or lacks the standard descriptors every
/// `ps` child is started with, which is no listing to read as clean.
fn sampler_pid(record: &str) -> Result<u32, String> {
    let fields: Vec<_> = record.split_whitespace().collect();
    let pid = fields.first().and_then(|pid| pid.parse().ok());
    let pid = pid.ok_or_else(|| format!("a `ps` child's record has no pid: {record:?}"))?;
    if fields.get(1) != Some(&"0") {
        return Err(format!(
            "`ps` child {pid} could not list its descriptors: {record:?}"
        ));
    }
    let open: Vec<_> = fields
        .windows(3)
        .filter(|link| link[1] == "->")
        .map(|link| (link[0], link[2]))
        .collect();
    if let Some((fd, _)) = open.iter().find(|(_, target)| target.ends_with("/ptmx")) {
        return Err(format!(
            "`ps` child {pid} still has a pty master after its `exec`, on descriptor {fd}: \
             {record:?}"
        ));
    }
    if let Some(fd) = ["0", "1", "2"]
        .iter()
        .find(|fd| !open.iter().any(|(listed, _)| listed == *fd))
    {
        return Err(format!(
            "`ps` child {pid}'s listing lacks descriptor {fd}, so it isn't whole: {record:?}"
        ));
    }
    Ok(pid)
}

impl Fixture {
    fn start(gated: bool) -> Self {
        // The gate directory is test-owned and lives until after the daemon.
        // The tracing log records why a frontier was missing: the census of
        // the master's holders warns under the `composer_frontier` target,
        // which the default filter's `error` floor would drop.
        let logs = common::harness_tempdir().expect("frontier log dir");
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
                ("RUST_LOG", "composer_frontier=debug"),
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
        let own = agent.ready["pid"]
            .as_u64()
            .map(|pid| pid as u32)
            .into_iter()
            .collect();
        Self {
            capture,
            agent,
            daemon,
            generation,
            gate,
            own: RefCell::new(own),
            recorded: RefCell::new(HashSet::new()),
            log,
            samplers,
            census_missing_seen: Cell::new(0),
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

    /// The daemon's frontier lines: why a frontier was missing.
    fn frontier_log(&self) -> String {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains("composer_frontier"))
            .collect::<Vec<_>>()
            .join("\n")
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

    /// [`Self::settled`] for a trial, which must be taken. A frontier is
    /// `missing` legitimately in two cases, both of which a loaded machine
    /// produces and production publishes as `missing` by design
    /// (`src/composer_probe/master_holders.rs`). The census of the master's
    /// holders, which reads every process started since the spawn,
    /// machine-wide, couldn't complete: more tasks than its budget, or a
    /// same-user process it may not read, such as one that made itself
    /// non-dumpable (the fast tier's
    /// `a_non_dumpable_process_of_the_own_user_is_read_as_that_user` does).
    /// Or it found the daemon's own `ps` child before its `exec`
    /// ([`recording_ps`]); one that still has a pty master after its `exec`
    /// fails instead ([`sampler_pid`]). Such a frontier is asked for again,
    /// still after the same reap, so the next request must place every byte
    /// behind its offset just the same. Any other missing frontier fails
    /// ([`census_line_refusal`]). Returns the offset and how many times it
    /// was asked again.
    fn taken_past_foreign(&self, first: Value) -> (u64, usize) {
        let deadline = Instant::now() + common::load_scaled(FOREIGN_PATIENCE);
        let mut request = first;
        let mut again = 0;
        loop {
            let state = match self.settled(&request) {
                Ok(offset) => return (offset, again),
                Err(state) => state,
            };
            let cause = self.missing_cause().unwrap_or_else(|why| {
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

    /// Why the frontier that just went missing did, when every census line
    /// not yet accounted for is one to ask again after
    /// ([`census_line_refusal`]); `Err` with the reason otherwise. Accounts
    /// for every line read. The daemon writes the line, synchronously, before
    /// it settles the request, so a `missing` status already has its line.
    fn missing_cause(&self) -> Result<String, String> {
        let log = self.frontier_log();
        let lines: Vec<&str> = log.lines().filter(|l| l.contains(CENSUS_MISSING)).collect();
        let new = &lines[self.census_missing_seen.get().min(lines.len())..];
        self.census_missing_seen.set(lines.len());
        if new.is_empty() {
            return Err("the census logged no reason for it".into());
        }
        let own = self.own.borrow();
        for holder in new.iter().filter_map(|line| census_holder(line)) {
            // Found before its `exec`, so it may not have recorded itself yet.
            if !own.contains(&holder) {
                common::wait_until(WAIT, || {
                    self.sampler_pids()
                        .map_or(true, |samplers| samplers.contains(&holder))
                });
            }
        }
        let samplers = self.sampler_pids()?;
        if let Some(why) = new
            .iter()
            .find_map(|line| census_line_refusal(line, &own, &samplers, |pid| self.ours(pid)))
        {
            return Err(why);
        }
        Ok(new
            .iter()
            .map(|line| line.split("holders=").nth(1).unwrap_or(line))
            .collect::<Vec<_>>()
            .join("; "))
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

    /// The `ps` children on record, by pid, or why one of them is not a child
    /// that let go of the master at its `exec` ([`sampler_pid`]).
    fn sampler_pids(&self) -> Result<HashSet<u32>, String> {
        std::fs::read_to_string(&self.samplers)
            .unwrap_or_default()
            .split_inclusive('\n')
            .filter_map(|line| line.strip_suffix('\n'))
            .map(sampler_pid)
            .collect()
    }

    /// Every `ps` child so far, whether or not a census found it, let go of
    /// the master at its `exec`; and there was one, so the daemon does run the
    /// `ps` that records itself.
    fn assert_samplers_let_go(&self) {
        let recorded = common::wait_until(WAIT, || {
            self.sampler_pids().map_or(true, |pids| !pids.is_empty())
        });
        if let Err(why) = self.sampler_pids() {
            panic!("{why}");
        }
        assert!(recorded, "the daemon ran no `ps` that recorded itself");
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
fn census_holder(line: &str) -> Option<u32> {
    let (_, rest) = line.split_once("Other(")?;
    rest.split(')').next()?.parse().ok()
}

/// Why census warning `line` is not one to ask again after, or `None` when
/// it is: a genuinely incomplete reading, or one that found a `ps` child of
/// the daemon's (`samplers`) before its `exec`. The daemon logs the census as
/// `holders=Unknown { pid: <pid>, step: "<step>", errno: <Some(n)|None> }`.
/// Only `Unknown` is incomplete: `Other` found a holder. By
/// `master_holders`' contract a task, process or descriptor that went away
/// (`ENOENT`, `ESRCH`) holds nothing and is never `Unknown`, so one means the
/// census misclassified; and this fixture's own processes (`own`, and `ours`:
/// the daemon, the agent and their descendants) it can always read or find
/// gone. A spent budget, or a process outside the fixture it can't read, is a
/// census that couldn't complete on a busy machine.
fn census_line_refusal(
    line: &str,
    own: &HashSet<u32>,
    samplers: &HashSet<u32>,
    ours: impl Fn(u32) -> bool,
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
            .unwrap_or("")
    };
    let step = field("step").trim_matches('"');
    if step == "budget" {
        return None;
    }
    if !matches!(step, "fd" | "stat" | "status" | "task") {
        return Some(format!("not a process the census couldn't read: {line}"));
    }
    let gone = match field("errno") {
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
    let Ok(pid) = field("pid").parse::<u32>() else {
        return Some(format!("a census line with no pid: {line}"));
    };
    (own.contains(&pid) || ours(pid)).then(|| {
        format!(
            "the census could not read pid {pid}, one of this fixture's own processes, which it \
             can always read or find gone: {line}"
        )
    })
}

/// `pid`'s parent, from `/proc/<pid>/stat`, or `None` once it is gone.
fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(1)?.parse::<u32>().ok()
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
    let trials_asked_again = AtomicUsize::new(0);
    let trials_again = &trials_asked_again;
    let asked_again: usize = std::thread::scope(|scope| {
        let lanes: Vec<_> = (0..LANES)
            .map(|lane| {
                // Named for the test, which the harness's reports read.
                std::thread::Builder::new()
                    .name(test.name().unwrap_or_default().to_string())
                    .spawn_scoped(scope, move || {
                        lane_trials(lane, check_frontier, trials_again)
                    })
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
         frontier={check_frontier}: {:?}; trials that asked again after the census: {} \
         ({asked_again} asks)",
        start.elapsed(),
        trials_asked_again.load(Ordering::Relaxed),
    );
}

/// Every [`LANES`]th trial from `lane` on, one after another in one fixture,
/// then the exact comparison of its raw capture. Returns how often a frontier
/// was asked again after a census that published it `missing`; the trials that
/// asked again are counted in `trials_asked_again`, over all lanes.
fn lane_trials(lane: usize, check_frontier: bool, trials_asked_again: &AtomicUsize) -> usize {
    let mut fixture = Fixture::start(false);
    let mut asked_again = 0;
    if check_frontier {
        fixture.record_ours();
        let initial = fixture.enqueue();
        let (offset, again) = fixture.taken_past_foreign(initial);
        asked_again += again;
        assert_eq!(offset, 0, "quiet empty master starts at offset zero");
    }
    let mut expected = Vec::new();
    for trial in (lane..TRIALS).step_by(LANES) {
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
        if let Some(child) = reaped["child"].as_u64() {
            fixture.own.borrow_mut().insert(child as u32);
        }
        expected.extend_from_slice(&data);
        if check_frontier {
            let request = fixture.enqueue(); // strictly after waitpid, not a timer
            let (offset, again) = fixture.taken_past_foreign(request);
            asked_again += again;
            if again > 0 {
                let trials = trials_asked_again.fetch_add(1, Ordering::Relaxed) + 1;
                assert!(
                    trials <= MAX_TRIALS_ASKED_AGAIN,
                    "trial {trial}: {trials} trials asked again after the census, more than \
                     {MAX_TRIALS_ASKED_AGAIN}:\n{}",
                    fixture.frontier_log()
                );
            }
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
    fixture.assert_samplers_let_go();
    asked_again
}

/// Scenario: Ask eight quiet synthetic panes, each in its own daemon, for their frontiers, then share 1,000 trials between them, each reaping a child that writes more than the line-discipline buffer in three split writes. Each request follows its child's reap and must place every byte its pane captured behind its offset, with an exact raw master-stream comparison per pane after a final capture barrier. A frontier the deck leaves missing because of a process elsewhere on the machine that it can't read, or of its own `ps` child just started, is asked for again after the same reap; any other missing frontier fails. Each daemon's own `ps` children list their open descriptors, and the test fails if one still has a pty master or its listing isn't whole.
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
        let cause = fixture.missing_cause().unwrap_or_else(|why| {
            panic!(
                "the census names a cause outside the fixture: {why}\n{}",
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
    fixture.assert_samplers_let_go();
}

/// Scenario: Run the same 1,000 reaped-child, large split-write trials in the same eight panes through the existing master reader without requesting a frontier. Compare every output byte of each pane after a final capture barrier and report the fixture loop's time; this is a fixture and runtime-budget control, not frontier evidence.
#[spec("inbox/probe/062")]
#[test]
fn probe_062_burst_fixture_and_capture_control() {
    trials(false);
}

/// Scenario: Pause each zero-poll attempt and let a foreign slave writer fill the master until its actual write returns EAGAIN. Three nonempty attempts must keep the request pending; when that writer stops adding bytes, the original request must settle after the reader drains, without another wake. When the deck leaves it missing because of a process elsewhere on the machine that it can't read, or of its own `ps` child just started, the whole case runs again.
#[spec("inbox/probe/062")]
#[test]
fn probe_062_a_backpressured_foreign_writer_delays_the_frontier() {
    // The census can leave the original request missing for a cause
    // outside the reader (`Fixture::missing_cause`); a new request would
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
/// for a cause outside the reader.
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
            return Err(fixture.missing_cause().unwrap_or_else(|why| {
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
    fixture.assert_samplers_let_go();
    Ok(())
}

/// [`census_line_refusal`] on the line the daemon logs, built from the real
/// `Holders` value it formats: what a regression in `master_holders`' `gone`
/// classification would print (a gone task as `Unknown` with `ENOENT` or
/// `ESRCH`), a census stuck on one of the fixture's own processes or the
/// daemon's descendants, one that couldn't list the processes at all, and a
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
    let own: HashSet<u32> = [4100, 4101].into_iter().collect();
    let samplers: HashSet<u32> = [4100, 5000].into_iter().collect();
    let ours = |pid| pid == 4200; // a descendant of the daemon
    for (holders, refused) in [
        (unknown(0, "budget", None), false),
        (unknown(9000, "fd", Some(libc::EACCES)), false),
        (unknown(9000, "status", Some(libc::EIO)), false),
        (unknown(9000, "stat", Some(libc::ENOENT)), true),
        (unknown(9000, "fd", Some(libc::ESRCH)), true),
        (unknown(4101, "fd", Some(libc::EACCES)), true),
        (unknown(4200, "fd", Some(libc::EACCES)), true),
        (unknown(0, "proc", Some(libc::EIO)), true),
        (Holders::Other(9000), true),
        (Holders::Other(4100), true),
        (Holders::Other(5000), false),
    ] {
        let line = line(holders);
        assert_eq!(
            census_line_refusal(&line, &own, &samplers, ours).is_some(),
            refused,
            "{line}: {:?}",
            census_line_refusal(&line, &own, &samplers, ours)
        );
    }
}

/// [`sampler_pid`] on records in the form [`recording_ps`]'s script writes: it
/// takes the pid only from a whole listing without a pty master. One with the
/// master, one that failed, an empty one, one cut short and an empty record
/// are each refused, so none is read as a `ps` child that let go of it.
#[test]
fn sampler_pid_refuses_a_master_after_exec_and_a_listing_that_is_not_whole() {
    let link = |fd: u8, to: &str| format!(" lrwx------ 1 dev dev 64 Dec 20 09:33 {fd} -> {to}");
    let stdio = link(0, "/dev/null") + &link(1, "pipe:[71]") + &link(2, "pipe:[72]");
    let script = link(10, "/var/tmp/logs/ps");
    assert_eq!(
        sampler_pid(&format!("5000 0 total 0{stdio}{script}")),
        Ok(5000)
    );
    for (record, why) in [
        (
            format!("5000 0 total 0{stdio}{}{script}", link(9, "/dev/ptmx")),
            "still has a pty master",
        ),
        (
            format!("5000 0 total 0{stdio}{}", link(9, "/dev/pts/ptmx")),
            "still has a pty master",
        ),
        (
            format!("5000 2 total 0{stdio}"),
            "could not list its descriptors",
        ),
        ("5000 2".into(), "could not list its descriptors"),
        ("5000".into(), "could not list its descriptors"),
        ("5000 0".into(), "lacks descriptor 0"),
        ("5000 0 total 0".into(), "lacks descriptor 0"),
        (
            format!("5000 0 total 0{}", link(0, "/dev/null")),
            "lacks descriptor 1",
        ),
        (String::new(), "has no pid"),
    ] {
        let refused = sampler_pid(&record).expect_err(&record);
        assert!(refused.contains(why), "{refused}");
    }
}
