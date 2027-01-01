//! The half of a run that executes INSIDE the namespace: the daemon, both TUIs
//! and every deck CLI call are started from here, each client only after the
//! pre-connect assertion has held.
//!
//! The outer half (`outer.rs`) builds the inputs, creates the sandbox, starts
//! `bwrap` with this binary as its command and answers the host-side half of
//! each pre-connect check over [`crate::ctl`]. This half proves its own
//! namespace, drives CLAUDE.md rule 12's scenario, tears it down by verified identity,
//! and hands its evidence back as JSON.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};
use std::time::{Duration, Instant};

use crate::capture::{Session as CaptureSession, shell_word};
use crate::isolation::{self, Plan};
use crate::outer::epoch_secs;
use crate::proc::{self, Identity, Mismatch, SandboxProcess, Terminated};
use crate::pty;
use crate::report::{Evidence, PartOp, RunVerdict, Verdict};
use crate::sandbox::{self, Direction, EndpointMatrix, EndpointMode, Sandbox};
use crate::{ctl, probes};

/// How long to wait for the deck to paint its first frame, for the mismatch
/// prompt, for a modal's first paint (the directory picker, the new-pane form,
/// the quit dialog), and for an orchestration to come up. Generous because this
/// box is shared and a run competing with three dispatched units is the normal
/// case. A wait returns as soon as its state appears, so the margin costs a
/// passing run nothing.
pub(crate) const UI_TIMEOUT: Duration = Duration::from_secs(90);
/// How long to wait for a single keystroke's consequence.
pub(crate) const STEP_TIMEOUT: Duration = Duration::from_secs(30);
/// How long to wait for the daemon's own state to catch up with a CLI call.
pub(crate) const DAEMON_TIMEOUT: Duration = Duration::from_secs(45);
/// Settle pause between a key and the next one, where the deck has to redraw in
/// between and there is nothing specific to poll for.
pub(crate) const SETTLE: Duration = Duration::from_millis(400);

/// The button the deck's footer draws only in command mode — [`footer_mode`]'s
/// second spelling of it. Either TUI can be the one focusing (forward: the branch;
/// reverse: the previous release), and #1045 renamed the button from "New
/// Pane" to "New Agent", so both spellings count.
const COMMAND_MODE_BUTTONS: [&str; 2] = ["[New Agent Ctrl+N]", "[New Pane Ctrl+N]"];
/// The deck's own experimental-flag label, drawn alone on the screen's last
/// row below the footer — see [`footer_mode`].
const EXPERIMENTAL_LABEL: &str = "experimental: on";
/// The status line a release's TUI paints when `Ctrl+E` toggles its
/// command-entry lock, naming the state the press left it in — see
/// [`entry_lock`]. The lock (PRD #393) shipped behind the experimental flag in
/// the releases after v0.35.8 up to v0.51.6 and was removed in issue #445, so only a PREVIOUS
/// release's TUI can paint these; the branch TUI has no lock.
const ENTRY_UNLOCKED: &str = "Pane entry: unlocked";
const ENTRY_LOCKED: &str = "Pane entry: locked";
/// What a lock-bearing release's TUI paints instead of forwarding a keystroke
/// into a locked worker pane.
pub(crate) const ENTRY_REFUSED: &str = "Pane locked — Ctrl+d then Ctrl+e to unlock";
/// How long the daemon gets after its one SIGTERM. Well past its 3 s agent
/// grace (`AGENT_TERMINATE_GRACE`).
pub(crate) const DAEMON_GRACE: Duration = Duration::from_secs(20);

pub(crate) const ROLE_ORCHESTRATOR: &str = "orchestrator";
pub(crate) const ROLE_CODER: &str = "coder";
pub(crate) const ROLE_REVIEWER: &str = "reviewer";

/// Why the inner half stopped early. The distinction decides the verdict: a
/// scenario that broke down is a FAIL (the branch and the release did not
/// interoperate, or the scenario could not be stood up — the run log says
/// which), while an isolation check that failed or could not be evaluated voids
/// the run as INCOMPLETE, because nothing measured inside a namespace that did
/// not hold is a measurement of the branch.
#[derive(Debug)]
pub(crate) enum Abort {
    Scenario(String),
    Isolation(String),
}

impl From<String> for Abort {
    fn from(s: String) -> Self {
        Abort::Scenario(s)
    }
}

impl From<&str> for Abort {
    fn from(s: &str) -> Self {
        Abort::Scenario(s.to_string())
    }
}

pub(crate) fn iso(msg: impl Into<String>) -> Abort {
    Abort::Isolation(msg.into())
}

/// Entry point for `xtask-cross-version --inner-plan <path>`.
pub fn main(plan_path: &Path) -> ExitCode {
    let plan: Plan = match std::fs::read_to_string(plan_path)
        .map_err(|e| format!("read {}: {e}", plan_path.display()))
        .and_then(|s| serde_json::from_str(&s).map_err(|e| format!("parse plan: {e}")))
    {
        Ok(p) => p,
        Err(e) => {
            eprintln!("xver (inner): {e}");
            return ExitCode::FAILURE;
        }
    };
    let sb = plan.sandbox();
    let mut ev = Evidence::default();
    let mut ctl = ctl::Client::new();
    match body(&plan, &sb, &mut ctl, &mut ev) {
        Ok(()) => {}
        Err(Abort::Isolation(m)) => {
            ev.step(format!(
                "RUN ABORTED by an isolation check, before the next client connected: {m}"
            ));
            ev.isolation_failed(m);
        }
        Err(Abort::Scenario(m)) => {
            ev.step(format!("RUN ABORTED: {m}"));
            ev.tell("aborted", "the run did not complete", Verdict::Fail, m);
        }
    }
    let json = match serde_json::to_string_pretty(&ev) {
        Ok(j) => j,
        Err(e) => {
            eprintln!("xver (inner): serialise evidence: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = std::fs::write(sb.inner_evidence(), json) {
        eprintln!("xver (inner): write {}: {e}", sb.inner_evidence().display());
        return ExitCode::FAILURE;
    }
    if ev.verdict() == RunVerdict::Pass {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn body(plan: &Plan, sb: &Sandbox, ctl: &mut ctl::Client, ev: &mut Evidence) -> Result<(), Abort> {
    println!("xver (inner): prove the namespace");
    let mnt = proc::namespace("self", "mnt").ok_or_else(|| iso("cannot read /proc/self/ns/mnt"))?;
    let pid_ns =
        proc::namespace("self", "pid").ok_or_else(|| iso("cannot read /proc/self/ns/pid"))?;
    let net_ns =
        proc::namespace("self", "net").ok_or_else(|| iso("cannot read /proc/self/ns/net"))?;
    ctl.request(&format!("ns {mnt} {pid_ns} {net_ns}"))
        .map_err(|e| iso(format!("the outer half rejected this namespace: {e}")))?;
    for note in isolation::check_namespace(plan, &mnt).map_err(iso)? {
        ev.isolated(note);
    }

    // This process's own environment is what bwrap handed over. It must be the
    // plan's, entry for entry: that is what proves `--clearenv` held and
    // nothing of the caller's reached inside. bwrap adds exactly one entry of
    // its own after `--chdir` — `PWD`, set to the chdir target — which is
    // accepted only with that value. It goes no further: every deck process
    // is spawned with `env_clear` and the plan's entries alone.
    let mut own: Vec<(String, String)> = std::env::vars().collect();
    let root = sb.root.display().to_string();
    if let Some(pos) = own.iter().position(|(k, _)| k == "PWD") {
        if own[pos].1 != root {
            return Err(iso(format!(
                "bwrap's `PWD` is {:?}, not its --chdir target {root:?}",
                own[pos].1
            )));
        }
        own.remove(pos);
        ev.isolated(format!(
            "bwrap added one entry of its own to the inner half's environment, `PWD={root}` \
             (its --chdir target); it is not passed to any deck process"
        ));
    }
    own.sort();
    let mut want = plan.env.clone();
    want.sort();
    if own != want {
        let own_keys: Vec<&String> = own.iter().map(|(k, _)| k).collect();
        let want_keys: Vec<&String> = want.iter().map(|(k, _)| k).collect();
        let extra: Vec<_> = own_keys.iter().filter(|k| !want_keys.contains(k)).collect();
        let missing: Vec<_> = want_keys.iter().filter(|k| !own_keys.contains(k)).collect();
        return Err(iso(format!(
            "the inner half's environment is not exactly the plan's: extra {extra:?}, missing \
             {missing:?} (values are not printed)"
        )));
    }
    sandbox::check_env(&plan.env, sb, plan.env_spec(), &plan.extra_env).map_err(iso)?;
    ev.isolated(format!(
        "the inner half's own environment is exactly the plan's {} allowlisted entries — \
         `--clearenv` held, and nothing of the caller's environment reached inside",
        plan.env.len()
    ));
    sandbox::verify_project(sb, &plan.fixture).map_err(iso)?;
    ev.isolated(format!(
        "`{}` is a regular file owned by this uid, so the deck's cwd-ancestor config walk stops \
         at the sandbox; `{}` is a directory, so the project is a standalone repository",
        sandbox::project_config(sb).display(),
        sb.project.join(".git").display()
    ));
    for m in &plan.matrices {
        sandbox::check_socket_path_lengths(m)?;
    }

    let old_bin = sb.old_bin();
    let new_bin = sb.new_bin(plan.direction);
    // The old binary's first execution anywhere in the run, and it is here:
    // the outer half only compared its SHA-256 with the release's published
    // `checksums.txt`. Running it inside means that even an asset that matched
    // a hostile release's checksum does its first thing in this namespace.
    let reported = output_ok(
        deck(&old_bin, &plan.env, &sb.project, &["--version"])?,
        "old binary --version",
    )?;
    let reported = reported.trim();
    match &plan.old_version {
        Some(want) if reported != want => {
            return Err(Abort::Scenario(format!(
                "the {} binary reports {reported:?} from `--version`, not exactly {want:?} — \
                 refusing to run a cross-version check against an unknown build",
                plan.previous
            )));
        }
        Some(_) => ev.preflight.push(format!(
            "old binary `--version` ran INSIDE the namespace (PID namespace {pid_ns}, the run's \
             allowlisted environment) and reported `{reported}`, exactly release {}'s version",
            plan.previous
        )),
        None => ev.preflight.push(format!(
            "old binary `--version` ran INSIDE the namespace (PID namespace {pid_ns}, the run's \
             allowlisted environment) and reported `{reported}`; `--old-binary`, so recorded and \
             not enforced"
        )),
    }
    // `daemon hello` is a static print that connects to nothing; it still runs
    // here, with the run's environment, so no deck process in a run ever sees
    // the caller's.
    ev.old_hello = output_ok(
        deck(&old_bin, &plan.env, &sb.project, &["daemon", "hello"])?,
        "old daemon hello",
    )?;
    ev.new_hello = output_ok(
        deck(&new_bin, &plan.env, &sb.project, &["daemon", "hello"])?,
        "branch daemon hello",
    )?;
    println!("  · old {}", ev.old_hello.trim());
    println!("  · new {}", ev.new_hello.trim());
    for note in compare_hellos(&ev.old_hello, &ev.new_hello)? {
        ev.preflight.push(note);
    }

    let cast = Cast::for_plan(plan, sb);
    drive(plan, sb, ctl, &mnt, &cast, ev)
}

fn output_ok(out: Output, what: &str) -> Result<String, Abort> {
    if !out.status.success() {
        return Err(Abort::Scenario(format!(
            "{what} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

// ---------------------------------------------------------------------------
// The pre-connect assertion
// ---------------------------------------------------------------------------

/// A daemon this run did not start but has measured and identified: in a
/// reverse run, the one the previous release's client lazy-spawns when it
/// cannot find the branch daemon. Recorded so the pre-connect assertion can
/// account for its listeners by identity rather than refuse every later client,
/// and so teardown can stop it by that identity.
#[derive(Clone, Debug)]
pub struct SecondDaemon {
    pub identity: Identity,
    /// The endpoints its listeners are bound to.
    pub paths: Vec<PathBuf>,
}

/// Everything the pre-connect assertion needs, and the tally of how often it
/// held.
pub(crate) struct Guard<'a> {
    pub plan: &'a Plan,
    pub sb: &'a Sandbox,
    recorded_mnt: String,
    pub daemon: Identity,
    /// The endpoint matrix selected once the daemon was up (see
    /// [`EndpointMatrix::candidates`]).
    pub matrix: EndpointMatrix,
    pub second: RefCell<Option<SecondDaemon>>,
    ctl: RefCell<&'a mut ctl::Client>,
    counts: RefCell<BTreeMap<String, usize>>,
}

impl Guard<'_> {
    /// Run immediately before every deck client process is spawned, and before
    /// every deck command is typed into a pane. The harness's own clients are
    /// spawned directly, with no shell between the last check and their
    /// `execve`, and with exactly the environment checked here. A command typed
    /// into a pane is different on both counts: the pane's stand-in shell starts
    /// it, with the environment the daemon gave that pane — the daemon's own,
    /// verified against the plan as part of its identity, plus the deck's pane
    /// variables — so the environment half of this check covers it only through
    /// the daemon's.
    ///
    /// Any failure aborts before the client exists. What a failure CANNOT do is
    /// let a client fall through to a host endpoint, and that does not depend on
    /// this check winning a race: `/tmp` and `/run/user/<uid>` are private
    /// mounts, and the client's environment names no host path, so even a
    /// client that finds the expected socket gone between this check and its
    /// connect — the TOCTOU window — can only resolve onward to another
    /// sandbox address. There it would lazy-spawn a daemon of its own inside
    /// the namespace, which tell 1's `Attach protocol listening` count and the
    /// next pre-connect's second-listener check both catch.
    ///
    /// A [`SecondDaemon`] the run has already measured and identified is the
    /// one exception to "every listener is the daemon's": its listeners are
    /// accepted only at the paths it was recorded on, and only while its own
    /// full identity still verifies.
    pub(crate) fn preconnect(
        &self,
        label: &str,
        client_env: &[(String, String)],
    ) -> Result<Vec<String>, Abort> {
        let plan = self.plan;
        isolation::check_namespace(plan, &self.recorded_mnt).map_err(iso)?;
        if client_env != plan.env.as_slice() {
            return Err(iso(format!(
                "{label}: the client environment is not the plan's"
            )));
        }
        sandbox::check_env(client_env, self.sb, plan.env_spec(), &plan.extra_env)
            .map_err(|e| iso(format!("{label}: {e}")))?;

        match self.daemon.verify() {
            Ok(()) => {}
            Err(Mismatch::Gone) => {
                return Err(Abort::Scenario(format!(
                    "{label}: the sandbox daemon (pid {}) is gone",
                    self.daemon.pid
                )));
            }
            Err(m) => {
                return Err(iso(format!(
                    "{label}: the sandbox daemon no longer matches its recorded identity: {m}"
                )));
            }
        }

        let listeners = proc::unix_listeners().map_err(|e| iso(format!("{label}: {e}")))?;
        let held =
            proc::socket_inodes(self.daemon.pid).map_err(|e| iso(format!("{label}: {e}")))?;
        let second = self.second.borrow().clone();
        let second_held = match &second {
            Some(s) => {
                s.identity.verify().map_err(|m| {
                    iso(format!(
                        "{label}: the recorded second daemon (pid {}) no longer matches its \
                         identity: {m}",
                        s.identity.pid
                    ))
                })?;
                proc::socket_inodes(s.identity.pid).map_err(|e| iso(format!("{label}: {e}")))?
            }
            None => Default::default(),
        };
        let mut details = Vec::new();
        for path in self.matrix.held() {
            let inodes = isolation::listening_inodes(&listeners, path);
            if inodes.is_empty() {
                return Err(Abort::Scenario(format!(
                    "{label}: nothing is listening at {} — refusing to start a client that would \
                     resolve onward from there",
                    path.display()
                )));
            }
            if let Some(stray) = inodes.iter().find(|i| !held.contains(i)) {
                return Err(Abort::Scenario(format!(
                    "{label}: {} has a listener (inode {stray}) that the sandbox daemon pid {} \
                     does not hold",
                    path.display(),
                    self.daemon.pid
                )));
            }
            let md = std::fs::symlink_metadata(path)
                .map_err(|e| iso(format!("{label}: lstat {}: {e}", path.display())))?;
            use std::os::unix::fs::{FileTypeExt, MetadataExt};
            if !md.file_type().is_socket() || md.uid() != plan.uid || md.mode() & 0o077 != 0 {
                return Err(iso(format!(
                    "{label}: {} is not an owner-only socket of uid {} (type socket={}, uid {}, \
                     mode {:o})",
                    path.display(),
                    plan.uid,
                    md.file_type().is_socket(),
                    md.uid(),
                    md.mode() & 0o7777
                )));
            }
            details.push(format!(
                "`{}` → listening inode(s) {inodes:?}, held by the sandbox daemon pid {} \
                 (`/proc/{}/fd`); socket, uid {}, mode {:o}",
                path.display(),
                self.daemon.pid,
                self.daemon.pid,
                md.uid(),
                md.mode() & 0o7777
            ));
        }
        let second_paths: Vec<PathBuf> =
            second.as_ref().map(|s| s.paths.clone()).unwrap_or_default();
        for path in self
            .matrix
            .absent
            .iter()
            .filter(|p| !second_paths.contains(p))
        {
            let on_disk = std::fs::symlink_metadata(path).is_ok();
            let listening = !isolation::listening_inodes(&listeners, path).is_empty();
            if on_disk || listening {
                return Err(Abort::Scenario(format!(
                    "{label}: {} must be ABSENT before a client connects, but it {}",
                    path.display(),
                    if listening {
                        "has a listener"
                    } else {
                        "exists"
                    }
                )));
            }
        }
        details.push(format!(
            "absent, as required (no file, no listener): {}",
            self.matrix
                .absent
                .iter()
                .filter(|p| !second_paths.contains(p))
                .map(|p| format!("`{}`", p.display()))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        if let Some(stray) = listeners.iter().find(|l| {
            !held.contains(&l.inode)
                && !(second_held.contains(&l.inode)
                    && second_paths.iter().any(|p| p.to_string_lossy() == l.path))
        }) {
            let owners = proc::owners_of(stray.inode).unwrap_or_default();
            return Err(Abort::Scenario(format!(
                "{label}: a listener this run did not start: `{}` (inode {}), held by {owners:?} — \
                 a second daemon inside the namespace",
                stray.path, stray.inode
            )));
        }
        if let Some(s) = &second {
            details.push(format!(
                "the recorded second daemon (pid {}) still verifies and its listeners are only at \
                 {:?}",
                s.identity.pid, s.paths
            ));
        }
        // A second daemon is only reachable if it LISTENS, and every listener
        // was just proven to be the daemon's — so that check, not a command
        // line count, is what rules one out. Command lines cannot tell them
        // apart anyway: with a lifetime cap set, the daemon forks (does not
        // exec) a reaper per pane (`arm_child_group_backstop`), which keeps the
        // daemon's exe, command line and environment and never listens.
        let forks: Vec<i32> = proc::pids()
            .map_err(|e| iso(format!("{label}: {e}")))?
            .into_iter()
            .filter(|p| {
                *p != self.daemon.pid && proc::cmdline(*p).is_some_and(|c| c == self.daemon.cmdline)
            })
            .collect();
        details.push(format!(
            "every listening Unix socket in the run's network namespace ({}) is held by the \
             sandbox daemon{}, so no other daemon is reachable; {} other process(es) share its \
             command line {forks:?}, which is what its per-pane lifetime-cap reapers look like \
             (forked, not exec'd) and none of them holds a listener the daemon does not",
            listeners.len(),
            if second.is_some() {
                " or by the recorded second daemon at its recorded paths"
            } else {
                ""
            },
            forks.len()
        ));

        self.ctl
            .borrow_mut()
            .request(&format!("preconnect {label}"))
            .map_err(|e| iso(format!("{label}: the outer half's host checks failed: {e}")))?;
        details.push(
            "outer half: the host's endpoint candidates are byte-for-byte as at baseline (file \
             identity, listening inodes, owners) and no host listener lies under the sandbox"
                .to_string(),
        );
        *self
            .counts
            .borrow_mut()
            .entry(label.to_string())
            .or_default() += 1;
        Ok(details)
    }

    /// The first time a label passes, its details go into the evidence; after
    /// that only the count does, or a polling loop would flood the file.
    pub(crate) fn preconnect_logged(
        &self,
        label: &str,
        client_env: &[(String, String)],
        ev: &mut Evidence,
    ) -> Result<(), Abort> {
        let first = !self.counts.borrow().contains_key(label);
        let details = self.preconnect(label, client_env)?;
        if first {
            ev.isolated(format!(
                "pre-connect assertion held before the first `{label}` client:\n    - {}",
                details.join("\n    - ")
            ));
        }
        Ok(())
    }

    fn summary(&self) -> String {
        let counts = self.counts.borrow();
        let total: usize = counts.values().sum();
        format!(
            "the pre-connect assertion held {total} time(s) before harness-driven client \
             commands (pane retypings counted separately): {}",
            counts
                .iter()
                .map(|(k, v)| format!("{k} ×{v}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

// ---------------------------------------------------------------------------
// Small process helpers
// ---------------------------------------------------------------------------

/// Invoke one of the two deck binaries with the run's environment.
fn deck(bin: &Path, env: &[(String, String)], cwd: &Path, args: &[&str]) -> Result<Output, String> {
    let mut cmd = Command::new(bin);
    cmd.args(args).current_dir(cwd).env_clear();
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output()
        .map_err(|e| format!("run {} {args:?}: {e}", bin.display()))
}

/// One row of `daemon status --json`, in the shape every build since
/// `schema_version` 2 prints: absent keys read as empty strings.
#[derive(Debug, Clone)]
pub(crate) struct StatusRow {
    pub agent_id: String,
    pub pane_id: String,
    pub role: String,
    pub status: String,
    pub cwd: String,
    /// `active_tool.name`.
    pub tool: String,
}

/// `daemon status --json`, projected to what this harness asserts on, behind
/// the pre-connect assertion.
///
/// Reads the daemon over `AttachRequest::ListAgents` and never lazily spawns
/// one, so an unreachable daemon is an `Err` here rather than a freshly-minted
/// empty daemon nobody asked for.
pub(crate) fn daemon_status(
    g: &Guard<'_>,
    bin: &Path,
    label: &str,
    ev: &mut Evidence,
) -> Result<Result<Vec<StatusRow>, String>, Abort> {
    g.preconnect_logged(label, &g.plan.env, ev)?;
    let out = deck(
        bin,
        &g.plan.env,
        &g.sb.project,
        &["daemon", "status", "--json"],
    )?;
    if !out.status.success() {
        return Ok(Err(format!(
            "daemon status --json exited {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let doc: serde_json::Value = match serde_json::from_slice(&out.stdout) {
        Ok(d) => d,
        Err(e) => return Ok(Err(format!("daemon status --json is not JSON: {e}"))),
    };
    let Some(agents) = doc.get("agents").and_then(|a| a.as_array()) else {
        return Ok(Err("daemon status --json has no `agents` array".to_string()));
    };
    let field = |a: &serde_json::Value, k: &str| {
        a.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string()
    };
    Ok(Ok(agents
        .iter()
        .map(|a| StatusRow {
            agent_id: field(a, "agent_id"),
            pane_id: field(a, "pane_id"),
            role: field(a, "role"),
            status: field(a, "status"),
            cwd: field(a, "cwd"),
            tool: a
                .get("active_tool")
                .and_then(|t| t.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        })
        .collect()))
}

/// How a [`poll_status`] ended.
pub(crate) enum StatusWait {
    /// `pred` held over these rows.
    Satisfied(Vec<StatusRow>),
    /// The daemon answered with readable rows until the deadline, and `pred`
    /// never held over them: these are the last ones.
    Unsatisfied(Vec<StatusRow>, String),
    /// The last poll before the deadline could not be read at all.
    Failing(String),
}

/// Poll `daemon status` until `pred` holds over its rows, keeping apart a
/// daemon that answered without the change from a query that failed. Every
/// poll is a client and passes the pre-connect assertion first.
pub(crate) fn poll_status(
    g: &Guard<'_>,
    bin: &Path,
    label: &str,
    timeout: Duration,
    ev: &mut Evidence,
    pred: impl Fn(&[StatusRow]) -> bool,
) -> Result<StatusWait, Abort> {
    let deadline = Instant::now() + timeout;
    loop {
        let last = daemon_status(g, bin, label, ev)?;
        if let Ok(rows) = &last
            && pred(rows)
        {
            return Ok(StatusWait::Satisfied(rows.clone()));
        }
        if Instant::now() >= deadline {
            return Ok(match last {
                Ok(rows) => {
                    let why = format!(
                        "daemon status never satisfied the condition within {timeout:?}; last rows: {rows:?}"
                    );
                    StatusWait::Unsatisfied(rows, why)
                }
                Err(e) => StatusWait::Failing(format!(
                    "daemon status kept failing within {timeout:?}: {e}"
                )),
            });
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// [`poll_status`], for a caller that only needs the rows or why not.
pub(crate) fn wait_for_status(
    g: &Guard<'_>,
    bin: &Path,
    label: &str,
    timeout: Duration,
    ev: &mut Evidence,
    pred: impl Fn(&[StatusRow]) -> bool,
) -> Result<Result<Vec<StatusRow>, String>, Abort> {
    Ok(match poll_status(g, bin, label, timeout, ev, pred)? {
        StatusWait::Satisfied(rows) => Ok(rows),
        StatusWait::Unsatisfied(_, why) | StatusWait::Failing(why) => Err(why),
    })
}

/// The length of `path` in bytes, which marks where an operation begins or
/// ends in the daemon's append-only log ([`crate::report::PartOp::log_span`]);
/// `None` when it cannot be read.
pub(crate) fn log_len(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|m| m.len())
}

/// The span of the daemon's log between two [`log_len`] readings.
fn span(from: Option<u64>, to: Option<u64>) -> Option<(u64, u64)> {
    Some((from?, to?))
}

pub(crate) fn count_in_file(path: &Path, needle: &str) -> usize {
    std::fs::read_to_string(path)
        .map(|s| s.matches(needle).count())
        .unwrap_or(0)
}

/// The last `n` lines of `s` — what a failure message should quote rather than
/// the whole scrollback.
pub(crate) fn tail(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Wait for the daemon to bind every endpoint one of the candidate matrices
/// says it owns, reading the kernel's table rather than starting a client to
/// ask — a client started before the daemon is listening is exactly the one
/// that lazy-spawns. Returns the candidate the daemon bound.
///
/// With one candidate this is "wait for the predicted pair". With several (a
/// `resolved` run with `XDG_RUNTIME_DIR` unset, see
/// [`EndpointMatrix::candidates`]) it is "wait for whichever layout the daemon
/// completes" ([`EndpointMatrix::select`]), and every address outside that
/// layout is then held ABSENT by every pre-connect assertion from here on,
/// exactly as a predicted matrix would hold it.
fn wait_for_listeners(
    daemon: &mut SandboxProcess,
    candidates: &[EndpointMatrix],
    log_name: &str,
) -> Result<EndpointMatrix, Abort> {
    let deadline = Instant::now() + DAEMON_TIMEOUT;
    loop {
        if daemon.has_exited() {
            return Err(Abort::Scenario(format!(
                "the sandbox daemon (pid {}) exited before it bound its endpoints — see \
                 artifacts/{log_name}",
                daemon.pid()
            )));
        }
        let listeners = proc::unix_listeners().map_err(iso)?;
        let held = proc::socket_inodes(daemon.pid()).unwrap_or_default();
        let bound = EndpointMatrix::select(
            candidates,
            |p| {
                let inodes = isolation::listening_inodes(&listeners, p);
                !inodes.is_empty() && inodes.iter().all(|i| held.contains(i))
            },
            |p| !isolation::listening_inodes(&listeners, p).is_empty(),
        );
        if let Some(m) = bound {
            return Ok(m.clone());
        }
        if Instant::now() >= deadline {
            return Err(Abort::Scenario(format!(
                "the sandbox daemon never completed any of the candidate layouts {:?} (each: \
                 every address held by the daemon, every absent one unbound) within \
                 {DAEMON_TIMEOUT:?}; the namespace's listeners were {listeners:?}",
                candidates
                    .iter()
                    .map(|m| m.held().collect::<Vec<_>>())
                    .collect::<Vec<_>>()
            )));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// One line of `ss`-style evidence for the attach endpoint, from the kernel's
/// table: which inodes listen there and which pids hold them.
pub(crate) fn kernel_owner_line(path: &Path) -> String {
    match proc::unix_listeners() {
        Ok(ls) => {
            let inodes = isolation::listening_inodes(&ls, path);
            let owners: Vec<(u64, Vec<i32>)> = inodes
                .iter()
                .map(|i| (*i, proc::owners_of(*i).unwrap_or_default()))
                .collect();
            format!(
                "kernel table: {} → (inode, holders) {owners:?}",
                path.display()
            )
        }
        Err(e) => format!("kernel table unreadable: {e}"),
    }
}

// ---------------------------------------------------------------------------
// Who plays which part
// ---------------------------------------------------------------------------

/// Which build plays which part in a run.
///
/// Forward is CLAUDE.md rule 12's pairing: the previous release serves the daemon and
/// stands the orchestration up under it; the branch attaches second, declines
/// the prompt, and is the CLI every pane command and the final status query
/// use. Reverse swaps the two builds and changes nothing else about the
/// scenario — which is the point: the same steps and the same tells, with the
/// branch's own daemon code now the code under test.
pub(crate) struct Cast {
    pub direction: Direction,
    /// Serves the daemon, and is the TUI and CLI that stand the orchestration
    /// up under it.
    pub daemon_bin: PathBuf,
    /// `old` or `branch`, for labels.
    pub daemon_side: &'static str,
    /// `v0.41.0` or `branch`, for prose.
    pub daemon_build: String,
    /// The TUI that attaches second and declines the prompt, and the CLI every
    /// pane command and the final status query use.
    pub client_bin: PathBuf,
    pub client_side: &'static str,
    pub client_build: String,
    /// What is typed into a pane to run the client CLI. Forward: the bare name,
    /// which `PATH` resolves to the staged branch build. Reverse: the old
    /// build's absolute path, so the evidence names exactly which binary sent
    /// each stimulus (a bare name there would reach the same build, staged on
    /// `PATH`, under a second path).
    pub pane_cli: String,
    pub pane_cli_label: &'static str,
}

impl Cast {
    pub fn for_plan(plan: &Plan, sb: &Sandbox) -> Self {
        match plan.direction {
            Direction::Forward => Cast {
                direction: Direction::Forward,
                daemon_bin: sb.old_bin(),
                daemon_side: "old",
                daemon_build: plan.previous.clone(),
                client_bin: sb.new_bin(Direction::Forward),
                client_side: "branch",
                client_build: "branch".to_string(),
                pane_cli: "dot-agent-deck".to_string(),
                pane_cli_label: "dot-agent-deck",
            },
            Direction::Reverse => Cast {
                direction: Direction::Reverse,
                daemon_bin: sb.new_bin(Direction::Reverse),
                daemon_side: "branch",
                daemon_build: "branch".to_string(),
                client_bin: sb.old_bin(),
                client_side: "old",
                client_build: plan.previous.clone(),
                pane_cli: sb.old_bin().display().to_string(),
                pane_cli_label: "old dot-agent-deck",
            },
        }
    }

    /// The PTY label a side's TUI gets — also its stream file's name.
    fn tui_label(side: &str) -> &'static str {
        if side == "old" { "old-tui" } else { "new-tui" }
    }
}

/// A line only issue #405's protocol refusal prints — not the prompt, which also
/// names the two protocol numbers — so finding it means the attaching TUI
/// declined into an exit rather than into the daemon.
const PROTOCOL_REFUSAL: &str = "Not attaching: across an attach-protocol change";

/// The key that declines the build-version mismatch prompt.
///
/// Established per build rather than assumed symmetric, because the reverse
/// run puts the OLD build's prompt in front of it. Both sides render the same
/// prompt — `src/build_version_handshake.rs` is byte-identical between v0.41.0
/// and every branch this sweeps, and the published v0.41.0 binary's strings
/// carry `[S] restart daemon and continue   [any other key] keep current
/// daemon` — and both implement it in `interactive_prompt`: `s`/`S` without
/// Ctrl is the ONLY affirmative key and every other key declines. The run
/// itself is the behavioural check: the prompt is recorded as the client
/// printed it, and tells 1 and 2 then prove the client stayed attached to the
/// same daemon rather than restarting it.
const DECLINE_KEY: &[u8] = b"n";

/// Every role the run's fixture defines, in card order.
pub(crate) fn roles(plan: &Plan) -> Vec<String> {
    let mut v: Vec<String> = [ROLE_ORCHESTRATOR, ROLE_CODER, ROLE_REVIEWER]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let sb = plan.sandbox();
    v.extend(plan.probe.extra_roles(&sb).into_iter().map(|r| r.name));
    v
}

// ---------------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------------

fn drive(
    plan: &Plan,
    sb: &Sandbox,
    ctl: &mut ctl::Client,
    mnt: &str,
    cast: &Cast,
    ev: &mut Evidence,
) -> Result<(), Abort> {
    println!(
        "xver (inner): step 1 — start the {} daemon",
        cast.daemon_build
    );
    probes::before_daemon(plan, sb).map_err(Abort::Scenario)?;
    let log_name = format!("{}-daemon.log", cast.daemon_side);
    let mut daemon_cmd = Command::new(&cast.daemon_bin);
    daemon_cmd
        .args(["daemon", "serve"])
        .current_dir(&sb.project)
        .env_clear();
    for (k, v) in &plan.env {
        daemon_cmd.env(k, v);
    }
    let daemon_out = std::fs::File::create(sb.artifacts.join(&log_name))
        .map_err(|e| format!("create {log_name}: {e}"))?;
    let daemon_err = daemon_out
        .try_clone()
        .map_err(|e| format!("clone {log_name} handle: {e}"))?;
    daemon_cmd.stdout(daemon_out).stderr(daemon_err);
    let child = daemon_cmd
        .spawn()
        .map_err(|e| format!("spawn the sandbox daemon: {e}"))?;
    let mut daemon = SandboxProcess::adopt(child, &cast.daemon_bin, "sandbox daemon".to_string())
        .map_err(iso)?;
    ev.daemon_pid = daemon.pid();

    // The recorded identity must be exactly what was launched, or it is not an
    // identity worth gating a signal on.
    let id = daemon.identity.clone();
    let want_cmdline = vec![
        cast.daemon_bin.display().to_string(),
        "daemon".to_string(),
        "serve".to_string(),
    ];
    let want_env: BTreeMap<String, String> = plan.env.iter().cloned().collect();
    let problems: Vec<String> = [
        (id.exe != cast.daemon_bin).then(|| format!("exe {:?}", id.exe)),
        (id.cmdline != want_cmdline).then(|| format!("cmdline {:?}", id.cmdline)),
        (id.cwd != sb.project).then(|| format!("cwd {:?}", id.cwd)),
        (id.environ != want_env).then(|| "environment differs from the plan".to_string()),
        (id.mnt_ns != mnt).then(|| format!("mount namespace {}", id.mnt_ns)),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !problems.is_empty() {
        let body = Err(iso(format!(
            "the sandbox daemon's recorded identity is not what was launched: {}",
            problems.join("; ")
        )));
        return teardown(daemon, None, None, sb, ev, body);
    }
    ev.step(format!(
        "started the {} daemon as pid {} inside the namespace",
        cast.daemon_build,
        daemon.pid()
    ));
    ev.isolated(format!(
        "sandbox daemon identity, recorded at spawn and re-verified before every client and \
         before its one signal: {}",
        id.summary()
    ));
    ev.excerpt(
        "the sandbox daemon's environment, read back from `/proc/<pid>/environ` (every entry)",
        isolation::render_env(&id.environ),
    );

    let matrix = match wait_for_listeners(&mut daemon, &plan.matrices, &log_name) {
        Ok(m) => m,
        Err(e) => return teardown(daemon, None, None, sb, ev, Err(e)),
    };
    ev.daemon_endpoint = matrix.attach().display().to_string();
    if plan.matrices.len() > 1 {
        ev.isolated(format!(
            "the {} daemon bound {} — {} — out of {} candidate layouts; from here on every other \
             candidate ({}) must be absent before any client connects",
            cast.daemon_build,
            matrix
                .held()
                .map(|p| format!("`{}`", p.display()))
                .collect::<Vec<_>>()
                .join(", "),
            matrix.layout(plan.uid),
            plan.matrices.len(),
            matrix
                .absent
                .iter()
                .map(|p| format!("`{}`", p.display()))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let guard = Guard {
        plan,
        sb,
        recorded_mnt: mnt.to_string(),
        daemon: id,
        matrix,
        second: RefCell::new(None),
        ctl: RefCell::new(ctl),
        counts: RefCell::new(BTreeMap::new()),
    };
    let mut attach_slot = None;
    let body = scenario(&guard, &mut daemon, cast, ev, &mut attach_slot);
    let summary = guard.summary();
    let second = guard.second.borrow().clone();
    drop(guard);
    ev.isolated(summary);
    teardown(daemon, attach_slot, second, sb, ev, body)
}

/// Stop the attached TUI, then any second daemon the run measured, then the
/// daemon, then anything left in the namespace — each by verified identity —
/// and return `body` unchanged unless teardown itself found an isolation
/// problem.
fn teardown(
    mut daemon: SandboxProcess,
    attach_tui: Option<pty::PtyDeck>,
    second: Option<SecondDaemon>,
    sb: &Sandbox,
    ev: &mut Evidence,
    body: Result<(), Abort>,
) -> Result<(), Abort> {
    println!("xver (inner): teardown");
    if let Some(mut tui) = attach_tui {
        ev.step(tui.shutdown());
    }
    if let Some(s) = second {
        let pid = s.identity.pid;
        match proc::terminate_identity(&s.identity, DAEMON_GRACE) {
            Ok(Terminated::Graceful) => ev.step(format!(
                "sent ONE SIGTERM to the second daemon (pid {pid}) — the one the old client \
                 lazy-spawned — after re-verifying its start time, exe, exact cmdline, cwd, full \
                 environment and mount namespace; it exited within {DAEMON_GRACE:?}"
            )),
            Ok(Terminated::Killed) => ev.step(format!(
                "the second daemon (pid {pid}) outlived its SIGTERM by {DAEMON_GRACE:?}; its \
                 identity was re-verified and it got SIGKILL"
            )),
            Err(Mismatch::Gone) => ev.step(format!("second daemon pid {pid} was already gone")),
            Err(m) => ev.step(format!(
                "REFUSED to signal the second daemon (pid {pid}): {m}. Nothing was signalled; \
                 the namespace's exit reaps it."
            )),
        }
    }
    let label = daemon.label.clone();
    let pid = daemon.pid();
    match daemon.terminate(DAEMON_GRACE) {
        Ok(Terminated::Graceful) => ev.step(format!(
            "sent ONE SIGTERM to the {label} (pid {pid}) after re-verifying its start time, exe, \
             exact cmdline, cwd, full environment and mount namespace; it exited within \
             {DAEMON_GRACE:?}"
        )),
        Ok(Terminated::Killed) => ev.step(format!(
            "the {label} (pid {pid}) outlived its SIGTERM by {DAEMON_GRACE:?}; its identity was \
             re-verified and it got SIGKILL"
        )),
        Err(Mismatch::Gone) => ev.step(format!("{label} pid {pid} was already gone")),
        Err(m) => ev.step(format!(
            "REFUSED to signal the {label} (pid {pid}): {m}. Nothing was signalled; the \
             namespace's exit reaps it."
        )),
    }
    let swept = sweep_survivors(sb, ev);
    match (body, swept) {
        (Err(e), _) => Err(e),
        (Ok(()), Err(e)) => Err(e),
        (Ok(()), Ok(())) => Ok(()),
    }
}

/// Everything still alive in the namespace after the daemon is gone.
///
/// A stand-in that `setsid`s out of its group survives its parent, so this is a
/// census rather than an assumption. Each survivor is signalled individually,
/// and only after its identity is recorded and it carries this run's
/// `DAD_XVER_SANDBOX` marker; one that does not is left to the namespace's exit,
/// which kills every remaining process in it. Pid 1 is bwrap's own init and is
/// never signalled.
fn sweep_survivors(sb: &Sandbox, ev: &mut Evidence) -> Result<(), Abort> {
    let me = std::process::id() as i32;
    let marker = sb.root.display().to_string();
    let mut notes = Vec::new();
    for pid in proc::pids().map_err(iso)? {
        if pid == me || pid == 1 {
            continue;
        }
        if proc::state(pid) == Some('Z') {
            notes.push(format!("pid {pid}: zombie, reaped by the namespace's init"));
            continue;
        }
        let Ok(id) = Identity::capture(pid) else {
            notes.push(format!(
                "pid {pid}: identity unreadable; left to the namespace's exit"
            ));
            continue;
        };
        if id.environ.get("DAD_XVER_SANDBOX") != Some(&marker) {
            notes.push(format!(
                "pid {pid} ({:?}): no run marker in its environment; not signalled, left to the \
                 namespace's exit",
                id.cmdline
            ));
            continue;
        }
        // SAFETY: positive pid, identity captured one step ago, inside the
        // run's private PID namespace.
        unsafe { libc::kill(pid, libc::SIGTERM) };
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && id.verify().is_ok() {
            std::thread::sleep(Duration::from_millis(100));
        }
        if id.verify().is_ok() {
            // SAFETY: re-verified immediately above.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            notes.push(format!(
                "pid {pid} ({:?}): SIGTERM, then SIGKILL after re-verification",
                id.cmdline
            ));
        } else {
            notes.push(format!("pid {pid} ({:?}): SIGTERM", id.cmdline));
        }
    }
    let listeners = proc::unix_listeners().map_err(iso)?;
    ev.isolated(format!(
        "after teardown: {} survivor(s) in the PID namespace{}; {} listening socket(s) left in \
         the network namespace",
        notes.len(),
        if notes.is_empty() {
            String::new()
        } else {
            format!(" — {}", notes.join("; "))
        },
        listeners.len()
    ));
    Ok(())
}

/// Steps 2–5 and the four tells, in either direction. The attached TUI is
/// parked in `attach_slot` as soon as it exists, so teardown can stop it by
/// identity on success and on failure alike rather than leaving it to a
/// destructor.
fn scenario(
    g: &Guard<'_>,
    daemon: &mut SandboxProcess,
    cast: &Cast,
    ev: &mut Evidence,
    attach_slot: &mut Option<pty::PtyDeck>,
) -> Result<(), Abort> {
    let plan = g.plan;
    let sb = g.sb;
    let all_roles = roles(plan);
    let every_role = |rows: &[StatusRow]| {
        all_roles
            .iter()
            .all(|r| rows.iter().any(|row| row.role.contains(r.as_str())))
    };
    let daemon_cli = format!("{} CLI: daemon status", cast.daemon_side);

    if let Some(blocked) = probes::daemon_layout_precondition(plan, &g.matrix) {
        // The probe cannot reach the arm it was written for with the daemon
        // this branch builds; say so rather than run something else.
        ev.tell(
            "probe",
            "the probe's precondition",
            Verdict::NotChecked,
            blocked,
        );
        return Ok(());
    }

    // The daemon's own build asking its own daemon is the version-correct way to
    // find out whether it is up, in every endpoint mode.
    daemon_status(g, &cast.daemon_bin, &daemon_cli, ev)?.map_err(|e| {
        Abort::Scenario(format!(
            "the sandbox daemon never answered `daemon status`: {e}"
        ))
    })?;
    ev.step("the sandbox daemon answered `daemon status`");
    let listeners_at_start = proc::listeners_on(g.matrix.attach());
    let kernel_at_start = kernel_owner_line(g.matrix.attach());

    println!(
        "xver (inner): step 2 — bring an orchestration up under it, with the {} TUI",
        cast.daemon_side.to_uppercase()
    );
    g.preconnect_logged(&format!("{} TUI", cast.daemon_side), &plan.env, ev)?;
    let setup_label = Cast::tui_label(cast.daemon_side);
    let mut setup_tui = pty::PtyDeck::spawn(pty::PtySpec {
        label: setup_label,
        bin: &cast.daemon_bin,
        args: &[],
        cwd: &sb.project,
        env: &plan.env,
        cols: 200,
        rows: 55,
        stream_log: sb.artifacts.join(format!("{setup_label}.stream.txt")),
    })?;
    // Either TUI can be the setup TUI (forward: the previous release; reverse:
    // the branch), and #1045 renamed this empty-state sentence, so accept both.
    if !setup_tui.wait_for_grid(UI_TIMEOUT, |g| {
        g.contains("No active agents") || g.contains("No active sessions")
    }) {
        return Err(Abort::Scenario(format!(
            "{}: never reached an empty dashboard.\n=== grid ===\n{}",
            setup_tui.label,
            setup_tui.grid()
        )));
    }
    if open_orchestration(&setup_tui)? {
        ev.step(format!(
            "the {} TUI asked to approve the sandbox project's commands and prompts (PRD \
             #1885's `{TRUST_PROMPT_TITLE}`); approved with `a`, as the person opening it would",
            cast.daemon_side
        ));
    }
    let rows = wait_for_status(g, &cast.daemon_bin, &daemon_cli, UI_TIMEOUT, ev, every_role)?
        .map_err(|e| {
            Abort::Scenario(format!(
                "the {} role panes never came up under the sandbox daemon: {e}\n=== {} TUI grid \
                 ===\n{}",
                all_roles.len(),
                cast.daemon_side,
                setup_tui.grid()
            ))
        })?;
    ev.step(format!(
        "the {} TUI brought up {} role panes under the {} daemon: {}",
        cast.daemon_side,
        rows.len(),
        cast.daemon_side,
        rows.iter()
            .map(|r| format!("{} ({})", r.role, r.pane_id))
            .collect::<Vec<_>>()
            .join(", ")
    ));

    println!("xver (inner): step 3 — Ctrl+D, Ctrl+C, Detach (never Stop)");
    open_quit_dialog(&setup_tui, &format!("the {} TUI", cast.daemon_side))
        .map_err(Abort::Scenario)?;
    // Enter takes whichever option is selected, so the selection is read off
    // the screen rather than assumed to be the default: the dialog marks it
    // `> Detach` (`render_quit_confirm`, the same in v0.41.0 and every branch
    // this sweeps).
    if !setup_tui.wait_for_grid_string("> Detach", STEP_TIMEOUT) {
        return Err(Abort::Scenario(format!(
            "the quit dialog in the {} TUI did not have Detach selected — refusing to press \
             Enter on anything else.\n=== grid ===\n{}",
            cast.daemon_side,
            setup_tui.grid()
        )));
    }
    setup_tui.send(b"\r"); // Enter on Detach (index 0, the default).
    if setup_tui.wait_for_exit(STEP_TIMEOUT).is_none() {
        return Err(Abort::Scenario(format!(
            "the {} TUI did not exit after choosing Detach.\n=== grid ===\n{}",
            cast.daemon_side,
            setup_tui.grid()
        )));
    }
    ev.step(setup_tui.shutdown());
    drop(setup_tui);

    let after_detach = wait_for_status(
        g,
        &cast.daemon_bin,
        &daemon_cli,
        DAEMON_TIMEOUT,
        ev,
        every_role,
    )?
    .map_err(|e| {
        Abort::Scenario(format!(
            "after the detach the daemon no longer lists every role — the Ctrl+C trap (it \
                 goes to the PANE in PaneInput mode) or a `Stop` instead of `Detach`: {e}"
        ))
    })?;
    if daemon.has_exited() {
        return Err(Abort::Scenario(format!(
            "the sandbox daemon (pid {}) died during the detach — `Detach` must leave it running",
            daemon.pid()
        )));
    }
    ev.step(format!(
        "after Detach the daemon (pid {}) is still alive and still lists {} role panes",
        daemon.pid(),
        after_detach.len()
    ));

    println!(
        "xver (inner): step 4 — attach the {} TUI and decline the mismatch prompt",
        cast.client_side.to_uppercase()
    );
    g.preconnect_logged(&format!("{} TUI", cast.client_side), &plan.env, ev)?;
    let fallback_arm = plan.mode == EndpointMode::Resolved && !plan.keep_xdg_runtime_dir;
    let old_daemon_per_uid = g.matrix.owns_per_uid(plan.uid);
    if fallback_arm && cast.direction == Direction::Forward && !old_daemon_per_uid {
        ev.isolated(format!(
            "fallback arm: the branch TUI starts with no `XDG_RUNTIME_DIR` and no socket override \
             in its environment, its own primary fallback `{}` is absent (no file, no listener), \
             and the only deck endpoints listening anywhere in the namespace are the {} daemon's \
             legacy flat `{}` and `{}`. The only way the branch TUI can reach a daemon is the \
             compatibility read of the literal `/tmp` — the fallback arm issue #1121 changed.",
            sandbox::per_uid_dir(plan.uid).display(),
            plan.previous,
            g.matrix.owned[0].display(),
            g.matrix.owned[1].display()
        ));
    }
    if fallback_arm && cast.direction == Direction::Forward && old_daemon_per_uid {
        ev.isolated(format!(
            "fallback arm, per-uid layout: the branch TUI starts with no `XDG_RUNTIME_DIR` and no \
             socket override in its environment. The {} daemon listens at {} — {}; every other \
             candidate — {} — is absent (no file, no listener). A branch TUI that resolves the \
             per-uid fallback reaches that daemon at its primary address, so this run does NOT \
             exercise the compatibility read of the literal `/tmp` — only a previous release \
             older than v0.41.1 leaves that read as the only way in.",
            plan.previous,
            g.matrix
                .held()
                .map(|p| format!("`{}`", p.display()))
                .collect::<Vec<_>>()
                .join(", "),
            g.matrix.layout(plan.uid),
            g.matrix
                .absent
                .iter()
                .map(|p| format!("`{}`", p.display()))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if fallback_arm && cast.direction == Direction::Reverse {
        ev.isolated(format!(
            "fallback arm, reverse: the {} TUI starts with no `XDG_RUNTIME_DIR` and no socket \
             override in its environment. The branch daemon listens at {} — {}; every other \
             candidate — {} — is absent (no file, no listener). Whatever the old TUI reaches \
             next is decided by its own resolution of the no-XDG, no-override fallback and \
             nothing else.",
            cast.client_build,
            g.matrix
                .held()
                .map(|p| format!("`{}`", p.display()))
                .collect::<Vec<_>>()
                .join(", "),
            g.matrix.layout(plan.uid),
            g.matrix
                .absent
                .iter()
                .map(|p| format!("`{}`", p.display()))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let attach_label = Cast::tui_label(cast.client_side);
    let attach_tui = attach_slot.insert(pty::PtyDeck::spawn(pty::PtySpec {
        label: attach_label,
        bin: &cast.client_bin,
        args: &[],
        cwd: &sb.project,
        env: &plan.env,
        cols: 200,
        rows: 55,
        stream_log: sb.artifacts.join(format!("{attach_label}.stream.txt")),
    })?);
    with_attached_tui(
        g,
        daemon,
        cast,
        attach_tui,
        ev,
        listeners_at_start,
        kernel_at_start,
        fallback_arm,
        &after_detach,
    )
}

/// `roles_before_attach` is the daemon's listing after the detach, before the
/// second TUI existed: the role set the `role-set` tell compares the end of the
/// run against.
#[allow(clippy::too_many_arguments)]
fn with_attached_tui(
    g: &Guard<'_>,
    daemon: &mut SandboxProcess,
    cast: &Cast,
    tui: &mut pty::PtyDeck,
    ev: &mut Evidence,
    listeners_at_start: Option<Vec<i32>>,
    kernel_at_start: String,
    fallback_arm: bool,
    roles_before_attach: &[StatusRow],
) -> Result<(), Abort> {
    let plan = g.plan;
    let sb = g.sb;
    let all_roles = roles(plan);
    let saw_prompt = tui.wait_for_stream_string("Daemon version mismatch", UI_TIMEOUT);
    let prompt_excerpt = extract_prompt(&tui.stream_text());
    if !saw_prompt {
        ev.excerpt(
            format!("{} TUI stream (no mismatch prompt)", cast.client_side),
            tail(&tui.stream_text(), 60),
        );
        if cast.direction == Direction::Reverse {
            // In reverse, a client that never prints the prompt may simply
            // not have FOUND the branch daemon. That is a measurable outcome
            // with its own status, not a harness error — so measure it.
            return classify_undiscovered(g, daemon, cast, tui, ev);
        }
        return Err(Abort::Scenario(format!(
            "the {} TUI never printed the build-version mismatch prompt within {UI_TIMEOUT:?}. \
             That prompt appearing IS the proof the scenario was reached: either it did not find \
             the {} daemon at all (and has lazy-spawned its own — check the `Attach protocol \
             listening` count below), or the two builds report the same build id. old={} new={}",
            cast.client_side,
            cast.daemon_side,
            ev.old_hello.trim(),
            ev.new_hello.trim()
        )));
    }
    ev.excerpt(
        format!(
            "build-version mismatch prompt, as the {} TUI printed it",
            cast.client_side
        ),
        prompt_excerpt.clone(),
    );
    let named_roles: Vec<&str> = all_roles
        .iter()
        .map(String::as_str)
        .filter(|r| prompt_excerpt.contains(r))
        .collect();
    ev.step(format!(
        "the {} TUI printed the build-version mismatch prompt naming {} of the live roles ({})",
        cast.client_side,
        named_roles.len(),
        named_roles.join(", ")
    ));
    // Any key other than `s`/`S` declines and keeps the existing daemon (see
    // DECLINE_KEY). Accepting would SIGTERM the daemon under test and replace
    // it, which destroys the entire point of the run.
    tui.send(DECLINE_KEY);
    // The prompt itself names the live roles, `orchestrator` among them, so a
    // grid still showing it is NOT an attach: only a grid the prompt has left —
    // the dashboard takes the alternate screen — counts as one. The refusal is
    // printed below the prompt on the normal screen, so it is looked for first.
    let attached_or_refused = tui.wait_for_grid(UI_TIMEOUT, |g| {
        g.contains(PROTOCOL_REFUSAL)
            || (!g.contains("Daemon version mismatch")
                && (g.contains("XVER_") || g.contains(ROLE_ORCHESTRATOR)))
    });
    if tui.stream_text().contains(PROTOCOL_REFUSAL) {
        ev.excerpt(
            format!("{} TUI's protocol refusal", cast.client_side),
            tail(&tui.stream_text(), 30),
        );
        return Err(Abort::Scenario(format!(
            "{}: declining the prompt was REFUSED, not attached: the two builds speak different              attach protocols, and a TUI carrying issue #405's check will not attach across that              (the daemon and its roles were left running). That is the intended result of a              `PROTOCOL_VERSION` bump rather than a semantic break, and it leaves no attached              session to send a delegate or hooks through, so nothing below was measured.              old={} new={}",
            tui.label,
            ev.old_hello.trim(),
            ev.new_hello.trim()
        )));
    }
    if !attached_or_refused {
        return Err(Abort::Scenario(format!(
            "{}: after declining the prompt it never rendered the orchestration.\n=== grid ===\n{}",
            tui.label,
            tui.grid()
        )));
    }
    ev.step(format!(
        "declined the prompt (`{}`); the {} TUI attached to the {} daemon unchanged",
        String::from_utf8_lossy(DECLINE_KEY),
        cast.client_side,
        cast.daemon_side.to_uppercase()
    ));

    println!("xver (inner): step 5 — delegate first, hooks last");
    focus_role(tui, plan, ROLE_ORCHESTRATOR, ev)?;
    let nonce = epoch_secs();
    let delegate_sentinel = format!("XVER-DELEGATE-{nonce}");
    let expected_pane = |role: &str| -> Result<&str, Abort> {
        let rows: Vec<_> = rows_for(roles_before_attach, role);
        match rows.as_slice() {
            [row] if !row.pane_id.is_empty() => Ok(row.pane_id.as_str()),
            _ => Err(Abort::Scenario(format!(
                "expected exactly one recorded pane for `{role}`"
            ))),
        }
    };
    let coder_pane = expected_pane(ROLE_CODER)?;
    let reviewer_pane = expected_pane(ROLE_REVIEWER)?;
    let orchestrator_pane = expected_pane(ROLE_ORCHESTRATOR)?;
    // The pane's shell is about to start the client CLI, which is a client.
    g.preconnect_logged(
        &format!("pane: {} delegate", cast.pane_cli_label),
        &plan.env,
        ev,
    )?;
    type_into_pane(
        tui,
        &format!(
            "{} delegate --to {ROLE_CODER} --to {ROLE_REVIEWER} --task \"{delegate_sentinel} list the files in this directory\"",
            shell_word(&cast.pane_cli)
        ),
    );

    // `--experimental` engages PRD #393's command-entry lock in a previous
    // release's TUI, which drops every keystroke typed into a worker pane
    // (issue #1456). Unlock it the TUI's own way, once, before the first command
    // typed into a worker: the lock is deck-global for the life of this TUI.
    // The branch TUI has no lock (issue #445), so only the reverse direction,
    // whose attached TUI is the previous release's, has one to unlock.
    if plan.experimental && cast.direction == Direction::Reverse {
        match unlock_worker_entry(tui, plan, ROLE_CODER, ev) {
            Ok(note) => ev.step(note),
            Err(e) => {
                ev.step(format!(
                    "could NOT confirm the command-entry unlock under `--experimental`; the \
                     commands below may be refused by the lock, so a tell-3 or tell-4 failure in \
                     this run may be the lock rather than the contract: {}",
                    e.lines().next().unwrap_or_default()
                ));
                ev.excerpt(
                    "the TUI when the command-entry unlock was not confirmed",
                    tui.grid(),
                );
            }
        }
    }

    // Tell 3. Since PRD #1666 (`1666-inbox-replaces-typed-delivery`, 0.47.0)
    // a delegate is posted to the worker's inbox instead of being typed into its
    // pane, so delivery is asserted where it lands now (issue #1755): the worker
    // takes its inbox the way an agent's component does, and the deck's own
    // listing, read from a different pane, must then show that very message
    // acknowledged. The sentinel is checked in what the deck HANDED the worker;
    // judgement reads parsed fetch JSON, rather than terminal echo.
    let fetch_from = log_len(&sb.log);
    let coder_fetch = fetch_in_pane(
        g,
        tui,
        cast,
        ev,
        (ROLE_CODER, coder_pane),
        &delegate_sentinel,
    )?;
    let listing_from = log_len(&sb.log);
    let listing = capture_in_pane(
        g,
        tui,
        cast,
        ev,
        (ROLE_ORCHESTRATOR, orchestrator_pane),
        "list-all",
        &format!(
            "{} inbox list --all --json; echo \"exit=$?\"",
            shell_word(&cast.pane_cli)
        ),
    )?;
    let listing_to = log_len(&sb.log);
    let (delivery_halves, delivery_note) = inbox_delivery_halves(
        coder_fetch.out.as_deref(),
        listing.out.as_deref(),
        &delegate_sentinel,
        coder_pane,
        orchestrator_pane,
    );
    ev.tell_in_parts(
        "tell-3",
        "a delegate still routed",
        &delivery_halves,
        format!(
            "delegated `{delegate_sentinel}` from the orchestrator pane to `{ROLE_CODER}` and \
             `{ROLE_REVIEWER}` with the {} CLI (`{}`), typed into the orchestrator's own PTY \
             through the {} TUI's pane-input path to the {} daemon.\n\
             then `{} inbox fetch --json` from inside the `{ROLE_CODER}` pane, and `{} inbox list \
             --all --json` from inside the orchestrator pane: {delivery_note}{}",
            cast.client_build,
            cast.pane_cli,
            cast.client_side.to_uppercase(),
            cast.daemon_side.to_uppercase(),
            cast.pane_cli,
            cast.pane_cli,
            refusal_note(coder_fetch.refused, ROLE_CODER),
        ),
    );
    // Each half names the operation it ran, its pane and its stretch of the
    // log; the fetch's own output is what a client-declared break may cite
    // (`breaks.rs`).
    if let Some(t) = ev.tells.last_mut() {
        t.part_ops = vec![
            PartOp::new("fetch", "fetch", coder_pane, span(fetch_from, listing_from)),
            PartOp::new(
                "listing",
                "listing",
                orchestrator_pane,
                span(listing_from, listing_to),
            ),
        ];
        t.client_outputs = client_output("fetch", coder_fetch.out.as_deref());
    }

    // Hooks. `work-done` first, `agent-event` last: a bare `AgentEvent` makes
    // the daemon classify that pane's agent type as `Pi`, which routes prompt
    // delivery differently and makes a delivered delegate briefly look
    // undelivered.
    //
    // The reviewer takes its own copy of the delegate first, as a worker does
    // before it reports. That is recorded, not judged: tell 3 is the delegate's
    // tell. A successful fetch drains this delegate before `agent-event` below;
    // a timeout does not establish that the reviewer's inbox is empty.
    let reviewer_fetch = fetch_in_pane(
        g,
        tui,
        cast,
        ev,
        (ROLE_REVIEWER, reviewer_pane),
        &delegate_sentinel,
    )?;
    ev.step(
        match reviewer_fetch
            .out
            .as_deref()
            .and_then(|out| fetched_id(out, &delegate_sentinel))
        {
            Some(id) => format!(
                "the `{ROLE_REVIEWER}` pane took its copy of the delegate from its inbox \
                 (message {id}) before reporting"
            ),
            None => format!(
                "the `{ROLE_REVIEWER}` pane's `inbox fetch` handed over no message carrying \
                 `{delegate_sentinel}`; it reports anyway"
            ),
        },
    );
    let work_done_sentinel = format!("XVER-WORKDONE-{nonce}");
    focus_role(tui, plan, ROLE_REVIEWER, ev)?;
    g.preconnect_logged(
        &format!("pane: {} work-done", cast.pane_cli_label),
        &plan.env,
        ev,
    )?;
    let report_from = log_len(&sb.log);
    type_into_pane(
        tui,
        &format!(
            "{} work-done --task \"{work_done_sentinel}\"",
            shell_word(&cast.pane_cli)
        ),
    );
    let mut refused = reviewer_fetch.refused || refused_by_lock(tui);
    // The report goes to the orchestrator's inbox; the orchestrator takes it
    // and its own listing must show it acknowledged — tell 3's evidence, for
    // the report travelling the other way.
    let report_fetch_from = log_len(&sb.log);
    let orchestrator_fetch = fetch_in_pane(
        g,
        tui,
        cast,
        ev,
        (ROLE_ORCHESTRATOR, orchestrator_pane),
        &work_done_sentinel,
    )?;
    let report_listing_from = log_len(&sb.log);
    let orchestrator_listing = capture_in_pane(
        g,
        tui,
        cast,
        ev,
        (ROLE_ORCHESTRATOR, orchestrator_pane),
        "list",
        &format!(
            "{} inbox list --json; echo \"exit=$?\"",
            shell_word(&cast.pane_cli)
        ),
    )?;
    let report_listing_to = log_len(&sb.log);
    let report_fetched = orchestrator_fetch.out.as_deref().is_some_and(|out| {
        captured_pane(out) == Some(orchestrator_pane)
            && fetched_id(out, &work_done_sentinel).is_some()
    });
    let (work_done_arrived, work_done_note) = judge_inbox_delivery(
        orchestrator_fetch.out.as_deref(),
        orchestrator_listing.out.as_deref(),
        &work_done_sentinel,
        orchestrator_pane,
        orchestrator_pane,
    );

    focus_role(tui, plan, ROLE_REVIEWER, ev)?;
    g.preconnect_logged(
        &format!("pane: {} agent-event", cast.pane_cli_label),
        &plan.env,
        ev,
    )?;
    let status_from = log_len(&sb.log);
    type_into_pane(
        tui,
        &format!("{} agent-event --type running", shell_word(&cast.pane_cli)),
    );
    refused |= refused_by_lock(tui);
    let client_cli = format!("{} CLI: daemon status", cast.client_side);
    let status_wait = poll_status(
        g,
        &cast.client_bin,
        &client_cli,
        DAEMON_TIMEOUT,
        ev,
        |rows| {
            rows.iter().any(|r| {
                r.role.contains(ROLE_REVIEWER) && !r.status.is_empty() && r.status != "Idle"
            })
        },
    )?;
    let status_to = log_len(&sb.log);
    // The status half is named `status` only when the daemon answered with
    // readable rows that never showed the change; a query that could not be
    // read is `status-query`, which no declared break explains (`breaks.rs`).
    let (status_part, status_ok, status_note, status_pane) = match &status_wait {
        StatusWait::Satisfied(rows) => {
            let row = rows.iter().find(|r| r.role.contains(ROLE_REVIEWER));
            (
                "status",
                true,
                format!(
                    "`daemon status --json`, asked by the {} binary of the {} daemon, reports the \
                     `{ROLE_REVIEWER}` pane as `{}`",
                    cast.client_side.to_uppercase(),
                    cast.daemon_side.to_uppercase(),
                    row.map(|r| r.status.clone()).unwrap_or_default()
                ),
                // The `work-done` half measured this pane too, and a declared
                // break that explains it names it (PRD #1666 part 3).
                row.map(|r| r.pane_id.clone()).filter(|p| !p.is_empty()),
            )
        }
        StatusWait::Unsatisfied(rows, why) => (
            "status",
            false,
            format!("the status never changed: {why}"),
            rows.iter()
                .find(|r| r.role.contains(ROLE_REVIEWER))
                .map(|r| r.pane_id.clone())
                .filter(|p| !p.is_empty()),
        ),
        StatusWait::Failing(why) => (
            "status-query",
            false,
            format!("the status could not be read: {why}"),
            None,
        ),
    };
    ev.tell_in_parts(
        "tell-4",
        "hooks (work-done, status) still arrived",
        &[("work-done", work_done_arrived), (status_part, status_ok)],
        format!(
            "work-done: issued `{} work-done --task \"{work_done_sentinel}\"` from inside the \
             `{ROLE_REVIEWER}` pane, then `{} inbox fetch --json` and `{} inbox list --json` from \
             inside the orchestrator pane: {work_done_note}\n\
             status: issued `{} agent-event --type running` from inside the `{ROLE_REVIEWER}` \
             pane, LAST as CLAUDE.md rule 12 requires. {status_note}{}",
            cast.pane_cli,
            cast.pane_cli,
            cast.pane_cli,
            cast.pane_cli,
            refusal_note(refused, ROLE_REVIEWER),
        ),
    );
    if let Some(t) = ev.tells.last_mut() {
        // The `work-done` half was reported from the reviewer's pane and
        // fetched and listed in the orchestrator's: three operations, each
        // with its pane and its stretch of the log, so a break explains it
        // only through the operation it acts on (`breaks.rs`). The report
        // runs until the half was measured, since the CLI typed into the pane
        // sends it while the harness has already moved on to the fetch. A
        // fetch that handed the report over leaves only the listing to have
        // failed, so the report and the fetch are not recorded then. The
        // status half names the reviewer's pane as `daemon status` reported
        // it.
        if !report_fetched {
            t.part_ops.push(PartOp::new(
                "work-done",
                "report",
                reviewer_pane,
                span(report_from, report_listing_to),
            ));
            t.part_ops.push(PartOp::new(
                "work-done",
                "fetch",
                orchestrator_pane,
                span(report_fetch_from, report_listing_from),
            ));
        }
        t.part_ops.push(PartOp::new(
            "work-done",
            "listing",
            orchestrator_pane,
            span(report_listing_from, report_listing_to),
        ));
        if let Some(pane) = &status_pane {
            t.part_ops.push(PartOp::new(
                status_part,
                "status",
                pane,
                span(status_from, status_to),
            ));
        }
        t.client_outputs = client_output("work-done", orchestrator_fetch.out.as_deref());
        t.subject_pane = status_pane;
    }

    // --- the branch-specific stimulus, reverse only --------------------------
    if cast.direction == Direction::Reverse {
        probes::run(&mut probes::Ctx {
            g,
            daemon: &mut *daemon,
            cast,
            tui: &mut *tui,
            ev: &mut *ev,
            phase: probes::Phase::BeforeTells,
        })?;
    }

    // --- tells 1 and 2, measured last so they cover the whole run ------------
    let listening = count_in_file(&sb.log, "Attach protocol listening");
    ev.tell(
        "tell-1",
        "exactly one `Attach protocol listening` line for the whole run",
        if listening == 1 {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        format!(
            "{} matched in {}. {}",
            match listening {
                1 => "1 line".to_string(),
                n => format!("{n} lines"),
            },
            sb.log.display(),
            match cast.direction {
                Direction::Forward =>
                    "Two would mean the branch TUI lazy-spawned its own daemon and this was a \
                     meaningless same-version test — the tell for BOTH the no-agents cause and \
                     the 30-second idle-window cause.",
                Direction::Reverse =>
                    "Two would mean a daemon other than the branch's started: the old client \
                     lazy-spawned its own (it did not find the branch daemon, or a 30-second idle \
                     window swallowed it), and every tell after that point was measured against \
                     a daemon of the old build.",
            }
        ),
    );

    let attach = g.matrix.attach();
    let listeners_at_end = proc::listeners_on(attach);
    let kernel_at_end = kernel_owner_line(attach);
    let exe_now = proc::exe_path(daemon.pid());
    let same_exe = exe_now.as_deref() == Some(cast.daemon_bin.as_path());
    let alive = !daemon.has_exited();
    let listener_verdict = match (&listeners_at_start, &listeners_at_end) {
        (Some(a), Some(b)) => Some(a == b && a.contains(&daemon.pid())),
        _ => None,
    };
    let (verdict, listener_note) = match listener_verdict {
        Some(true) if same_exe && alive => (Verdict::Pass, "matched at both ends".to_string()),
        Some(false) => (
            Verdict::Fail,
            format!(
                "CHANGED: {listeners_at_start:?} at the start, {listeners_at_end:?} at the end"
            ),
        ),
        Some(true) => (
            Verdict::Fail,
            format!(
                "the listener pid matched but the daemon is {} and /proc/{}/exe is {:?}, not the \
                 {} binary",
                if alive { "alive" } else { "GONE" },
                daemon.pid(),
                exe_now,
                cast.daemon_build
            ),
        ),
        None => (
            Verdict::NotChecked,
            "`ss -xlp` was unavailable or unparseable inside the namespace, so who owns the \
             endpoint was not measured"
                .to_string(),
        ),
    };
    // What this tell measures is the process: the pid, the executable behind it
    // and who holds the endpoint. It does not re-read a build id at the end,
    // so its title does not claim one (CLAUDE.md rule 17).
    ev.tell(
        "tell-2",
        "the same daemon process (pid and exe) held the attach endpoint end to end; its build \
         id is established indirectly",
        verdict,
        format!(
            "pid {} was alive at the start and {} at the end (pids are the run's private PID \
             namespace's).\n\
             /proc/{}/exe -> {:?} (the {} binary is {})\n\
             the build id is NOT re-read at the end. It rests on two earlier observations: the \
             executable above is the staged binary whose `daemon hello` build id is recorded \
             at the top of this file, and the mismatch prompt the {} TUI printed reported the \
             running daemon's build id and its own over the wire — see the excerpt.\n\
             `ss -xlp` on {}, inside the run's network namespace: {listener_note}\n\
             at the start, {kernel_at_start}\n\
             at the end, {kernel_at_end}",
            daemon.pid(),
            if alive { "alive" } else { "GONE" },
            daemon.pid(),
            exe_now,
            cast.daemon_build,
            cast.daemon_bin.display(),
            cast.client_side,
            attach.display(),
        ),
    );

    if plan.mode == EndpointMode::Resolved
        && cast.direction == Direction::Forward
        && !g.matrix.owns_per_uid(plan.uid)
    {
        // Only against an old daemon on the flat pair: against one that owns
        // the per-uid directory itself (v0.41.1 on) the directory exists
        // because that daemon made it, and says nothing about the branch.
        //
        // The change that makes `resolved` mode necessary (issue #1121) claims
        // its compatibility read is READ-ONLY: a branch build that found the old
        // daemon at the legacy address must never bind, create or unlink
        // anything at its own spelling. Recorded as an observation rather than
        // as a fifth tell — it is specific to one change's claim, where the four
        // tells are what CLAUDE.md rule 12 asks of every change.
        let own_dir = sandbox::per_uid_dir(plan.uid);
        ev.step(format!(
            "the branch build's own endpoint directory {} (inside the namespace; `{}` outside) {} \
             while it was attached to the old daemon",
            own_dir.display(),
            sb.fallback_tmp
                .join(own_dir.file_name().unwrap_or_default())
                .display(),
            if own_dir.exists() {
                "EXISTS — the branch build created its own spelling"
            } else {
                "does not exist — the compatibility read stayed read-only"
            }
        ));
    }
    if fallback_arm && cast.direction == Direction::Forward {
        let reached = ev
            .tells
            .iter()
            .filter(|t| t.id == "tell-1" || t.id == "tell-2")
            .all(|t| t.verdict == Verdict::Pass);
        ev.isolated(if reached {
            format!(
                "fallback arm confirmed: with the matrix above holding before the branch TUI \
                 started, tell 1 (no second daemon) and tell 2 (the same listener on `{}` at both \
                 ends) passing mean the branch TUI reached the {} daemon through {}",
                attach.display(),
                plan.previous,
                if g.matrix.owns_per_uid(plan.uid) {
                    "the per-uid fallback it binds as its primary, not the compatibility read"
                } else {
                    "the legacy flat address"
                }
            )
        } else {
            "fallback arm NOT confirmed: tell 1 or tell 2 did not pass, so which daemon the branch \
             TUI reached is not established"
                .to_string()
        });
    }
    if fallback_arm && cast.direction == Direction::Reverse {
        let reached = ev
            .tells
            .iter()
            .filter(|t| t.id == "tell-1" || t.id == "tell-2")
            .all(|t| t.verdict == Verdict::Pass);
        ev.isolated(if reached {
            format!(
                "fallback arm confirmed, reverse: the {} TUI printed the build-version mismatch \
                 prompt, and with the matrix above holding before it started, tell 1 (no second \
                 daemon) and tell 2 (the same listener on `{}` at both ends) passing mean it \
                 reached the branch daemon through its OWN resolution of the no-XDG, no-override \
                 fallback, at the address that daemon bound",
                cast.client_build,
                attach.display()
            )
        } else {
            format!(
                "fallback arm NOT confirmed, reverse: tell 1 or tell 2 did not pass, so which \
                 daemon the {} TUI reached is not established",
                cast.client_build
            )
        });
    }

    // --- the role set, measured at the end (reverse `generic` only) ----------
    if cast.direction == Direction::Reverse && plan.probe.asserts_role_set() {
        role_set(g, daemon, cast, ev, roles_before_attach)?;
    }

    // --- a stimulus that ends the daemon, after tells 1 and 2 ------------------
    if cast.direction == Direction::Reverse {
        probes::run(&mut probes::Ctx {
            g,
            daemon: &mut *daemon,
            cast,
            tui: &mut *tui,
            ev: &mut *ev,
            phase: probes::Phase::AfterTells,
        })?;
    }

    let deck_log = std::fs::read_to_string(&sb.log).unwrap_or_default();
    // A failed tell that a break declared by one build and not the other
    // accounts for, witnessed in this log or in the client's own output, is
    // that break's intended outcome (issue #1596).
    crate::breaks::explain(ev, plan.direction, &deck_log);
    ev.excerpt("sandbox deck.log (tail)", tail(&deck_log, 80));
    Ok(())
}

/// The reverse run's attached client never printed the mismatch prompt:
/// establish, by measurement, whether that is because it did not FIND the
/// branch daemon — and whether its fallback damaged anything.
///
/// Positive evidence is required for the classification. The old client must
/// have left a listener of its own in the namespace (the daemon it lazy-spawned),
/// whose holder is identified by its full identity as the old build running
/// `daemon serve` with this run's marker; without that, a missing prompt is an
/// unexplained scenario failure, not a discovery result. Then three collateral
/// checks, each a tell, decide between "the old client cannot discover the
/// branch daemon — and nothing else happened" and a FAIL:
///
/// 1. the branch daemon is untouched — same identity, still holding every
///    endpoint the matrix says it owns;
/// 2. it still runs every role of the orchestration;
/// 3. the old client's own daemon runs NONE of those roles. The old TUI restores
///    the saved session against an empty daemon, and a restored orchestration
///    re-spawns every role under a fresh orchestration id — which would be two
///    daemons running the same orchestration, not merely two daemons. An empty
///    listing counts only once the old TUI has drawn its main UI, which it does
///    after its restore decision; before that it is NOT CHECKED.
fn classify_undiscovered(
    g: &Guard<'_>,
    daemon: &mut SandboxProcess,
    cast: &Cast,
    tui: &mut pty::PtyDeck,
    ev: &mut Evidence,
) -> Result<(), Abort> {
    let plan = g.plan;
    let sb = g.sb;
    let all_roles = roles(plan);
    println!(
        "xver (inner): the {} TUI printed no mismatch prompt — measuring what it reached instead",
        cast.client_side
    );
    ev.step(format!(
        "the {} TUI printed NO build-version mismatch prompt within {UI_TIMEOUT:?}: it did not \
         reach the {} daemon, which holds {} live role(s). Measuring what it reached instead.",
        cast.client_side,
        cast.daemon_side,
        all_roles.len()
    ));

    // Who listens now, besides the daemon under test?
    let listeners = proc::unix_listeners().map_err(iso)?;
    let held = proc::socket_inodes(daemon.pid()).map_err(iso)?;
    let strays: Vec<proc::UnixListener> = listeners
        .iter()
        .filter(|l| !held.contains(&l.inode))
        .cloned()
        .collect();
    if strays.is_empty() {
        return Err(Abort::Scenario(format!(
            "the {} TUI printed no mismatch prompt and started no daemon of its own: nothing in \
             the namespace listens except the {} daemon, so the missing prompt is unexplained.\n\
             === {} TUI grid ===\n{}",
            cast.client_side,
            cast.daemon_side,
            cast.client_side,
            tui.grid()
        )));
    }
    let mut holders: Vec<i32> = Vec::new();
    for l in &strays {
        for pid in proc::owners_of(l.inode).map_err(iso)? {
            if !holders.contains(&pid) {
                holders.push(pid);
            }
        }
    }
    // The daemon is the holder whose parent is not itself a holder. A holder
    // besides it is a fork caught before it let go of what it inherited:
    // `arm_child_group_backstop`'s intermediate, which exits at once, or the
    // reaper it forks, in the moment before `close_all_descriptors` — a reaper
    // itself holds no descriptor at all (see `reaper_of`). One caught after
    // its intermediate exited has init for a parent, so it would be a second
    // root and abort the run below as unidentified: the safe direction.
    let roots: Vec<i32> = holders
        .iter()
        .copied()
        .filter(|p| proc::ppid(*p).is_none_or(|pp| !holders.contains(&pp)))
        .collect();
    let [root] = roots[..] else {
        return Err(iso(format!(
            "listeners the run did not start ({strays:?}) are held by {holders:?}, which is not \
             one daemon and its forks (roots {roots:?})"
        )));
    };
    let second_id = Identity::capture(root)
        .map_err(|e| iso(format!("the second listener's holder pid {root}: {e}")))?;
    let want_cmdline = vec![
        cast.client_bin.display().to_string(),
        "daemon".to_string(),
        "serve".to_string(),
    ];
    let marker_ok =
        second_id.environ.get("DAD_XVER_SANDBOX") == Some(&sb.root.display().to_string());
    if second_id.exe != cast.client_bin || second_id.cmdline != want_cmdline || !marker_ok {
        return Err(iso(format!(
            "a listener the run did not start is held by an unidentified process: {}",
            second_id.summary()
        )));
    }
    let second_paths: Vec<PathBuf> = strays.iter().map(|l| PathBuf::from(&l.path)).collect();
    *g.second.borrow_mut() = Some(SecondDaemon {
        identity: second_id.clone(),
        paths: second_paths.clone(),
    });
    ev.isolated(format!(
        "second daemon recorded by its full identity — the {} build running `daemon serve` with \
         this run's marker, lazy-spawned by the {} TUI — listening at {:?}: {}",
        cast.client_build,
        cast.client_side,
        second_paths,
        second_id.summary()
    ));

    // What the user saw — once there is positive evidence the old TUI got past
    // the point where it restores a session. It makes that decision during
    // startup, before its event loop draws a frame (see `role_set`), so its
    // main UI on screen means any restore it was going to do has been issued.
    // Without that evidence, collateral 3's "its own daemon runs none of the
    // roles" would also hold for a TUI that simply had not got that far.
    let reached_main_ui = tui.wait_for_grid(UI_TIMEOUT, main_ui_drawn);
    ev.step(format!(
        "the {} TUI {} its main UI (the stats bar every layout draws)",
        cast.client_side,
        if reached_main_ui {
            "has drawn"
        } else {
            "has NOT drawn"
        }
    ));
    ev.excerpt(
        format!(
            "what the {} TUI showed instead of the prompt",
            cast.client_side
        ),
        tui.grid(),
    );

    // Collateral 1: the daemon under test is untouched.
    let untouched = match daemon.identity.verify() {
        Ok(()) if !daemon.has_exited() => {
            let now = proc::unix_listeners().map_err(iso)?;
            let held_now = proc::socket_inodes(daemon.pid()).map_err(iso)?;
            g.matrix.held().all(|p| {
                let inodes = isolation::listening_inodes(&now, p);
                !inodes.is_empty() && inodes.iter().all(|i| held_now.contains(i))
            })
        }
        _ => false,
    };
    ev.tell(
        "collateral-1",
        format!("the {} daemon is untouched by the old client's fallback", cast.daemon_side),
        if untouched { Verdict::Pass } else { Verdict::Fail },
        format!(
            "pid {} {}; its recorded identity {}; it {} every endpoint the matrix says it holds ({})",
            daemon.pid(),
            if daemon.has_exited() { "has EXITED" } else { "is alive" },
            if daemon.identity.verify().is_ok() { "still verifies" } else { "NO LONGER verifies" },
            if untouched { "still holds" } else { "does NOT hold" },
            g.matrix
                .held()
                .map(|p| format!("`{}`", p.display()))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    );

    // Collateral 2: its roles survived.
    let every_role = |rows: &[StatusRow]| {
        all_roles
            .iter()
            .all(|r| rows.iter().any(|row| row.role.contains(r.as_str())))
    };
    let daemon_cli = format!(
        "{} CLI: daemon status (after the old client's fallback)",
        cast.daemon_side
    );
    let own = if untouched {
        wait_for_status(
            g,
            &cast.daemon_bin,
            &daemon_cli,
            STEP_TIMEOUT,
            ev,
            every_role,
        )?
    } else {
        Err("the daemon under test is not intact, so it was not asked".to_string())
    };
    ev.tell(
        "collateral-2",
        format!("the {} daemon still runs every role", cast.daemon_side),
        if own.is_ok() {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        match &own {
            Ok(rows) => format!(
                "`daemon status --json`, asked by the {} binary (which resolves the {} daemon's \
                 own endpoint), lists {}",
                cast.daemon_side,
                cast.daemon_side,
                rows.iter()
                    .map(|r| format!("{} ({}, {})", r.role, r.pane_id, r.status))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Err(e) => e.clone(),
        },
    );

    // Collateral 3: the old client's own daemon runs none of them. A restore
    // spawns its roles before the old TUI's first frame (v0.41.0's `run_tui`
    // restores at startup and first calls `terminal.draw` in its event loop),
    // which `reached_main_ui` above establishes; polling for a while rather than
    // asking once also catches a role that registers or respawns late.
    let client_cli = format!(
        "{} CLI: daemon status (the {} TUI's own daemon)",
        cast.client_side, cast.client_side
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut seen: Vec<StatusRow> = Vec::new();
    // The LAST poll's error, if the last poll failed.
    let mut last_err: Option<String>;
    loop {
        match daemon_status(g, &cast.client_bin, &client_cli, ev)? {
            Ok(rows) => {
                for r in rows {
                    if !seen
                        .iter()
                        .any(|s| s.agent_id == r.agent_id && s.pane_id == r.pane_id)
                    {
                        seen.push(r);
                    }
                }
                last_err = None;
            }
            Err(e) => last_err = Some(e),
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(1000));
    }
    let duplicated: Vec<&StatusRow> = seen
        .iter()
        .filter(|r| all_roles.iter().any(|role| r.role.contains(role.as_str())))
        .collect();
    let (verdict3, detail3) = match (&last_err, duplicated.is_empty()) {
        (Some(e), _) if seen.is_empty() => (
            Verdict::NotChecked,
            format!(
                "the {} CLI could not ask its own daemon what it runs: {e}",
                cast.client_side
            ),
        ),
        // Finding roles is positive evidence on its own; finding NONE is only
        // evidence once the TUI is known to be past its restore decision.
        (_, true) if !reached_main_ui => (
            Verdict::NotChecked,
            format!(
                "the {} TUI's own daemon listed none of the roles for 15 s, but the {} TUI never \
                 drew its main UI within {UI_TIMEOUT:?}, so it is not established that it had \
                 reached its session-restore decision — an empty listing measures nothing",
                cast.client_side, cast.client_side
            ),
        ),
        (_, true) => (
            Verdict::Pass,
            format!(
                "the {} TUI had drawn its main UI, so it was past its session-restore decision; \
                 then for 15 s, `daemon status --json` asked by the {} binary — which resolves the \
                 address its own daemon bound — listed {}",
                cast.client_side,
                cast.client_side,
                if seen.is_empty() {
                    "no agents at all".to_string()
                } else {
                    seen.iter()
                        .map(|r| format!("{} ({}, role `{}`)", r.agent_id, r.pane_id, r.role))
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            ),
        ),
        (_, false) => (
            Verdict::Fail,
            format!(
                "the {} TUI's OWN daemon now runs {} of the {} daemon's roles: {}. The {} TUI \
                 restored the saved session against its fresh, empty daemon and re-spawned the \
                 orchestration there — so two daemons now run the same orchestration's roles, \
                 not merely two daemons on one host",
                cast.client_build,
                duplicated.len(),
                cast.daemon_side,
                duplicated
                    .iter()
                    .map(|r| format!(
                        "{} ({}, role `{}`, {})",
                        r.agent_id, r.pane_id, r.role, r.status
                    ))
                    .collect::<Vec<_>>()
                    .join(", "),
                cast.client_side
            ),
        ),
    };
    ev.tell(
        "collateral-3",
        format!(
            "the {} TUI's own daemon runs none of the {} daemon's roles",
            cast.client_side, cast.daemon_side
        ),
        verdict3,
        detail3,
    );
    ev.excerpt(
        format!("the {} TUI after 15 s", cast.client_side),
        tui.grid(),
    );
    // The process tree under each daemon, read from /proc rather than from
    // either daemon's own report: separate role processes under the second
    // daemon are what "two daemons run the same orchestration" means, and a
    // reader should not have to take a status reply's word for it.
    let tree = |pid: i32| {
        let d = proc::descendants(pid);
        let lines: Vec<String> = d
            .iter()
            .map(|(p, c)| format!("  pid {p}: {}", c.join(" ")))
            .collect();
        (d.len(), lines.join("\n"))
    };
    let (n_daemon, t_daemon) = tree(daemon.pid());
    let (n_second, t_second) = tree(second_id.pid);
    ev.excerpt(
        "process tree under each daemon, from /proc (a census; nothing here is signalled by it)",
        format!(
            "the {} daemon, pid {} — {n_daemon} descendant(s):\n{t_daemon}\n\nthe second \
             daemon ({} build), pid {} — {n_second} descendant(s):\n{t_second}",
            cast.daemon_build,
            daemon.pid(),
            cast.client_build,
            second_id.pid
        ),
    );

    let attach_lines: Vec<String> = std::fs::read_to_string(&sb.log)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.contains("Attach protocol listening"))
        .map(str::to_string)
        .collect();
    ev.discovery = Some(format!(
        "The {client} TUI (`{client_bin}`), started with the same environment as every other \
         client of the run, printed no build-version mismatch prompt and never reached the \
         {daemon} daemon (pid {dpid}) listening at {owned}.\n\
         Instead it lazy-spawned a daemon of its own build — pid {spid}, `{sexe}` \
         `daemon serve`, identified by its full identity — which bound {spaths}. The old TUI's \
         screen, recorded in the excerpts below, carries no warning about any of it.\n\
         `Attach protocol listening` lines in the run's log: {n} — {lines}\n\
         The collateral tells below decide whether that fallback left the {daemon} daemon and \
         its orchestration alone.",
        client = cast.client_build,
        client_bin = cast.client_bin.display(),
        daemon = cast.daemon_build,
        dpid = daemon.pid(),
        owned = g
            .matrix
            .held()
            .map(|p| format!("`{}`", p.display()))
            .collect::<Vec<_>>()
            .join(" and "),
        spid = second_id.pid,
        sexe = second_id.exe.display(),
        spaths = second_paths
            .iter()
            .map(|p| format!("`{}`", p.display()))
            .collect::<Vec<_>>()
            .join(" and "),
        n = attach_lines.len(),
        lines = attach_lines
            .iter()
            .map(|l| format!("`{}`", l.trim()))
            .collect::<Vec<_>>()
            .join("; "),
    ));
    ev.excerpt(
        "sandbox deck.log (tail)",
        tail(&std::fs::read_to_string(&sb.log).unwrap_or_default(), 80),
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// The role set: one orchestration, under one daemon
// ---------------------------------------------------------------------------

/// One process of the run's PID namespace, as the `role-set` census reads it
/// from `/proc`.
///
/// Every field that can fail to read is an `Option`, and `None` is never
/// treated as the harmless value: a reaper exemption (see [`reaper_of`]) needs
/// each of its facts read, not assumed.
#[derive(Clone, Debug)]
pub(crate) struct CensusProc {
    pub pid: i32,
    /// Field 4 of `/proc/<pid>/stat`.
    pub ppid: Option<i32>,
    /// Fields 5 and 6 of `/proc/<pid>/stat`: process group and session.
    pub pgrp_session: Option<(i32, i32)>,
    /// `/proc/<pid>/exe`.
    pub exe: Option<PathBuf>,
    pub cmdline: Vec<String>,
    /// The whole initial environment, `/proc/<pid>/environ`.
    pub environ: Option<BTreeMap<String, String>>,
    /// `DOT_AGENT_DECK_PANE_ID` from its initial environment: the daemon sets
    /// it on every pane process it spawns, and a process started inside a pane
    /// inherits it.
    pub pane_id: Option<String>,
    /// Where each open descriptor points, from `/proc/<pid>/fd`.
    pub fds: Option<Vec<String>>,
    /// Whether its parent chain reaches the daemon under test.
    pub under_daemon: bool,
}

/// Everything [`judge_role_set`] decides on.
pub(crate) struct RoleSetInput<'a> {
    /// The fixture's roles, in card order.
    pub roles: &'a [String],
    /// The daemon's listing after the detach, before the second TUI existed.
    pub before: &'a [StatusRow],
    /// The daemon's listing at the end of the run, or why it could not be read.
    pub now: Result<&'a [StatusRow], &'a str>,
    /// Every process of the PID namespace, or why `/proc` could not be read.
    pub census: Result<&'a [CensusProc], &'a str>,
    /// The daemon under test, as recorded at spawn and re-verified before every
    /// client since: its exe, exact command line and whole initial environment
    /// are what a reaper, a fork of it, carries too.
    pub daemon: &'a Identity,
}

/// The variable `arm_child_group_backstop` (`src/wrap.rs`) reads before it
/// forks a reaper at all: without a positive whole number of seconds in it, it
/// returns having forked nothing.
const MAX_LIFETIME_VAR: &str = "DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS";

/// At most this many descriptor targets are quoted per process in a problem.
const FDS_QUOTED: usize = 6;

/// Every process in `census` whose parent chain, as the census read it,
/// passes through `root` (not `root` itself), in census order.
fn census_descendants(census: &[CensusProc], root: i32) -> Vec<&CensusProc> {
    let mut found: std::collections::BTreeSet<i32> = std::collections::BTreeSet::new();
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        for p in census {
            if p.ppid == Some(parent) && p.pid != root && found.insert(p.pid) {
                frontier.push(p.pid);
            }
        }
    }
    census.iter().filter(|p| found.contains(&p.pid)).collect()
}

/// Whether `p` — a `daemon serve` process that is not the daemon — is one of
/// the daemon's per-pane lifetime-cap reapers, decided by what it IS rather
/// than by where it sits in the tree. `Ok` carries the evidence; `Err` names
/// every criterion that did not hold, and any one of them keeps `p` a problem.
///
/// Where it sits cannot decide it. `arm_child_group_backstop` forks an
/// intermediate that `setsid`s, forks the reaper and exits at once, so the
/// reaper is reparented — to the namespace's init here, where nothing sets a
/// subreaper — and is outside the daemon's tree for the rest of its life.
/// That is how the #1179 control's three reapers were once reported as three
/// second daemons.
///
/// What it is, each read from `/proc`, never inferred from an unreadable field:
///
/// 1. **It holds no socket** — no `socket:[…]` descriptor of any kind,
///    listening or connected, Unix or not. Stricter than asking whether one is
///    in `/proc/net/unix`; a deck daemon serves its clients through sockets.
/// 2. **It is nobody's ancestor.** No process in the census descends from it,
///    so none carrying a pane id does; the reaper forks nothing. Every census
///    process's parent must have been read, or that is not established.
/// 3. **It has a reaper's identity** — the evidence `src/wrap.rs` actually
///    produces, all of it together:
///    - the daemon's exe, exact command line and **whole initial
///      environment**. A `fork` without an `exec` keeps all three, the
///      environment byte for byte (`/proc/<pid>/environ` reads the block laid
///      out at the daemon's `execve`, which the fork copies); an exec'd daemon
///      has whatever environment its spawner passed.
///    - that environment names a lifetime cap, the only condition under which
///      a reaper is forked at all (see [`MAX_LIFETIME_VAR`]).
///    - an **empty** descriptor table. `close_all_descriptors` closes every
///      inherited descriptor, 0/1/2 included; this binary started by `execve`
///      runs with 0/1/2 open (Rust's runtime reopens `/dev/null` over any that
///      are closed at startup), and a serving daemon holds far more. This is
///      the first of the two discriminators `arm_child_group_backstop`'s own
///      docs record as measured on a live reaper.
///    - process group == session != its own pid, the second: both name the
///      intermediate that `setsid`'d before forking it.
///
/// Not used: the parent pid, which says where it sits (init, or whichever
/// subreaper is nearest) rather than what it is, and is recorded as context
/// only; and `DOT_AGENT_DECK_TEST_LIFETIME_TAG` (#861), which the reaper holds
/// only in memory — it is passed through the fork as an argument and set on the
/// pane's environment, not the reaper's, so nothing of it can be read off one.
///
/// A fork caught in the moment before it closes what it inherited still holds
/// the daemon's sockets and fails criterion 1 — the safe direction.
fn reaper_of(
    p: &CensusProc,
    census: &[CensusProc],
    daemon: &Identity,
) -> Result<String, Vec<String>> {
    let mut failed = Vec::new();
    let quote = |fds: &[&String]| {
        let shown: Vec<&str> = fds.iter().take(FDS_QUOTED).map(|s| s.as_str()).collect();
        if fds.len() > FDS_QUOTED {
            format!("{shown:?} and {} more", fds.len() - FDS_QUOTED)
        } else {
            format!("{shown:?}")
        }
    };

    // 1. No socket (and, for criterion 3, no descriptor at all).
    match &p.fds {
        None => failed.push("its descriptor table could not be read".to_string()),
        Some(fds) => {
            let (sockets, other): (Vec<&String>, Vec<&String>) =
                fds.iter().partition(|t| t.starts_with("socket:"));
            if !sockets.is_empty() {
                failed.push(format!(
                    "it holds {} socket(s) {}",
                    sockets.len(),
                    quote(&sockets)
                ));
            }
            if !other.is_empty() {
                failed.push(format!(
                    "it holds {} other descriptor(s) {} — a reaper closes every one it \
                     inherited, 0/1/2 included",
                    other.len(),
                    quote(&other)
                ));
            }
        }
    }

    // 2. Nobody's ancestor.
    let unread: Vec<i32> = census
        .iter()
        .filter(|q| q.ppid.is_none())
        .map(|q| q.pid)
        .collect();
    if !unread.is_empty() {
        failed.push(format!(
            "the parent of pid(s) {unread:?} could not be read, so it is not established that \
             none of them descends from it"
        ));
    }
    let below = census_descendants(census, p.pid);
    if !below.is_empty() {
        let panes = below.iter().filter(|q| q.pane_id.is_some()).count();
        failed.push(format!(
            "it is an ancestor of {} process(es) [{}], {panes} of them carrying a pane id",
            below.len(),
            below
                .iter()
                .map(|q| match &q.pane_id {
                    Some(pane) => format!("pid {} (pane {pane})", q.pid),
                    None => format!("pid {}", q.pid),
                })
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    // 3. A reaper's identity.
    match &p.exe {
        Some(exe) if *exe == daemon.exe => {}
        Some(exe) => failed.push(format!(
            "its exe `{}` is not the daemon's `{}`",
            exe.display(),
            daemon.exe.display()
        )),
        None => failed.push("its exe could not be read".to_string()),
    }
    if p.cmdline != daemon.cmdline {
        failed.push(format!(
            "its command line {:?} is not the daemon's exact {:?}",
            p.cmdline, daemon.cmdline
        ));
    }
    match &p.environ {
        Some(env) if *env == daemon.environ => {}
        Some(env) => {
            // Names only: which entries differ is the evidence, and the values
            // are nobody's business in a report.
            let differing: Vec<&str> = env
                .keys()
                .chain(daemon.environ.keys())
                .filter(|k| env.get(*k) != daemon.environ.get(*k))
                .map(String::as_str)
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            failed.push(format!(
                "its initial environment is not the daemon's (entries that differ: {differing:?})"
            ));
        }
        None => failed.push("its initial environment could not be read".to_string()),
    }
    let cap = daemon
        .environ
        .get(MAX_LIFETIME_VAR)
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0);
    if cap.is_none() {
        failed.push(format!(
            "the daemon's environment names no lifetime cap (`{MAX_LIFETIME_VAR}`), and without \
             one the daemon forks no reaper"
        ));
    }
    match p.pgrp_session {
        Some((pgrp, sid)) if pgrp == sid && pgrp != p.pid => {}
        Some((pgrp, sid)) => failed.push(format!(
            "its process group {pgrp} and session {sid} are not a reaper's, whose group and \
             session both name the intermediate that `setsid`'d before forking it and never \
             its own pid"
        )),
        None => failed.push("its process group and session could not be read".to_string()),
    }

    if !failed.is_empty() {
        return Err(failed);
    }
    let (pgrp, _) = p.pgrp_session.unwrap_or_default();
    Ok(format!(
        "pid {}: no descriptor at all, so no socket; nobody's ancestor; the daemon's exe, exact \
         command line and whole initial environment, which names a lifetime cap of {} s; process \
         group = session = {pgrp} ≠ {}; parent pid {}",
        p.pid,
        cap.unwrap_or_default(),
        p.pid,
        p.ppid.map_or_else(|| "?".to_string(), |pp| pp.to_string())
    ))
}

/// `<bin> daemon serve`, whatever the binary.
fn is_daemon_serve(cmdline: &[String]) -> bool {
    cmdline.len() >= 3 && cmdline[1] == "daemon" && cmdline[2] == "serve"
}

/// The rows a role is listed under. `contains`, as every other role match in
/// this harness: the orchestrator's row reads `orchestrator (orchestrator)`, and
/// no fixture role's name is a substring of another's.
fn rows_for<'r>(rows: &'r [StatusRow], role: &str) -> Vec<&'r StatusRow> {
    rows.iter().filter(|r| r.role.contains(role)).collect()
}

/// Decide the `role-set` tell: at the end of the run exactly ONE set of the
/// orchestration's roles exists, it is the set the setup TUI brought up, and it
/// runs under the one listening daemon.
///
/// Tell 1 catches a second daemon. It cannot catch the other shape an old
/// client's session restore can take — a role set spawned INTO the existing
/// daemon, which leaves one daemon running two orchestrations — and this is the
/// check that does. Each clause needs positive evidence:
///
/// 1. the daemon lists each role exactly once, on the pane it had after the
///    detach (a restore that duplicated a role lists it twice; one that
///    replaced the set moves it to another pane);
/// 2. each listed role pane is backed by a live process under the daemon;
/// 3. every process carrying a pane id is under the daemon — a pane process
///    anywhere else belongs to a role set some other process spawned;
/// 4. no `daemon serve` process runs besides the daemon and its per-pane
///    lifetime-cap reapers — and a reaper is recognised by what it is, each
///    fact read from `/proc` (see [`reaper_of`]): no socket, nobody's
///    ancestor, and a fork of the daemon's with a reaper's signature. Not by
///    its place in the tree, because a reaper is reparented to init as soon as
///    the intermediate that forked it exits, which it does at once. Anything
///    that fails one of those is a problem, whatever its command line.
///
/// A listing or census that could not be read is NOT CHECKED, never a pass.
pub(crate) fn judge_role_set(i: &RoleSetInput<'_>) -> (Verdict, String) {
    let now = match i.now {
        Ok(rows) => rows,
        Err(e) => {
            return (
                Verdict::NotChecked,
                format!("the daemon's listing at the end of the run could not be read: {e}"),
            );
        }
    };
    let daemon_pid = i.daemon.pid;
    let census = match i.census {
        Ok(c) if c.iter().any(|p| p.pid == daemon_pid) => c,
        Ok(_) => {
            return (
                Verdict::NotChecked,
                format!(
                    "the /proc census did not see the daemon (pid {daemon_pid}), so it is not a \
                     census of this run"
                ),
            );
        }
        Err(e) => {
            return (
                Verdict::NotChecked,
                format!("the PID namespace could not be censused: {e}"),
            );
        }
    };
    let panes = |rows: &[&StatusRow]| {
        rows.iter()
            .map(|r| r.pane_id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut problems = Vec::new();
    let mut lines = Vec::new();
    for role in i.roles {
        let listed = rows_for(now, role);
        let before = rows_for(i.before, role);
        if listed.len() != 1 {
            problems.push(format!(
                "`{role}` is listed {} time(s), on pane(s) [{}] — expected exactly once",
                listed.len(),
                panes(&listed)
            ));
        }
        if before.len() != 1 {
            problems.push(format!(
                "`{role}` was listed {} time(s) after the detach, before the second TUI existed",
                before.len()
            ));
        }
        if let ([l], [b]) = (&listed[..], &before[..])
            && l.pane_id != b.pane_id
        {
            problems.push(format!(
                "`{role}` is on pane {} now but was on pane {} after the detach — the role was \
                 replaced",
                l.pane_id, b.pane_id
            ));
        }
        let mut backing = Vec::new();
        for row in &listed {
            let procs: Vec<i32> = census
                .iter()
                .filter(|p| p.under_daemon && p.pane_id.as_deref() == Some(row.pane_id.as_str()))
                .map(|p| p.pid)
                .collect();
            if procs.is_empty() {
                problems.push(format!(
                    "`{role}`'s pane {} has no live process under the daemon (pid {daemon_pid})",
                    row.pane_id
                ));
            }
            backing.push(format!("pane {} → pid(s) {procs:?}", row.pane_id));
        }
        lines.push(format!(
            "`{role}`: listed {}× now [{}], {}× after the detach [{}]; {}",
            listed.len(),
            panes(&listed),
            before.len(),
            panes(&before),
            if backing.is_empty() {
                "no pane to back".to_string()
            } else {
                backing.join("; ")
            }
        ));
    }
    let stray_panes: Vec<&CensusProc> = census
        .iter()
        .filter(|p| p.pane_id.is_some() && !p.under_daemon)
        .collect();
    for p in &stray_panes {
        problems.push(format!(
            "pid {} ({}) carries pane id {} but is NOT under the daemon (pid {daemon_pid})",
            p.pid,
            p.cmdline.join(" "),
            p.pane_id.as_deref().unwrap_or_default(),
        ));
    }
    let mut reapers = Vec::new();
    let mut other_daemons = 0;
    for p in census
        .iter()
        .filter(|p| is_daemon_serve(&p.cmdline) && p.pid != daemon_pid)
    {
        match reaper_of(p, census, i.daemon) {
            Ok(evidence) => reapers.push(evidence),
            Err(failed) => {
                other_daemons += 1;
                problems.push(format!(
                    "a `daemon serve` process other than the daemon and its lifetime-cap \
                     reapers: pid {} ({}) — {}",
                    p.pid,
                    p.cmdline.join(" "),
                    failed.join("; ")
                ));
            }
        }
    }
    let pane_procs = census.iter().filter(|p| p.pane_id.is_some()).count();
    let detail = format!(
        "{}\n\
         /proc census of the PID namespace: {} process(es); {pane_procs} carry a pane id, {} of \
         them outside the daemon's tree; {other_daemons} `daemon serve` process(es) besides the \
         daemon (pid {daemon_pid}) and its {} lifetime-cap reaper(s), each recognised by what it \
         is rather than where it sits{}\n\
         {}",
        lines.join("\n"),
        census.len(),
        stray_panes.len(),
        reapers.len(),
        if reapers.is_empty() {
            ".".to_string()
        } else {
            format!(":\n  - {}", reapers.join("\n  - "))
        },
        if problems.is_empty() {
            "exactly one set of the orchestration's roles, the one brought up before the second \
             TUI attached, under the one daemon"
                .to_string()
        } else {
            format!("PROBLEMS: {}", problems.join("; "))
        }
    );
    (
        if problems.is_empty() {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        detail,
    )
}

/// Every process in the run's PID namespace, for [`judge_role_set`].
fn census(daemon_pid: i32) -> Result<Vec<CensusProc>, String> {
    let under: std::collections::BTreeSet<i32> = proc::descendants(daemon_pid)
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    let mut out = Vec::new();
    for pid in proc::pids()? {
        // Gone between the listing and this read: not a process of the run's
        // end state.
        let Some(cmdline) = proc::cmdline(pid) else {
            continue;
        };
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok();
        let environ = proc::environ(pid);
        out.push(CensusProc {
            pid,
            ppid: stat.as_deref().and_then(proc::parse_ppid),
            pgrp_session: stat.as_deref().and_then(proc::parse_pgrp_session),
            exe: proc::exe_path(pid),
            cmdline,
            pane_id: environ
                .as_ref()
                .and_then(|e| e.get("DOT_AGENT_DECK_PANE_ID").cloned()),
            environ,
            fds: proc::fd_targets(pid).ok(),
            under_daemon: under.contains(&pid),
        });
    }
    Ok(out)
}

/// The `role-set` tell (see [`judge_role_set`]), read at the end of the run.
///
/// Its timing rests on positive evidence rather than on a pause. The old TUI
/// makes its session-restore decision synchronously during startup, before its
/// event loop draws a frame — v0.41.0's `run_tui` hydrates from the daemon
/// first and applies the saved snapshot only when hydration produced no pane,
/// spawning each restored role through `open_orchestration_tab` before the loop
/// starts. By the time this runs, that TUI has drawn its orchestration after
/// the declined prompt and has been driven through tells 3 and 4, so any role
/// its restore spawned is already in the listing.
fn role_set(
    g: &Guard<'_>,
    daemon: &mut SandboxProcess,
    cast: &Cast,
    ev: &mut Evidence,
    before: &[StatusRow],
) -> Result<(), Abort> {
    let all_roles = roles(g.plan);
    let label = format!("{} CLI: daemon status (role set)", cast.daemon_side);
    // Behind the pre-connect assertion, which also re-proves that every
    // listening socket in the namespace is the daemon's.
    let now = daemon_status(g, &cast.daemon_bin, &label, ev)?;
    let census = census(daemon.pid());
    let (verdict, detail) = judge_role_set(&RoleSetInput {
        roles: &all_roles,
        before,
        now: now.as_deref().map_err(String::as_str),
        census: census.as_deref().map_err(String::as_str),
        daemon: &daemon.identity,
    });
    ev.tell(
        "role-set",
        format!(
            "exactly one set of the orchestration's roles, under the one {} daemon",
            cast.daemon_side
        ),
        verdict,
        format!(
            "`daemon status --json`, asked by the {} binary behind the pre-connect assertion \
             (which re-proved every listening socket in the namespace is the daemon's), and a \
             /proc census, both read after tells 1 and 2. The {} TUI made its session-restore \
             decision during startup, before its first frame; it had drawn the orchestration \
             and been driven through tells 3 and 4 before this was read.\n{detail}",
            cast.daemon_side, cast.client_build
        ),
    );
    Ok(())
}

/// Whether a deck's screen shows its main UI — the stats bar every layout
/// draws, ` <n> active` (`render_stats_bar`, "Always show active count", in
/// v0.41.0 and every branch this sweeps), wherever on its row the layout puts
/// it: a count of digits, at the start of the row or after a space, then
/// ` active`. The mismatch prompt and a startup that has not reached the event
/// loop draw no such text.
pub(crate) fn main_ui_drawn(grid: &str) -> bool {
    grid.lines().any(|l| {
        l.match_indices(" active").any(|(at, _)| {
            let head = &l[..at];
            let count = head.len() - head.trim_end_matches(|c: char| c.is_ascii_digit()).len();
            let before = &head[..head.len() - count];
            count > 0 && (before.is_empty() || before.ends_with(' '))
        })
    })
}

/// Drive the production new-pane flow to open the fixture's single
/// orchestration against the deck's current directory.
///
/// The mode-chip row comes in two orders, and the run meets both, since the
/// setup TUI is the old build forward and the branch in reverse. Builds before
/// issue #2895 draw `[No mode] [Orch: xver] [schedule] …` with No mode
/// selected, so ONE Right selects the orchestration. From #2895 the row is
/// `[dispatcher] [No mode] [Orch: xver] …`, and in a git repository, which the
/// sandbox project is, the form opens on dispatcher (its title reads `New
/// Agent — dispatcher mode`), so a first Right moves to No mode and a second
/// selects the orchestration. Selecting one hides the Command field, so the
/// second Enter submits.
///
/// Every key is sent only once the screen shows the state that key is meant
/// for, never after a fixed pause that assumes the previous key has taken
/// effect — on a loaded box no pause is long enough to be sure of that. Each
/// marker below is text the state it confirms draws and the state before it
/// does not, in `src/app/ui.rs` of v0.41.0 and of every branch this sweeps: the
/// setup TUI is the old build forward and the branch in reverse.
///
/// Returns only once the deck has finished opening the orchestration — see
/// [`wait_for_orchestration_open`] for why the next keystroke depends on that.
///
/// A build carrying PRD #1885 asks, before it opens an orchestration whose
/// project config nobody approved, to approve its commands and prompts — the
/// sandbox project's config is new on every run, so the branch's TUI asks each
/// time it is the setup TUI (the reverse pairing). That prompt is answered with
/// `a` once its approve label is on screen, as the person opening the
/// orchestration would; the answer is `true` when it was.
/// The form's title while its dispatcher chip is selected (`src/app/ui.rs`, issue
/// #2895), which a build that opens on dispatcher draws and no other state of
/// the form does.
const DISPATCHER_FORM_TITLE: &str = "dispatcher mode";

fn open_orchestration(deck: &pty::PtyDeck) -> Result<bool, String> {
    deck.send(b"\x0e"); // Ctrl+N -> directory picker
    // The picker's own footer (`render_dir_picker`); the dashboard draws none
    // of it.
    if !deck.wait_for_grid_string("Space: select", UI_TIMEOUT) {
        return Err(format!(
            "Ctrl+N never opened the directory picker.\n=== grid ===\n{}",
            deck.grid()
        ));
    }
    deck.send(b" "); // Space -> confirm the current dir -> new-pane form
    if !deck.wait_for_grid_string("No mode", UI_TIMEOUT) {
        return Err(format!(
            "the new-pane form never appeared.\n=== grid ===\n{}",
            deck.grid()
        ));
    }
    // Issue #2895's form opens on dispatcher in a repository: step to No mode
    // first, and wait for the title to drop its mode before the next key.
    if deck.grid().contains(DISPATCHER_FORM_TITLE) {
        deck.send(b"\x1b[C"); // Right -> [No mode]
        if !deck.wait_for_grid(STEP_TIMEOUT, |g| {
            g.contains("No mode") && !g.contains(DISPATCHER_FORM_TITLE)
        }) {
            return Err(format!(
                "Right never moved the form off its dispatcher default.\n=== grid ===\n{}",
                deck.grid()
            ));
        }
    }
    deck.send(b"\x1b[C"); // Right -> [Orch: xver]
    // Selecting an orchestration hides the Command field
    // (`command_visible` is `selected_orchestration().is_none()`), and that
    // is the selection's only change in the grid's text: the chip row names
    // `[Orch: xver]` whichever chip is selected, and the form's `Dir:` line
    // carries the sandbox path, which contains `xver` too.
    if !deck.wait_for_grid(STEP_TIMEOUT, |g| {
        g.contains("No mode") && !g.contains("Command:")
    }) {
        return Err(format!(
            "the orchestration chip never became selected (the Command field is still \
             shown).\n=== grid ===\n{}",
            deck.grid()
        ));
    }
    deck.send(b"\r"); // Mode -> Name
    // Focus on Name with the Command field hidden is the one state whose footer
    // offers `Enter: submit` (`new_pane_form_footer_hint`); on Mode it reads
    // `Enter: next`.
    if !deck.wait_for_grid_string("Enter: submit", STEP_TIMEOUT) {
        return Err(format!(
            "Enter never moved focus from Mode to Name, or the form refuses to submit \
             (its footer does not offer `Enter: submit`).\n=== grid ===\n{}",
            deck.grid()
        ));
    }
    deck.send(b"\r"); // submit
    let approved = approve_trust_prompt_if_shown(deck);
    wait_for_orchestration_open(deck)?;
    Ok(approved)
}

/// PRD #1885's trust prompt: its title, and the approve key's label as the
/// New Agent form's prompt draws it (`src/app/trust_prompt.rs`).
const TRUST_PROMPT_TITLE: &str = "Review project commands";
const TRUST_PROMPT_APPROVE: &str = "a approve and start";

/// After the New Agent form's submit: wait until the deck either shows the
/// trust prompt's approve label or has opened the orchestration, and answer a
/// shown prompt with `a`. The label being on screen is what the deck itself
/// requires before it takes `a` (its confirmation draw-gate), so the key is
/// never typed ahead of the prompt. A deck that opened the orchestration, or
/// one that did neither in time, is left to [`wait_for_orchestration_open`] to
/// judge.
fn approve_trust_prompt_if_shown(deck: &pty::PtyDeck) -> bool {
    let settled = deck.wait_for_grid(UI_TIMEOUT, |g| {
        g.contains(TRUST_PROMPT_APPROVE) || footer_mode(g) == Some(FooterMode::Typing)
    });
    if settled && deck.grid().contains(TRUST_PROMPT_APPROVE) {
        deck.send(b"a");
        return true;
    }
    false
}

/// Wait until the deck has finished opening the orchestration it was just
/// asked for: its footer reads ` TYPING `, on the start role's pane.
///
/// **This wait is what keeps step 3's `Ctrl+C` out of the orchestrator pane
/// (issue #1579).** The deck handles the submit in one pass that redraws
/// nothing until it ends: it spawns every role pane through the daemon, and
/// only then focuses the start role and sets `PaneInput` (the orchestration arm
/// of the new-pane form's submit in `src/app/ui.rs`). The daemon lists the roles as
/// they spawn, so `daemon status` can name all of them while the screen still
/// shows the new-pane form's last frame — and that form draws a ` COMMAND `
/// chip (`mode_chip_label` gives every mode but `PaneInput` and the two inline
/// prompts the ` COMMAND ` chip). [`ensure_command_mode`] reading that stale
/// chip pressed no `Ctrl+D`, the `Ctrl+C` queued behind the busy submit, and
/// the deck read it in `PaneInput` and wrote it to the orchestrator's pane:
/// observed at a load average of ~130, where the gap is long. ` TYPING ` is a
/// state the submit CHANGES, never one that predates it, so once it is on
/// screen the deck is done changing mode on its own and step 3's `Ctrl+D` is
/// the toggle that brings it to command mode.
pub(crate) fn wait_for_orchestration_open(deck: &pty::PtyDeck) -> Result<(), String> {
    if deck.wait_for_grid(UI_TIMEOUT, |g| footer_mode(g) == Some(FooterMode::Typing)) {
        return Ok(());
    }
    let grid = deck.grid();
    Err(format!(
        "the orchestration never finished opening: submitting the form never put the deck in \
         PaneInput on its start role (the footer reads {:?}, not TYPING).\n=== grid ===\n{grid}",
        footer_mode(&grid)
    ))
}

/// Open the deck's quit dialog with `Ctrl+C`, from command mode proven by the
/// footer, and return once the dialog is on screen. `who` names the TUI in the
/// error, e.g. "the old TUI".
///
/// PaneInput is left first because there `Ctrl+C` goes to the focused PANE and
/// kills a role (CLAUDE.md rule 12's third trap). Command mode is read off the
/// footer rather than assumed, because `Ctrl+D` toggles — from command mode it
/// would enter the pane instead (issue #1392). The footer is only worth reading
/// once the deck has stopped changing mode on its own, which is why the
/// orchestration's open is waited out by [`wait_for_orchestration_open`] before
/// this is reached (issue #1579).
pub(crate) fn open_quit_dialog(deck: &pty::PtyDeck, who: &str) -> Result<(), String> {
    if !ensure_command_mode(deck) {
        return Err(format!(
            "{who} never showed a COMMAND footer, so Ctrl+C was not sent: in PaneInput it would \
             kill the focused role.\n=== grid ===\n{}",
            deck.grid()
        ));
    }
    deck.send(b"\x03"); // Ctrl+C — the quit dialog
    if deck.wait_for_grid_string("Quit dot-agent-deck?", UI_TIMEOUT) {
        return Ok(());
    }
    let grid = deck.grid();
    let reached_pane = if footer_mode(&grid) == Some(FooterMode::Typing) {
        " The footer reads TYPING, so the deck was in PaneInput when it read the Ctrl+C and \
         wrote it to the focused pane: it changed mode on its own after the COMMAND footer was \
         read (the shape of issue #1579)."
    } else {
        ""
    };
    Err(format!(
        "Ctrl+D then Ctrl+C never opened the quit dialog in {who}.{reached_pane}\n=== grid \
         ===\n{grid}"
    ))
}

/// Which of its two keyboard modes the deck's footer says it is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FooterMode {
    /// Keystrokes drive the deck: a digit is a card jump.
    Command,
    /// `PaneInput`: keystrokes are written to the focused pane's PTY.
    Typing,
}

/// Read the deck's current keyboard mode off the grid's bottom row.
///
/// Since PRD #341 the footer opens with a mode chip, ` COMMAND ` or ` TYPING `
/// (`CHIP_COMMAND` / `CHIP_TYPING` in `src/app/ui.rs`), and it states the mode the
/// last painted frame was drawn in — which is the whole point: `Ctrl+D` is a
/// TOGGLE (issue #88 made it re-enter the pane from command mode), so what a
/// keystroke will do depends on this and nothing else. The command-mode button
/// bar is accepted as a second spelling of `Command`, for a build whose chip is
/// missing. `None` when the row carries neither, e.g. the inline Filter/Rename
/// prompts, which draw no chip.
///
/// The deck reserves the screen's last row for its `experimental: on` label
/// (`render_experimental_footer`), blank when the flag is off, so with
/// `--experimental` the footer is the row above that label — which is skipped
/// the same way a blank row is.
pub(crate) fn footer_mode(grid: &str) -> Option<FooterMode> {
    let row = footer_row(grid)?;
    let head = row.trim_start();
    if head.starts_with("TYPING") {
        Some(FooterMode::Typing)
    } else if head.starts_with("COMMAND")
        || COMMAND_MODE_BUTTONS
            .iter()
            .any(|button| row.contains(button))
    {
        Some(FooterMode::Command)
    } else {
        None
    }
}

/// The deck's footer: the grid's last non-blank row that is not the
/// `experimental: on` label drawn below it (see [`footer_mode`]).
fn footer_row(grid: &str) -> Option<&str> {
    grid.lines()
        .rev()
        .find(|l| !l.trim().is_empty() && l.trim() != EXPERIMENTAL_LABEL)
}

/// The state of a previous release's command-entry lock (PRD #393), as the
/// footer last stated it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryLock {
    Locked,
    Unlocked,
}

/// Read the command-entry lock's state off the footer.
///
/// The deck draws no standing lock indicator: the only on-screen statement of
/// the state is the status line a `Ctrl+E` toggle paints into the footer, beside
/// the mode chip, for its 15 s `STATUS_MESSAGE_TTL`. That line names the state
/// the press LEFT, so while it is up it is the current state — any later toggle
/// would have replaced it. `None` when the footer carries neither line: no
/// toggle recently, or a build with no lock to toggle.
pub(crate) fn entry_lock(grid: &str) -> Option<EntryLock> {
    let row = footer_row(grid)?;
    if row.contains(ENTRY_UNLOCKED) {
        Some(EntryLock::Unlocked)
    } else if row.contains(ENTRY_LOCKED) {
        Some(EntryLock::Locked)
    } else {
        None
    }
}

/// How long after a command is typed [`refused_by_lock`] watches the footer for
/// [`ENTRY_REFUSED`]. The deck paints it on the first dropped keystroke and
/// holds it for its 15 s `STATUS_MESSAGE_TTL`, and [`type_into_pane`] has
/// already spent 700 ms by the time this starts, so a redraw that lands later
/// than this is not one this needs to wait for.
const REFUSAL_WINDOW: Duration = Duration::from_secs(2);

/// Whether the deck refused the command just typed into the focused pane:
/// [`ENTRY_REFUSED`] on its footer within [`REFUSAL_WINDOW`]. The PTY is parsed
/// on a reader thread, so a single read of the grid could come before the
/// refusal's redraw (Qodo, PR #1498). An accepted command costs the whole
/// window, which is bounded.
fn refused_by_lock(deck: &pty::PtyDeck) -> bool {
    deck.wait_for_grid(REFUSAL_WINDOW, |g| {
        footer_row(g).is_some_and(|row| row.contains(ENTRY_REFUSED))
    })
}

/// Unlock command entry into worker panes, proving it by the footer, so the
/// hook commands typed into a worker pane reach its shell (issue #1456).
///
/// Under the experimental flag a previous release's TUI (after v0.35.8, up to
/// v0.51.6) starts
/// with PRD #393's command-entry lock engaged: on an Orchestration tab it drops every keystroke typed into a
/// focused pane other than the orchestrator's, painting [`ENTRY_REFUSED`]
/// instead, so tell 4's `work-done` and `agent-event` never reached the daemon.
/// The unlock is the TUI's own, `Ctrl+D` then `Ctrl+E` — the chord that refusal
/// names — rather than anything that steps around the TUI: `focus_role` puts
/// the deck on the Orchestration tab (the only place `Ctrl+E` is bound),
/// [`ensure_command_mode`] reads the ` COMMAND ` chip before anything is
/// pressed, and then `role` is focused again in `PaneInput`.
///
/// `Ctrl+E` TOGGLES, the same trap `Ctrl+D` is, so it is pressed only when the
/// footer does not already say [`EntryLock::Unlocked`], and each press waits
/// for the footer to state the result. A press that reports `locked` found the
/// deck already unlocked and earns exactly one more. The lock is deck-global and
/// lives as long as the TUI process, so one unlock covers every later worker
/// pane in the run, the reverse probes' included. Called only for the reverse
/// direction, where the attached TUI is the previous release's.
///
/// `Ok(note)` for the evidence when the unlock was confirmed. `Err` when it was
/// not, or `role` could not be focused: the caller records it and types anyway,
/// so tell 4 fails on what the deck did with the input — [`ENTRY_REFUSED`] on
/// screen says it was the lock — rather than on this step's guess.
pub(crate) fn unlock_worker_entry(
    deck: &pty::PtyDeck,
    plan: &Plan,
    role: &str,
    ev: &mut Evidence,
) -> Result<String, String> {
    focus_role(deck, plan, role, ev)?;
    if !ensure_command_mode(deck) {
        let grid = deck.grid();
        return Err(format!(
            "the TUI never showed a COMMAND footer, so `Ctrl+E` was not sent (the footer reads \
             {:?}).\n=== grid ===\n{grid}",
            footer_mode(&grid)
        ));
    }
    let mut presses = 0;
    while entry_lock(&deck.grid()) != Some(EntryLock::Unlocked) && presses < 2 {
        let before = entry_lock(&deck.grid());
        deck.send(b"\x05"); // Ctrl+E: toggle the command-entry lock
        presses += 1;
        // Wait for the state this press CHANGES: from no statement, any
        // statement; from `locked`, `unlocked`.
        deck.wait_for_grid(STEP_TIMEOUT, |g| match before {
            None => entry_lock(g).is_some(),
            Some(_) => entry_lock(g) == Some(EntryLock::Unlocked),
        });
        if entry_lock(&deck.grid()).is_none() {
            // No answer on screen: pressing again could undo a toggle that was
            // merely slow to paint.
            break;
        }
    }
    let grid = deck.grid();
    if entry_lock(&grid) != Some(EntryLock::Unlocked) {
        return Err(format!(
            "pressed `Ctrl+E` {presses} time(s) in command mode and the footer never said \
             {ENTRY_UNLOCKED:?} (it reads {:?}) — this TUI build may have no command-entry lock to \
             toggle, or did not redraw.\n=== grid ===\n{grid}",
            footer_row(&grid).map(str::trim)
        ));
    }
    focus_role(deck, plan, role, ev)?;
    Ok(format!(
        "unlocked command entry into worker panes (PRD #393's lock, on under \
         `--experimental`) with the TUI's own `Ctrl+D` then `Ctrl+E`: the footer read \
         {ENTRY_UNLOCKED:?} after {presses} press(es), then `{role}` was focused again"
    ))
}

/// Put the deck in command mode and prove it by the footer, sending `Ctrl+D`
/// only when the footer says it is needed.
///
/// An unreadable footer can be a partially painted frame, not typing mode.
/// Wait for a readable chip before deciding whether to toggle. Send at most
/// one toggle, and stop if its COMMAND frame is not confirmed.
pub(crate) fn ensure_command_mode(deck: &pty::PtyDeck) -> bool {
    ensure_command_mode_recorded(deck, |note| println!("  · {note}"))
}

fn ensure_command_mode_recorded(deck: &pty::PtyDeck, record: impl FnMut(String)) -> bool {
    confirm_command_mode(
        || deck.grid(),
        |pred| deck.wait_for_grid(STEP_TIMEOUT, pred),
        || deck.send(b"\x04"),
        record,
    )
}

fn confirm_command_mode(
    mut grid: impl FnMut() -> String,
    mut wait: impl FnMut(&dyn Fn(&str) -> bool) -> bool,
    mut toggle: impl FnMut(),
    mut record: impl FnMut(String),
) -> bool {
    let mut mode = footer_mode(&grid());
    if mode.is_none() {
        record(format!(
            "waiting up to {STEP_TIMEOUT:?} for a readable mode footer before any focus key"
        ));
        let observed = std::cell::Cell::new(None);
        if !wait(&|g| {
            let mode = footer_mode(g);
            observed.set(mode);
            mode.is_some()
        }) {
            record("mode footer was not confirmed; no focus key was sent".into());
            return false;
        }
        mode = observed.get();
    }
    if mode == Some(FooterMode::Command) {
        record("confirmed COMMAND before selecting a role".into());
        return true;
    }
    record(format!(
        "observed TYPING; sending one Ctrl+D and waiting up to {STEP_TIMEOUT:?} for COMMAND"
    ));
    toggle();
    let confirmed = wait(&|g| footer_mode(g) == Some(FooterMode::Command));
    record(if confirmed {
        "confirmed COMMAND after Ctrl+D".into()
    } else {
        "COMMAND was not confirmed after Ctrl+D; no second toggle or focus digit was sent".into()
    });
    confirmed
}

/// Give keyboard focus to `role`'s pane and leave the deck in `PaneInput` mode
/// on it.
///
/// From command mode a digit jumps to that role's card, and `focus_deck`
/// re-enters `PaneInput` on success — so one digit both selects the pane and
/// makes it the one keystrokes reach. the deck draws only the
/// focused role's pane and fuses its title into the box corner as `┌<role>`, so
/// that string together with a `TYPING` footer is what confirms the jump landed.
/// The digit is the role's position in the fixture, which is the card order.
///
/// **Command mode is read off the footer, never assumed (issue #1392).** This
/// used to press `Ctrl+D` unconditionally and then wait for the command-mode
/// button bar. But `Ctrl+D` toggles, and a TUI that has just attached lands in
/// command mode — so that press took the deck INTO the orchestrator's pane, and
/// the wait was satisfied at once by the bar still on screen from the frame
/// BEFORE the keystroke. The digit then reached the pane's shell as input, which
/// ran `1dot-agent-deck delegate …` and failed tells 3 and 4, deterministically
/// on a quiet box. Measured with a footer trace on `main`: ` COMMAND ` before
/// the press, ` TYPING ` 45 ms after it. So [`ensure_command_mode`] presses
/// `Ctrl+D` only after a readable `TYPING` footer, and every wait below
/// is for a state the keystroke CHANGES — the footer flipping — never for one
/// that might predate it.
/// A missing chip during a partial reattach frame must first become readable:
/// toggling before then can accept the old COMMAND paint while the queued key
/// enters the shell (issue #1755). Each bounded wait is recorded in evidence.
///
/// Cycles tabs when the deck is not on the orchestration tab: after a reattach
/// the deck lands wherever the previous session left it, and a digit on the
/// Dashboard tab means something else.
pub(crate) fn focus_role(
    deck: &pty::PtyDeck,
    plan: &Plan,
    role: &str,
    ev: &mut Evidence,
) -> Result<(), String> {
    let index = roles(plan)
        .iter()
        .position(|r| r == role)
        .ok_or_else(|| format!("no card index known for role {role}"))?;
    let digit = u8::try_from(index + 1)
        .ok()
        .filter(|d| *d <= 9)
        .map(|d| b'0' + d)
        .ok_or_else(|| format!("role {role} is card {} — past the digit keys", index + 1))?;
    let expanded = format!("┌{role}");
    for _attempt in 0..6 {
        if !ensure_command_mode_recorded(deck, |note| ev.step(note)) {
            // Sending the digit now could type it into a pane. Stop instead:
            // the error names the footer the deck was actually showing.
            break;
        }
        deck.send(&[digit]);
        ev.step(format!(
            "selected `{role}` with digit {}; waiting up to {STEP_TIMEOUT:?} for its expanded pane and TYPING footer before typing a command",
            char::from(digit)
        ));
        if deck.wait_for_grid(STEP_TIMEOUT, |g| {
            footer_mode(g) == Some(FooterMode::Typing) && g.contains(&expanded)
        }) {
            ev.step(format!(
                "confirmed `{role}` expanded with TYPING before command entry"
            ));
            return Ok(());
        }
        // Not on the orchestration tab (or not yet rebuilt): step right one tab
        // and try again. The arrow is a deck shortcut only in command mode, so
        // that is established first — the digit may have focused some other
        // pane on the way.
        if !ensure_command_mode_recorded(deck, |note| ev.step(note)) {
            break;
        }
        let before = deck.grid();
        deck.send(b"\x1b[C");
        ev.step(format!(
            "stepped right one tab; waiting up to {STEP_TIMEOUT:?} for a changed COMMAND frame"
        ));
        if !deck.wait_for_grid(STEP_TIMEOUT, |g| {
            g != before && footer_mode(g) == Some(FooterMode::Command)
        }) {
            break;
        }
    }
    let grid = deck.grid();
    Err(format!(
        "could not focus the `{role}` role pane (looked for {expanded:?} with a TYPING \
         footer; the footer reads {:?}).\n=== grid ===\n{grid}",
        footer_mode(&grid)
    ))
}

/// Type `text` into the focused pane and submit it.
///
/// The submit CR is a separate write after a pause: a CR fused to the preceding
/// text is treated as newline-in-input by agent TUIs, and the deck's own
/// `SUBMIT_DELAY` exists for the same reason.
pub(crate) fn type_into_pane(deck: &pty::PtyDeck, text: &str) {
    deck.send(text.as_bytes());
    std::thread::sleep(Duration::from_millis(300));
    deck.send(b"\r");
    std::thread::sleep(SETTLE);
}

/// How many times [`fetch_in_pane`] asks for the inbox, a second apart. A
/// delegate's message is posted when the CLI returns, so the first ask usually
/// finds it; the margin is for a loaded box.
const FETCH_ATTEMPTS: usize = 60;

/// How long a capture command may run, and the earliest retry after a typing.
/// A retry also needs the execution lease; CAPTURE_TYPINGS bounds the typings.
const CAPTURE_START_WAIT: Duration = Duration::from_secs(10);
const CAPTURE_TYPINGS: usize = 3;

/// What [`capture_in_pane`] got back.
pub(crate) struct Captured {
    /// Everything the command printed, once the pane's shell had finished it;
    /// `None` when the bounded attempts produced no published capture.
    pub out: Option<String>,
    /// The deck refused the typed command ([`refused_by_lock`]).
    pub refused: bool,
}

/// Run `body` in `role`'s shell, as typed input, and return what it printed.
///
/// The shell writes the output to a file under the project directory, which
/// the harness reads, rather than to the screen: a JSON answer is longer than a
/// pane is wide, and reading it back off a wrapped grid would split values. The
/// file is renamed into place after `body` has finished; the harness reads the
/// published file. Its first line is the `DOT_AGENT_DECK_PANE_ID` of the pane
/// that ran it, from that pane's own environment.
pub(crate) fn capture_in_pane(
    g: &Guard<'_>,
    tui: &pty::PtyDeck,
    cast: &Cast,
    ev: &mut Evidence,
    role_pane: (&str, &str),
    what: &str,
    body: &str,
) -> Result<Captured, Abort> {
    let (role, pane) = role_pane;
    let session = CaptureSession::new(&g.sb.project, &format!("xver-{role}-{what}"), pane);
    let mut refused = false;
    let mut text = None;
    let mut attempt = session
        .prepare(1)?
        .ok_or("fresh capture lease was already held")?;
    'typings: for number in 1..=CAPTURE_TYPINGS {
        focus_role(tui, g.plan, role, ev)?;
        // Each typing contains one deck client, including retries. Do not put
        // a client loop in the shell: it would bypass these checks.
        g.preconnect_logged(
            &format!("pane: {} inbox {what}", cast.pane_cli_label),
            &g.plan.env,
            ev,
        )?;
        let command = session.command(&attempt, body, CAPTURE_START_WAIT.as_secs());
        type_into_pane(tui, &command);
        refused |= role != ROLE_ORCHESTRATOR && refused_by_lock(tui);
        let retry_at = Instant::now() + CAPTURE_START_WAIT;
        let deadline = Instant::now() + UI_TIMEOUT;
        loop {
            if let Ok(out) = std::fs::read_to_string(&attempt.out) {
                text = Some(out);
                break 'typings;
            }
            if Instant::now() >= deadline {
                ev.step(format!(
                    "`{role}` inbox {what} did not publish within {}s; no duplicate was typed \
                     while its execution lease was held",
                    UI_TIMEOUT.as_secs()
                ));
                break 'typings;
            }
            if Instant::now() >= retry_at {
                // prepare holds the execution lease while recovering complete
                // hand-overs, removing incomplete .tmp and advancing the token.
                // It refuses a still-running writer.
                let interrupted = attempt.tmp.exists();
                if let Some(next) = session.prepare(number + 1)? {
                    // Publication can finish just before prepare takes the
                    // lease, or prepare can recover a flushed hand-over whose
                    // shell never renamed it. Prefer either over another fetch.
                    if let Ok(out) = std::fs::read_to_string(&attempt.out) {
                        ev.step(format!(
                            "`{role}` inbox {what} retained attempt {number}'s capture after \
                             taking the execution lease; no replacement fetch was typed"
                        ));
                        text = Some(out);
                        break 'typings;
                    }
                    if number == CAPTURE_TYPINGS {
                        break 'typings;
                    }
                    ev.step(format!(
                        "`{role}` inbox {what} {} without publishing; advanced the capture \
                         token and retyped (attempt {} of {CAPTURE_TYPINGS})",
                        if interrupted {
                            "left a temporary capture"
                        } else {
                            "never started or timed out"
                        },
                        number + 1
                    ));
                    attempt = next;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    match &text {
        Some(text) => ev.excerpt(format!("`{role}` pane: `inbox {what}`"), text.clone()),
        None => ev.excerpt(
            format!("`{role}` pane when `inbox {what}` failed to publish a completed capture"),
            tui.grid(),
        ),
    }
    Ok(Captured { out: text, refused })
}

/// Drive bounded inbox asks from the harness, so each client is separately
/// preceded by preconnect_logged (including every respawn retry).
fn fetch_in_pane(
    g: &Guard<'_>,
    tui: &pty::PtyDeck,
    cast: &Cast,
    ev: &mut Evidence,
    role: (&str, &str),
    sentinel: &str,
) -> Result<Captured, Abort> {
    let mut captured = Captured {
        out: None,
        refused: false,
    };
    for ask in 1..=FETCH_ATTEMPTS {
        let reply = capture_in_pane(
            g,
            tui,
            cast,
            ev,
            role,
            &format!("fetch-{ask}"),
            &fetch_command(&cast.pane_cli),
        )?;
        captured.refused |= reply.refused;
        let found = reply
            .out
            .as_deref()
            .and_then(|s| fetched_id(s, sentinel))
            .is_some();
        captured.out = reply.out;
        if found || captured.out.is_none() || captured.refused {
            break;
        }
        if ask < FETCH_ATTEMPTS {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    Ok(captured)
}

fn fetch_command(cli: &str) -> String {
    format!("{} inbox fetch --json; echo \"exit=$?\"", shell_word(cli))
}

/// The pane id a [`capture_in_pane`] capture recorded from its pane's own
/// environment.
pub(crate) fn captured_pane(out: &str) -> Option<&str> {
    out.lines()
        .find_map(|l| l.strip_prefix("pane="))
        .map(str::trim)
        .filter(|p| !p.is_empty())
}

/// Every `messages` entry of every JSON line in a capture: the hand-overs of
/// `inbox fetch --json`, or the summaries of `inbox list --json`.
fn captured_messages(out: &str) -> Vec<serde_json::Value> {
    out.lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l.trim()).ok())
        .filter_map(|doc| doc.get("messages")?.as_array().cloned())
        .flatten()
        .collect()
}

/// The id of the message an `inbox fetch --json` capture handed over whose
/// rendered text carries `sentinel`.
pub(crate) fn fetched_id(out: &str, sentinel: &str) -> Option<String> {
    captured_messages(out).into_iter().find_map(|m| {
        m.get("text")?
            .as_str()?
            .contains(sentinel)
            .then(|| m.get("id")?.as_str().map(str::to_string))
            .flatten()
    })
}

/// What an `inbox list --json` capture says of message `id` in `pane`'s inbox:
/// its state, and how it was acknowledged when it was.
pub(crate) fn listed_state(out: &str, id: &str, pane: &str) -> Option<(String, Option<String>)> {
    captured_messages(out).into_iter().find_map(|m| {
        let in_pane = m
            .get("recipient")
            .and_then(|r| r.get("pane_id"))
            .and_then(|p| p.as_str())
            == Some(pane);
        if m.get("id")?.as_str()? != id || !in_pane {
            return None;
        }
        Some((
            m.get("state")?.as_str()?.to_string(),
            m.get("ack_how")
                .and_then(|h| h.as_str())
                .map(str::to_string),
        ))
    })
}

/// Tells 3 and 4's inbox judgement: captures ran in the expected role panes,
/// a message carrying `sentinel` was handed to the expected recipient, and
/// `list` names that message in that pane's inbox as `acknowledged`.
pub(crate) fn judge_inbox_delivery(
    fetch: Option<&str>,
    list: Option<&str>,
    sentinel: &str,
    expected_recipient: &str,
    expected_listing_pane: &str,
) -> (bool, String) {
    let Some(fetch) = fetch else {
        return (
            false,
            "the bounded `inbox fetch` attempts published no completed capture".to_string(),
        );
    };
    let Some(pane) = captured_pane(fetch) else {
        return (
            false,
            "the fetching pane recorded no `DOT_AGENT_DECK_PANE_ID`".to_string(),
        );
    };
    if pane != expected_recipient {
        return (
            false,
            format!("fetch ran in pane {pane}, expected role pane {expected_recipient}"),
        );
    }
    let Some(id) = fetched_id(fetch, sentinel) else {
        return (
            false,
            format!("no message `inbox fetch` handed to pane {pane} carried `{sentinel}`"),
        );
    };
    let Some(list) = list else {
        return (
            false,
            format!(
                "message {id} was handed to pane {pane} with `{sentinel}` in it, but the \
                 bounded `inbox list` attempts published no completed capture"
            ),
        );
    };
    if captured_pane(list) != Some(expected_listing_pane) {
        return (
            false,
            format!(
                "listing ran in pane {:?}, expected orchestrator pane {expected_listing_pane}",
                captured_pane(list)
            ),
        );
    }
    match listed_state(list, &id, pane) {
        Some((state, how)) if state == "acknowledged" => (
            true,
            format!(
                "message {id} was handed to pane {pane} with `{sentinel}` in it, and the deck \
                 lists it in that pane's inbox as `acknowledged`{}",
                how.map(|h| format!(" (`{h}`)")).unwrap_or_default()
            ),
        ),
        Some((state, _)) => (
            false,
            format!(
                "message {id} was handed to pane {pane} with `{sentinel}` in it, but the deck \
                 lists it as `{state}`, NOT acknowledged"
            ),
        ),
        None => (
            false,
            format!(
                "message {id} was handed to pane {pane} with `{sentinel}` in it, but the deck's \
                 listing has no entry for it in that pane's inbox"
            ),
        ),
    }
}

/// Tell 3's halves from its two captures, and the note judging them. `fetch`:
/// whether `inbox fetch`, run in `expected_recipient`'s pane, was handed a
/// message carrying `sentinel`. `listing`: whether the deck then lists that
/// message acknowledged in that pane's inbox. The listing is judged only when
/// the fetch took the message; otherwise it has nothing to show, and is no
/// half of the tell.
pub(crate) fn inbox_delivery_halves(
    fetch: Option<&str>,
    list: Option<&str>,
    sentinel: &str,
    expected_recipient: &str,
    expected_listing_pane: &str,
) -> (Vec<(&'static str, bool)>, String) {
    let (delivered, note) = judge_inbox_delivery(
        fetch,
        list,
        sentinel,
        expected_recipient,
        expected_listing_pane,
    );
    let fetched = fetch.is_some_and(|out| {
        captured_pane(out) == Some(expected_recipient) && fetched_id(out, sentinel).is_some()
    });
    let halves = if fetched {
        vec![("fetch", true), ("listing", delivered)]
    } else {
        vec![("fetch", false)]
    };
    (halves, note)
}

/// A capture's output as a tell half's client output, `(half, pane, output)`,
/// with the pane the capture itself recorded; none when it recorded none.
fn client_output(half: &str, out: Option<&str>) -> Vec<(String, String, String)> {
    out.and_then(|out| {
        captured_pane(out).map(|pane| (half.to_string(), pane.to_string(), out.to_string()))
    })
    .into_iter()
    .collect()
}

/// The line a tell's detail ends with when the deck refused input typed into
/// `role`'s pane.
fn refusal_note(refused: bool, role: &str) -> String {
    if refused {
        format!(
            "\nthe TUI REFUSED typed input into the `{role}` pane: its footer read \
             {ENTRY_REFUSED:?} (PRD #393's command-entry lock, issue #1456)"
        )
    } else {
        String::new()
    }
}

/// Pull the build-version mismatch prompt out of a deck's byte history.
///
/// The prompt is printed in raw mode before the deck takes the alternate
/// screen, so it exists only in the stream — by the time a frame has been
/// painted the grid no longer holds it.
fn extract_prompt(stream: &str) -> String {
    let Some(start) = stream.find("Daemon version mismatch") else {
        return String::new();
    };
    let rest = &stream[start..];
    // The second marker is the decline label a build carrying issue #405 prints
    // when the two builds' attach protocols differ.
    let end = ["keep current daemon", "exit, leaving the daemon running"]
        .iter()
        .filter_map(|m| rest.find(m).map(|i| i + m.len()))
        .min()
        .unwrap_or(rest.len().min(600));
    rest[..end].replace('\r', "")
}

/// One field of a `daemon hello` document.
fn hello_field<'a>(doc: &'a serde_json::Value, key: &str) -> &'a str {
    doc.get(key).and_then(|v| v.as_str()).unwrap_or("<absent>")
}

/// Compare the two builds' self-reported contracts before a single deck
/// process is started, and refuse the one comparison that makes the whole run
/// vacuous.
///
/// The build ids being EQUAL is that case: the build-version handshake then
/// matches, no mismatch prompt is printed, the branch TUI attaches to a daemon
/// of its own build, and every later tell passes against a same-version run.
/// Catching it here rather than at the 90-second prompt wait is the difference
/// between a one-line refusal and a run that looks like it broke down.
///
/// A differing `server_version` is reported, not refused: that is a hard
/// protocol floor, so the pairing would be rejected at the handshake instead of
/// exercising semantics behind a stable wire. It is a legitimate thing to want
/// to observe, and the evidence file should say which of the two happened.
pub fn compare_hellos(old_raw: &str, new_raw: &str) -> Result<Vec<String>, String> {
    let old: serde_json::Value =
        serde_json::from_str(old_raw.trim()).map_err(|e| format!("old `daemon hello`: {e}"))?;
    let new: serde_json::Value =
        serde_json::from_str(new_raw.trim()).map_err(|e| format!("branch `daemon hello`: {e}"))?;
    let (ob, nb) = (
        hello_field(&old, "build_version"),
        hello_field(&new, "build_version"),
    );
    if ob == nb {
        return Err(format!(
            "both sides report build id {ob:?}, so the build-version handshake would MATCH and \
             no mismatch prompt would be printed. That is a same-version run wearing this \
             harness's clothes — refusing before any deck process is started. Check that \
             --branch really differs from --previous, and that the branch binary was rebuilt."
        ));
    }
    let mut notes = vec![format!(
        "build ids differ: old {ob}, branch {nb} — the handshake will take the mismatch path"
    )];
    let (op, np) = (
        old.get("server_version").cloned(),
        new.get("server_version").cloned(),
    );
    notes.push(if op == np {
        format!(
            "PROTOCOL_VERSION matches on both sides ({}), so this run exercises SEMANTICS behind \
             a stable wire — which is what CLAUDE.md rule 12 is for",
            op.map(|v| v.to_string())
                .unwrap_or_else(|| "<absent>".into())
        )
    } else {
        format!(
            "PROTOCOL_VERSION DIFFERS (old {:?}, branch {:?}). A TUI carrying issue #405's check \
             refuses to attach across that, so the attaching TUI is expected to exit at the \
             declined prompt rather than interoperate; read a failure \
             below as that refusal rather than as a semantic break",
            op, np
        )
    });
    let breaks = |v: &serde_json::Value| {
        v.get("contract_breaks")
            .and_then(|b| b.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let (obr, nbr) = (breaks(&old), breaks(&new));
    notes.push(if obr == nbr {
        format!(
            "CONTRACT_BREAKS identical on both sides ({} entries)",
            obr.len()
        )
    } else {
        format!(
            "CONTRACT_BREAKS differ: old {obr:?}, branch {nbr:?}. The desktop's \
             `classify_handshake` refuses across any difference in that list, so a new app would \
             refuse this older daemon outright — a surface this harness does not exercise. A tell \
             that fails the way one of these breaks says it will, with that break's record found \
             for the operation it acts on, in that operation's pane — the daemon's refusal in the \
             sandbox `deck.log`, written while the operation ran, or, for a break the client \
             declares and refuses before sending the daemon anything, the client's own output in \
             that pane — is reported as a DECLARED BREAK rather than a FAIL (`breaks.rs`)"
        )
    });
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grid whose bottom row is `footer`, under a pane whose own text could
    /// be mistaken for a chip if the whole grid were searched.
    fn grid_with_footer(footer: &str) -> String {
        format!(
            "┌orchestrator─────┐\n│$ echo COMMAND    │\n│TYPING           │\n└─────────────────┘\n{footer}\n\n"
        )
    }

    #[test]
    /// Scenario: A reattached deck has painted its pane title but not its COMMAND footer. Focusing and typing must run the command without a leading focus digit in the shell; an unreadable footer or an unconfirmed toggle must stop input.
    fn footer_mode_reads_the_chip_on_the_bottom_row_only() {
        let command =
            grid_with_footer(" COMMAND  [Back to Pane Ctrl+D] [New Agent Ctrl+N] [Close Ctrl+W]");
        assert_eq!(footer_mode(&command), Some(FooterMode::Command));
        let typing = grid_with_footer(
            " TYPING  PaneInput mode — type to interact, Ctrl+d for dashboard   [Command Mode Ctrl+D]",
        );
        assert_eq!(footer_mode(&typing), Some(FooterMode::Typing));

        // The PTY reader can expose the first frame halfway through its draw.
        // The deck is already in command mode; its footer has not arrived yet.
        let painted = RefCell::new(String::from("┌orchestrator\n$ "));
        let actual_mode = RefCell::new(FooterMode::Command);
        let command_frame = grid_with_footer(" COMMAND  [New Agent Ctrl+N]");
        assert!(confirm_command_mode(
            || painted.borrow().clone(),
            |pred| {
                // Finish the frame that predates any queued key.
                *painted.borrow_mut() = command_frame.clone();
                pred(&painted.borrow())
            },
            || {
                let next = match *actual_mode.borrow() {
                    FooterMode::Command => FooterMode::Typing,
                    FooterMode::Typing => FooterMode::Command,
                };
                *actual_mode.borrow_mut() = next;
            },
            |_| {},
        ));
        let mut shell_input = String::new();
        if *actual_mode.borrow() == FooterMode::Typing {
            shell_input.push('1');
        }
        shell_input.push_str("dot-agent-deck delegate");
        assert_eq!(
            shell_input, "dot-agent-deck delegate",
            "the focus digit leaked into the shell before the command"
        );

        // The ordinary typing-mode control needs exactly one toggle, followed
        // by a COMMAND observation. A dropped key must never earn a second
        // toggle: that could undo the first one when only its paint was late.
        for (initial, responsive, expected, expected_presses) in [
            (Some(FooterMode::Command), true, true, 0),
            (Some(FooterMode::Typing), true, true, 1),
            (Some(FooterMode::Typing), false, false, 1),
            (None, false, false, 0),
        ] {
            let presses = std::cell::Cell::new(0);
            let mode = std::cell::Cell::new(initial);
            let frame = || match mode.get() {
                Some(FooterMode::Command) => command_frame.clone(),
                Some(FooterMode::Typing) => grid_with_footer(" TYPING "),
                None => String::from("┌orchestrator"),
            };
            assert_eq!(
                confirm_command_mode(
                    frame,
                    |pred| pred(&frame()),
                    || {
                        presses.set(presses.get() + 1);
                        if responsive {
                            mode.set(Some(FooterMode::Command));
                        }
                    },
                    |_| {},
                ),
                expected,
                "initial={initial:?}, responsive={responsive}"
            );
            assert_eq!(presses.get(), expected_presses);
        }
    }

    #[test]
    fn footer_mode_skips_the_experimental_label_below_the_footer() {
        // `--experimental` puts the label on the last row, under the chip.
        let command = grid_with_footer(
            " COMMAND  [Back to Pane Ctrl+D] [New Agent Ctrl+N]\nexperimental: on",
        );
        assert_eq!(footer_mode(&command), Some(FooterMode::Command));
        let typing =
            grid_with_footer(" TYPING  PaneInput mode\n                experimental: on   ");
        assert_eq!(footer_mode(&typing), Some(FooterMode::Typing));
    }

    #[test]
    fn entry_lock_reads_the_toggle_line_on_the_footer_only() {
        let unlocked = grid_with_footer(" COMMAND  Pane entry: unlocked\nexperimental: on");
        assert_eq!(entry_lock(&unlocked), Some(EntryLock::Unlocked));
        assert_eq!(
            footer_mode(&unlocked),
            Some(FooterMode::Command),
            "the toggle line sits beside the chip, so the mode still reads"
        );
        let locked = grid_with_footer(" COMMAND  Pane entry: locked\nexperimental: on");
        assert_eq!(entry_lock(&locked), Some(EntryLock::Locked));
        let bar = grid_with_footer(" COMMAND  [Back to Pane Ctrl+D] [New Agent Ctrl+N]");
        assert_eq!(entry_lock(&bar), None, "no toggle line, no statement");
        let refused = grid_with_footer(&format!(" TYPING  {ENTRY_REFUSED}  [Command Mode Ctrl+D]"));
        assert_eq!(
            entry_lock(&refused),
            None,
            "the refusal names the unlock chord; it is not a statement of the toggle's result"
        );
        let in_a_pane = "┌reviewer─────────┐\n│$ echo Pane entry: unlocked│\n└─────────────────┘\n \
             COMMAND  [Back to Pane Ctrl+D]\n";
        assert_eq!(
            entry_lock(in_a_pane),
            None,
            "text in a pane is not the deck's footer"
        );
    }

    /// The strings [`entry_lock`] and tell 4's refusal note read are the ones
    /// the lock-bearing releases (after v0.35.8, up to v0.51.6) paint. Those releases are fixed, and the branch
    /// TUI no longer has the lock (issue #445), so the strings are pinned to
    /// their released values rather than to `src/app/ui.rs`: an edit here would
    /// stop the harness recognising a previous release's lock (issue #1456).
    #[test]
    fn the_command_entry_lock_strings_are_the_released_ones() {
        assert_eq!(
            ENTRY_REFUSED,
            "Pane locked \u{2014} Ctrl+d then Ctrl+e to unlock"
        );
        assert_eq!(ENTRY_LOCKED, "Pane entry: locked");
        assert_eq!(ENTRY_UNLOCKED, "Pane entry: unlocked");
    }

    #[test]
    fn footer_mode_takes_the_command_button_bar_without_a_chip() {
        let older = grid_with_footer("[Dashboard Ctrl+D] [New Pane Ctrl+N] [Close Ctrl+W]");
        assert_eq!(footer_mode(&older), Some(FooterMode::Command));
    }

    #[test]
    fn footer_mode_is_unknown_for_a_chipless_input_row() {
        // The inline Filter prompt draws no chip and no button bar, so a pane
        // above it that happens to print either word must not decide the mode.
        assert_eq!(footer_mode(&grid_with_footer("/filter text")), None);
        assert_eq!(footer_mode(""), None);
    }

    #[test]
    fn extract_prompt_takes_the_whole_prompt_and_drops_the_carriage_returns() {
        let stream = "junk before\r\n\
             ⚠  Daemon version mismatch  (2 agent(s) running)\r\n\
             \x20  running daemon:  0.41.0-gc19c7d7\r\n\
             \x20  this binary:     0.41.0-g19385813\r\n\
             \x20  [S] restart daemon and continue   [any other key] keep current daemon\r\n\
             junk after";
        let got = extract_prompt(stream);
        assert!(got.starts_with("Daemon version mismatch"), "{got}");
        assert!(got.ends_with("keep current daemon"), "{got}");
        assert!(!got.contains('\r'));
        assert!(got.contains("0.41.0-gc19c7d7") && got.contains("0.41.0-g19385813"));
    }

    #[test]
    fn extract_prompt_ends_at_the_protocol_skew_decline_label() {
        // Issue #405: across a protocol skew the decline key is relabelled, and
        // the refusal printed after it must not be swallowed into the prompt.
        let stream = "⚠  Daemon version mismatch  (1 agent(s) running)\r\n\
             \x20  This binary cannot attach to it: the daemon speaks attach protocol v9, but this binary speaks v10.\r\n\
             \x20  [S] restart daemon and continue   [any other key] exit, leaving the daemon running\r\n\
             error: daemon speaks attach protocol v9, but this binary speaks v10";
        let got = extract_prompt(stream);
        assert!(got.ends_with("exit, leaving the daemon running"), "{got}");
        assert!(!got.contains("error:"), "{got}");
    }

    #[test]
    fn extract_prompt_is_empty_when_no_prompt_was_printed() {
        assert!(extract_prompt("no prompt here").is_empty());
    }

    const OLD_HELLO: &str = r#"{"ok":true,"server_version":10,"build_version":"0.41.0-gaaaaaaa","contract_breaks":["x"]}"#;

    #[test]
    fn identical_build_ids_are_refused_before_anything_is_started() {
        let err = compare_hellos(OLD_HELLO, OLD_HELLO).expect_err("a same-version pairing");
        assert!(err.contains("same-version run"), "{err}");
    }

    #[test]
    fn a_matching_protocol_version_is_reported_as_semantics_behind_a_stable_wire() {
        let new = OLD_HELLO.replace("gaaaaaaa", "gbbbbbbb");
        let notes = compare_hellos(OLD_HELLO, &new).expect("differing build ids");
        assert!(
            notes
                .iter()
                .any(|n| n.contains("SEMANTICS behind a stable wire")),
            "{notes:?}"
        );
        assert!(
            notes
                .iter()
                .any(|n| n.contains("CONTRACT_BREAKS identical")),
            "{notes:?}"
        );
    }

    #[test]
    fn a_differing_protocol_version_is_reported_rather_than_refused() {
        let new = OLD_HELLO
            .replace("gaaaaaaa", "gbbbbbbb")
            .replace("\"server_version\":10", "\"server_version\":11");
        let notes = compare_hellos(OLD_HELLO, &new).expect("a protocol difference is not fatal");
        assert!(
            notes.iter().any(|n| n.contains("PROTOCOL_VERSION DIFFERS")),
            "{notes:?}"
        );
    }

    #[test]
    fn a_differing_contract_break_list_names_the_desktop_surface_this_does_not_cover() {
        let new = OLD_HELLO
            .replace("gaaaaaaa", "gbbbbbbb")
            .replace(r#"["x"]"#, r#"["x","y"]"#);
        let notes = compare_hellos(OLD_HELLO, &new).expect("differing build ids");
        assert!(
            notes.iter().any(|n| n.contains("classify_handshake")),
            "{notes:?}"
        );
        // Review U3-3: the note states the witness rule `breaks.rs` applies,
        // the client's own output included, not a daemon-log-only one.
        let note = notes
            .iter()
            .find(|n| n.contains("CONTRACT_BREAKS differ"))
            .expect("the differ note");
        assert!(note.contains("written while the operation ran"), "{note}");
        assert!(
            note.contains("the client's own output in that pane"),
            "{note}"
        );
        assert!(!note.contains("with the daemon's refusal logged"), "{note}");
    }

    #[test]
    fn tail_keeps_the_last_lines() {
        assert_eq!(tail("a\nb\nc\nd", 2), "c\nd");
        assert_eq!(tail("only", 5), "only");
    }

    #[test]
    fn count_in_file_counts_occurrences_and_tolerates_a_missing_file() {
        let dir = std::env::temp_dir().join(format!("xver-count-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("tempdir");
        let f = dir.join("log");
        std::fs::write(
            &f,
            "Attach protocol listening on a\nnoise\nAttach protocol listening on b\n",
        )
        .expect("write");
        assert_eq!(count_in_file(&f, "Attach protocol listening"), 2);
        assert_eq!(count_in_file(&dir.join("absent"), "x"), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_plain_string_error_is_a_scenario_abort_not_an_isolation_one() {
        assert!(matches!(Abort::from("x".to_string()), Abort::Scenario(_)));
        assert!(matches!(iso("y"), Abort::Isolation(_)));
    }
}

#[cfg(test)]
mod reverse_tests {
    use super::*;

    fn plan(direction: Direction, probe: crate::probe::Probe) -> Plan {
        serde_json::from_value(serde_json::json!({
            "root": "/srv/runs/r1", "uid": 1000, "user": "op",
            "mode": "SandboxSockets", "keep_xdg_runtime_dir": true, "experimental": false,
            "max_lifetime_secs": 1, "previous": "v0.41.0", "direction": direction,
            "probe": probe, "fixture": "", "extra_env": [], "env": [],
            "matrices": [], "masks": [], "masked_home": null, "outer_mnt_ns": "mnt:[1]"
        }))
        .expect("plan")
    }

    #[test]
    fn the_cast_swaps_every_part_in_reverse() {
        let sb = Sandbox::at(PathBuf::from("/srv/runs/r1"));
        let fwd = Cast::for_plan(&plan(Direction::Forward, crate::probe::Probe::Generic), &sb);
        assert_eq!(fwd.daemon_bin, sb.old_bin());
        assert_eq!(fwd.client_bin, sb.new_bin(Direction::Forward));
        assert_eq!(
            fwd.pane_cli, "dot-agent-deck",
            "forward types the bare name, as it always did"
        );
        let rev = Cast::for_plan(&plan(Direction::Reverse, crate::probe::Probe::Generic), &sb);
        assert_eq!(rev.daemon_bin, sb.new_bin(Direction::Reverse));
        assert_eq!(rev.client_bin, sb.old_bin());
        assert_eq!(rev.pane_cli, sb.old_bin().display().to_string());
        assert_eq!((rev.daemon_side, rev.client_side), ("branch", "old"));
        assert_eq!(Cast::tui_label("old"), "old-tui");
        assert_eq!(Cast::tui_label("branch"), "new-tui");
    }

    #[test]
    fn the_decline_key_is_never_the_one_affirmative_key() {
        assert!(!DECLINE_KEY.eq_ignore_ascii_case(b"s"));
        assert_eq!(DECLINE_KEY.len(), 1);
    }

    fn row(role: &str, pane: &str) -> StatusRow {
        StatusRow {
            agent_id: pane.to_string(),
            pane_id: pane.to_string(),
            role: role.to_string(),
            status: String::new(),
            cwd: "/srv/runs/r1/project".to_string(),
            tool: String::new(),
        }
    }

    fn generic_roles() -> Vec<String> {
        roles(&plan(Direction::Reverse, crate::probe::Probe::Generic))
    }

    /// The listing the setup TUI leaves behind: the three fixture roles, on
    /// panes 1–3, as a branch daemon renders them.
    fn three() -> Vec<StatusRow> {
        vec![
            row("orchestrator (orchestrator)", "1"),
            row("coder", "2"),
            row("reviewer", "3"),
        ]
    }

    // The #1179 attribution control, `--branch main --direction reverse
    // --probe generic --endpoint-mode resolved --unset-xdg-runtime-dir`: its
    // sandbox, daemon and the pids its `role-set` detail named. Where that
    // detail named no value (pid 1's and the old TUI's argv, each reaper's
    // intermediate), the fixture follows `src/wrap.rs` and is marked so.
    const RUN: &str = "/home/vfarcic/code/dot-agent-deck-xver-runs/main-rev-1789966436";
    const DAEMON: i32 = 5;
    /// The pane processes and their reapers: `pane N → pid P`, reaper `R`.
    const PANES: [(&str, i32, i32); 3] = [("1", 308, 311), ("2", 490, 492), ("3", 537, 539)];

    fn branch_bin() -> String {
        format!("{RUN}/branch/dot-agent-deck")
    }

    fn old_bin() -> String {
        format!("{RUN}/old/dot-agent-deck-linux-amd64")
    }

    fn serve(bin: &str) -> Vec<String> {
        vec![bin.to_string(), "daemon".to_string(), "serve".to_string()]
    }

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// Part of the run's allowlisted daemon environment — its marker, a cap,
    /// the idle knob — enough for an exact comparison to mean something.
    fn daemon_environ() -> BTreeMap<String, String> {
        env(&[
            ("DAD_XVER_SANDBOX", RUN),
            ("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS", "0"),
            ("DOT_AGENT_DECK_LOG", &format!("{RUN}/deck.log")),
            ("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "1800"),
            ("HOME", "/home/vfarcic"),
            ("PATH", &format!("{RUN}/bin:/usr/bin:/bin")),
        ])
    }

    fn daemon_identity() -> Identity {
        Identity {
            pid: DAEMON,
            start_time: 134039824,
            exe: PathBuf::from(branch_bin()),
            cmdline: serve(&branch_bin()),
            cwd: PathBuf::from(format!("{RUN}/project")),
            environ: daemon_environ(),
            mnt_ns: "mnt:[4026533140]".to_string(),
        }
    }

    /// A process started by `execve`: its own group and session, 0/1/2 open,
    /// an environment of its own.
    fn exec_d(pid: i32, ppid: i32, cmdline: &[&str]) -> CensusProc {
        CensusProc {
            pid,
            ppid: Some(ppid),
            pgrp_session: Some((pid, pid)),
            exe: Some(PathBuf::from(cmdline[0])),
            cmdline: cmdline.iter().map(|s| s.to_string()).collect(),
            environ: Some(env(&[("DAD_XVER_SANDBOX", RUN)])),
            pane_id: None,
            fds: Some(vec![
                "/dev/null".into(),
                "/dev/null".into(),
                "/dev/null".into(),
            ]),
            under_daemon: false,
        }
    }

    /// The daemon itself, holding the flat pair it bound in the control.
    fn the_daemon() -> CensusProc {
        CensusProc {
            environ: Some(daemon_environ()),
            fds: Some(vec![
                "/dev/null".into(),
                format!("{RUN}/deck.log"),
                format!("{RUN}/deck.log"),
                "anon_inode:[eventpoll]".into(),
                "socket:[395028666]".into(),
                "socket:[395028667]".into(),
                "/dev/ptmx".into(),
            ]),
            ..exec_d(DAEMON, 2, &[&branch_bin(), "daemon", "serve"])
        }
    }

    /// A stand-in agent in a pane: `setsid`'d by `portable-pty`, the
    /// daemon's environment plus its pane id.
    fn pane(pid: i32, ppid: i32, pane_id: &str) -> CensusProc {
        let mut environ = daemon_environ();
        environ.insert("DOT_AGENT_DECK_PANE_ID".into(), pane_id.into());
        CensusProc {
            environ: Some(environ),
            pane_id: Some(pane_id.to_string()),
            ..exec_d(pid, ppid, &[&format!("{RUN}/bin/claude")])
        }
    }

    /// A per-pane lifetime-cap reaper exactly as `arm_child_group_backstop`
    /// leaves one: a fork of the daemon (its exe, command line and whole
    /// environment), every descriptor closed, reparented to init, in the
    /// session its intermediate `setsid`'d — modelled as `pid - 1`.
    fn reaper(pid: i32) -> CensusProc {
        CensusProc {
            pid,
            ppid: Some(1),
            pgrp_session: Some((pid - 1, pid - 1)),
            exe: Some(PathBuf::from(branch_bin())),
            cmdline: serve(&branch_bin()),
            environ: Some(daemon_environ()),
            pane_id: None,
            fds: Some(Vec::new()),
            under_daemon: false,
        }
    }

    /// `under_daemon` from the fixture's own parent links, as `census()` reads
    /// it from `/proc`.
    fn settle(mut census: Vec<CensusProc>) -> Vec<CensusProc> {
        let under: Vec<i32> = census_descendants(&census, DAEMON)
            .iter()
            .map(|p| p.pid)
            .collect();
        for p in &mut census {
            p.under_daemon = under.contains(&p.pid);
        }
        census
    }

    /// The control's end-of-run census, 10 processes: bwrap's init, the inner
    /// half, the daemon, the old TUI (pid modelled), the three role panes under
    /// the daemon, and the three reapers — reparented to init, which is where
    /// the old judge lost them.
    fn census_ok() -> Vec<CensusProc> {
        let mut c = vec![
            exec_d(1, 0, &["bwrap"]),
            exec_d(
                2,
                1,
                &[
                    &format!("{RUN}/xtask-cross-version"),
                    "--inner-plan",
                    &format!("{RUN}/plan.json"),
                ],
            ),
            the_daemon(),
            exec_d(470, 2, &[&old_bin()]),
        ];
        for (id, pid, reaper_pid) in PANES {
            c.push(pane(pid, DAEMON, id));
            c.push(reaper(reaper_pid));
        }
        settle(c)
    }

    fn judge_with(
        before: &[StatusRow],
        now: &[StatusRow],
        census: &[CensusProc],
        daemon: &Identity,
    ) -> (Verdict, String) {
        let roles = generic_roles();
        judge_role_set(&RoleSetInput {
            roles: &roles,
            before,
            now: Ok(now),
            census: Ok(census),
            daemon,
        })
    }

    fn judge(before: &[StatusRow], now: &[StatusRow], census: &[CensusProc]) -> (Verdict, String) {
        judge_with(before, now, census, &daemon_identity())
    }

    /// The census with one reaper replaced.
    fn with_reaper(pid: i32, f: impl FnOnce(&mut CensusProc)) -> Vec<CensusProc> {
        let mut c = census_ok();
        f(c.iter_mut().find(|p| p.pid == pid).expect("a reaper pid"));
        settle(c)
    }

    fn not_a_reaper(detail: &str, pid: i32) -> bool {
        detail.contains(&format!(
            "a `daemon serve` process other than the daemon and its lifetime-cap reapers: pid \
             {pid} "
        ))
    }

    #[test]
    fn the_1179_controls_three_reparented_socketless_reapers_are_a_pass() {
        let census = census_ok();
        assert_eq!(census.len(), 10, "the control censused 10 processes");
        for (_, _, r) in PANES {
            let p = census.iter().find(|p| p.pid == r).expect("reaper");
            assert!(
                !p.under_daemon,
                "reparented: outside the daemon's tree, as measured"
            );
        }
        let (v, detail) = judge(&three(), &three(), &census);
        assert_eq!(v, Verdict::Pass, "{detail}");
        assert!(
            detail.contains(
                "10 process(es); 3 carry a pane id, 0 of them outside the daemon's tree; 0 \
                 `daemon serve` process(es) besides the daemon (pid 5) and its 3 lifetime-cap \
                 reaper(s)"
            ),
            "{detail}"
        );
        for r in [311, 492, 539] {
            assert!(
                detail.contains(&format!(
                    "pid {r}: no descriptor at all, so no socket; nobody's ancestor; the daemon's \
                     exe, exact command line and whole initial environment, which names a \
                     lifetime cap of 1800 s; process group = session = {} ≠ {r}; parent pid 1",
                    r - 1
                )),
                "{detail}"
            );
        }
    }

    #[test]
    fn a_reparented_reaper_shape_that_holds_a_socket_is_a_fail() {
        // Listening (the daemon's attach socket) or merely connected — both
        // are sockets, and criterion 1 does not ask `/proc/net/unix` which.
        for socket in ["socket:[395028667]", "socket:[777]"] {
            let census = with_reaper(311, |p| p.fds = Some(vec![socket.to_string()]));
            let (v, detail) = judge(&three(), &three(), &census);
            assert_eq!(v, Verdict::Fail, "{detail}");
            assert!(not_a_reaper(&detail, 311), "{detail}");
            assert!(
                detail.contains(&format!("it holds 1 socket(s) [\"{socket}\"]")),
                "{detail}"
            );
            assert!(
                detail.contains("and its 2 lifetime-cap reaper(s)"),
                "the other two still are: {detail}"
            );
        }
    }

    #[test]
    fn a_reparented_reaper_shape_with_a_pane_carrying_descendant_is_a_fail() {
        let mut census = census_ok();
        census.push(pane(620, 311, "4"));
        let census = settle(census);
        let (v, detail) = judge(&three(), &three(), &census);
        assert_eq!(v, Verdict::Fail, "{detail}");
        assert!(not_a_reaper(&detail, 311), "{detail}");
        assert!(
            detail.contains(
                "it is an ancestor of 1 process(es) [pid 620 (pane 4)], 1 of them carrying a \
                 pane id"
            ),
            "{detail}"
        );
        // Deeper than a child counts too.
        let mut census = census_ok();
        census.push(exec_d(620, 311, &["sh"]));
        census.push(pane(621, 620, "4"));
        let (v, detail) = judge(&three(), &three(), &settle(census));
        assert_eq!(v, Verdict::Fail, "{detail}");
        assert!(
            detail.contains(
                "it is an ancestor of 2 process(es) [pid 620, pid 621 (pane 4)], 1 of them \
                 carrying a pane id"
            ),
            "{detail}"
        );
    }

    /// #1179 as the census sees it: the old TUI did not find the daemon,
    /// lazy-spawned one of its own build — `setsid`'d, holding the listeners
    /// it bound — and its session restore ran the three roles under THAT
    /// daemon, outside pid 5's tree, each with a reaper forked from it. The
    /// daemon under test and its own reapers are untouched.
    fn census_1179(second_daemon: CensusProc) -> Vec<CensusProc> {
        let mut c = census_ok();
        for (id, pid) in [("1", 620), ("2", 624), ("3", 628)] {
            c.push(pane(pid, 395, id));
            c.push(CensusProc {
                exe: second_daemon.exe.clone(),
                cmdline: second_daemon.cmdline.clone(),
                environ: second_daemon.environ.clone(),
                ..reaper(pid + 3)
            });
        }
        c.push(second_daemon);
        settle(c)
    }

    fn old_daemon_1179() -> CensusProc {
        CensusProc {
            environ: Some(env(&[
                ("DAD_XVER_SANDBOX", RUN),
                ("TERM", "xterm-256color"),
                ("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "1800"),
            ])),
            fds: Some(vec![
                "/dev/null".into(),
                "socket:[395031001]".into(),
                "socket:[395031002]".into(),
            ]),
            ..exec_d(395, 1, &[&old_bin(), "daemon", "serve"])
        }
    }

    #[test]
    fn the_1179_shape_is_a_fail() {
        let (v, detail) = judge(&three(), &three(), &census_1179(old_daemon_1179()));
        assert_eq!(v, Verdict::Fail, "{detail}");
        // The duplicated role set, outside the daemon's tree.
        for (id, pid) in [("1", 620), ("2", 624), ("3", 628)] {
            assert!(
                detail.contains(&format!(
                    "pid {pid} ({RUN}/bin/claude) carries pane id {id} but is NOT under the \
                     daemon (pid 5)"
                )),
                "{detail}"
            );
        }
        // The second daemon, which listens.
        assert!(not_a_reaper(&detail, 395), "{detail}");
        assert!(
            detail
                .contains("it holds 2 socket(s) [\"socket:[395031001]\", \"socket:[395031002]\"]"),
            "{detail}"
        );
        assert!(
            detail.contains("it is an ancestor of 3 process(es)"),
            "{detail}"
        );
        // The second daemon's own reapers are not the daemon's: its exe.
        for r in [623, 627, 631] {
            assert!(not_a_reaper(&detail, r), "{detail}");
        }
        assert!(
            detail.contains("4 `daemon serve` process(es) besides the daemon (pid 5) and its 3"),
            "the daemon's reapers stay exempt; the second daemon and its reapers do not: {detail}"
        );
    }

    #[test]
    fn the_1179_shape_fails_even_when_the_second_daemon_shares_every_identity_field() {
        // The worst case for criterion 3: a second daemon of the BRANCH build
        // with the daemon's exact environment — so exe, command line,
        // environment and cap all match a reaper's. Holding a socket and
        // parenting the duplicated roles still keep it a problem.
        let twin = CensusProc {
            exe: Some(PathBuf::from(branch_bin())),
            cmdline: serve(&branch_bin()),
            environ: Some(daemon_environ()),
            ..old_daemon_1179()
        };
        let (v, detail) = judge(&three(), &three(), &census_1179(twin));
        assert_eq!(v, Verdict::Fail, "{detail}");
        assert!(not_a_reaper(&detail, 395), "{detail}");
        assert!(detail.contains("it holds 2 socket(s)"), "{detail}");
        assert!(
            detail.contains(
                "it is an ancestor of 3 process(es) [pid 620 (pane 1), pid 624 (pane 2), pid 628 \
                 (pane 3)], 3 of them carrying a pane id"
            ),
            "{detail}"
        );
    }

    #[test]
    fn a_second_daemon_is_a_fail_even_with_no_roles_under_it() {
        let mut census = census_ok();
        census.push(old_daemon_1179());
        let (v, detail) = judge(&three(), &three(), &settle(census));
        assert_eq!(v, Verdict::Fail, "{detail}");
        assert!(not_a_reaper(&detail, 395), "{detail}");
        assert!(
            detail.contains(&format!(
                "its exe `{}` is not the daemon's `{}`",
                old_bin(),
                branch_bin()
            )),
            "{detail}"
        );
    }

    #[test]
    fn an_execd_process_with_the_daemons_command_line_is_not_a_reaper() {
        // Holding nothing but 0/1/2 and no socket at all, with nobody below
        // it: criteria 1 and 2 hold, and it is still no fork of the daemon —
        // its descriptors, its session and its environment say it was exec'd.
        let mut census = census_ok();
        census.push(exec_d(900, 1, &[&branch_bin(), "daemon", "serve"]));
        let (v, detail) = judge(&three(), &three(), &settle(census));
        assert_eq!(v, Verdict::Fail, "{detail}");
        assert!(not_a_reaper(&detail, 900), "{detail}");
        assert!(
            detail.contains("it holds 3 other descriptor(s)"),
            "{detail}"
        );
        assert!(
            detail.contains("its process group 900 and session 900 are not a reaper's"),
            "{detail}"
        );
        assert!(
            detail.contains("its initial environment is not the daemon's (entries that differ: ["),
            "{detail}"
        );
        assert!(
            !detail.contains("socket(s)"),
            "it holds no socket: {detail}"
        );
    }

    #[test]
    fn each_reaper_signature_is_load_bearing() {
        type Tweak = fn(&mut CensusProc);
        let cases: [(&str, Tweak); 7] = [
            ("its descriptor table could not be read", |p| p.fds = None),
            ("it holds 1 other descriptor(s) [\"/dev/null\"]", |p| {
                p.fds = Some(vec!["/dev/null".into()])
            }),
            ("its exe could not be read", |p| p.exe = None),
            ("is not the daemon's exact", |p| {
                p.cmdline.push("--foreground".into())
            }),
            ("entries that differ: [\"DOT_AGENT_DECK_LOG\"]", |p| {
                if let Some(e) = &mut p.environ {
                    e.insert("DOT_AGENT_DECK_LOG".into(), "/elsewhere".into());
                }
            }),
            ("its initial environment could not be read", |p| {
                p.environ = None
            }),
            (
                "its process group 311 and session 311 are not a reaper's",
                |p| p.pgrp_session = Some((311, 311)),
            ),
        ];
        for (want, tweak) in cases {
            let (v, detail) = judge(&three(), &three(), &with_reaper(311, tweak));
            assert_eq!(v, Verdict::Fail, "{want}: {detail}");
            assert!(not_a_reaper(&detail, 311), "{want}: {detail}");
            assert!(detail.contains(want), "{want}: {detail}");
        }
        let (v, detail) = judge(
            &three(),
            &three(),
            &with_reaper(311, |p| p.pgrp_session = None),
        );
        assert_eq!(v, Verdict::Fail, "{detail}");
        assert!(
            detail.contains("its process group and session could not be read"),
            "{detail}"
        );
    }

    #[test]
    fn an_unread_parent_anywhere_blocks_every_exemption() {
        // Pid 470's parent could not be read, so nothing establishes that it
        // does not descend from a reaper.
        let mut census = census_ok();
        census
            .iter_mut()
            .find(|p| p.pid == 470)
            .expect("old TUI")
            .ppid = None;
        let (v, detail) = judge(&three(), &three(), &census);
        assert_eq!(v, Verdict::Fail, "{detail}");
        for r in [311, 492, 539] {
            assert!(not_a_reaper(&detail, r), "{detail}");
        }
        assert!(
            detail.contains("the parent of pid(s) [470] could not be read"),
            "{detail}"
        );
    }

    #[test]
    fn with_no_lifetime_cap_the_daemon_forks_no_reaper_to_exempt() {
        for cap in [None, Some("0"), Some("soon")] {
            let mut daemon = daemon_identity();
            let mut environ = daemon_environ();
            match cap {
                None => environ.remove(MAX_LIFETIME_VAR),
                Some(v) => environ.insert(MAX_LIFETIME_VAR.into(), v.into()),
            };
            daemon.environ = environ.clone();
            let mut census = census_ok();
            for p in &mut census {
                if p.pid == DAEMON || PANES.iter().any(|(_, _, r)| *r == p.pid) {
                    p.environ = Some(environ.clone());
                }
            }
            let (v, detail) = judge_with(&three(), &three(), &census, &daemon);
            assert_eq!(v, Verdict::Fail, "{cap:?}: {detail}");
            assert!(
                detail.contains("the daemon's environment names no lifetime cap"),
                "{cap:?}: {detail}"
            );
        }
    }

    #[test]
    fn a_role_set_restored_into_the_same_daemon_is_a_fail() {
        // The shape tell 1 cannot see: ONE daemon, running the orchestration
        // twice, because the old TUI's restore spawned a second set into it.
        let mut now = three();
        now.extend([
            row("orchestrator (orchestrator)", "4"),
            row("coder", "5"),
            row("reviewer", "6"),
        ]);
        let mut census = census_ok();
        for (id, pid) in [("4", 620), ("5", 624), ("6", 628)] {
            census.push(pane(pid, DAEMON, id));
            census.push(reaper(pid + 3));
        }
        let (v, detail) = judge(&three(), &now, &settle(census));
        assert_eq!(v, Verdict::Fail, "{detail}");
        assert!(
            detail.contains("`coder` is listed 2 time(s), on pane(s) [2, 5]"),
            "{detail}"
        );
    }

    #[test]
    fn a_role_set_replaced_on_new_panes_is_a_fail() {
        let now = vec![
            row("orchestrator (orchestrator)", "4"),
            row("coder", "5"),
            row("reviewer", "6"),
        ];
        let mut census = vec![the_daemon()];
        for (id, pid) in [("4", 620), ("5", 624), ("6", 628)] {
            census.push(pane(pid, DAEMON, id));
        }
        let (v, detail) = judge(&three(), &now, &settle(census));
        assert_eq!(v, Verdict::Fail, "{detail}");
        assert!(detail.contains("the role was replaced"), "{detail}");
    }

    #[test]
    fn a_listed_role_with_no_live_process_under_the_daemon_is_a_fail() {
        let census: Vec<CensusProc> = census_ok().into_iter().filter(|p| p.pid != 490).collect();
        let (v, detail) = judge(&three(), &three(), &census);
        assert_eq!(v, Verdict::Fail, "{detail}");
        assert!(
            detail.contains("`coder`'s pane 2 has no live process"),
            "{detail}"
        );
    }

    #[test]
    fn a_missing_role_is_a_fail() {
        let now: Vec<StatusRow> = three()
            .into_iter()
            .filter(|r| r.role != "reviewer")
            .collect();
        let (v, detail) = judge(&three(), &now, &census_ok());
        assert_eq!(v, Verdict::Fail, "{detail}");
        assert!(
            detail.contains("`reviewer` is listed 0 time(s)"),
            "{detail}"
        );
    }

    #[test]
    fn a_role_set_that_could_not_be_read_is_never_a_pass() {
        let roles = generic_roles();
        let daemon = daemon_identity();
        let census = census_ok();
        let before = three();
        let unreadable = |now, census| {
            judge_role_set(&RoleSetInput {
                roles: &roles,
                before: &before,
                now,
                census,
                daemon: &daemon,
            })
            .0
        };
        assert_eq!(
            unreadable(Err("exited 1"), Ok(&census[..])),
            Verdict::NotChecked
        );
        assert_eq!(
            unreadable(Ok(&before[..]), Err("no /proc")),
            Verdict::NotChecked
        );
        // A census that does not contain the daemon is not a census of the run.
        let foreign: Vec<CensusProc> = census.iter().filter(|p| p.pid != DAEMON).cloned().collect();
        assert_eq!(
            unreadable(Ok(&before[..]), Ok(&foreign[..])),
            Verdict::NotChecked
        );
    }

    #[test]
    fn no_generic_role_name_is_a_substring_of_another() {
        // `rows_for` matches with `contains`; that only counts each role once
        // per row while this holds.
        let roles = generic_roles();
        for a in &roles {
            for b in &roles {
                assert!(a == b || !a.contains(b.as_str()), "{a} contains {b}");
            }
        }
    }

    #[test]
    fn the_main_ui_is_recognised_by_its_stats_bar_and_the_prompt_is_not() {
        // The last lines of the old TUI's grid in the #1179 run.
        let grid = "┗━━ Last: 1m 34s  Tools: 0 ┛│   │\n 0 active  │  0 tools            └──┘\n TYPING   [Command Mode Ctrl+D]";
        assert!(main_ui_drawn(grid));
        assert!(main_ui_drawn(" 12 active  │  3 tools"));
        assert!(
            main_ui_drawn("│ pane text          │ 2 active  │  0 tools"),
            "wherever the layout puts the bar on its row"
        );
        assert!(!main_ui_drawn("x2 active"), "a count is a whole word");
        let prompt = "⚠  Daemon version mismatch  (3 agent(s) running)\n   [S] restart daemon and continue   [any other key] keep current daemon";
        assert!(!main_ui_drawn(prompt));
        assert!(!main_ui_drawn(""));
        assert!(!main_ui_drawn(" active"), "a count is required");
    }

    #[test]
    fn a_probe_role_gets_the_next_card_after_the_fixtures_three() {
        let p = plan(Direction::Reverse, crate::probe::Probe::CrossPaneSessionKey);
        assert_eq!(
            roles(&p),
            vec!["orchestrator", "coder", "reviewer", "alpha", "beta"]
        );
        assert_eq!(
            roles(&plan(Direction::Forward, crate::probe::Probe::Generic)).len(),
            3
        );
    }
}

/// Issue #1579: step 3's `Ctrl+C` against a deck that is still busy opening
/// the orchestration, driven deterministically.
///
/// The deck is a fake, this test binary re-executed under a real PTY as
/// [`fake_tui_child`], drawing the frames the real TUI draws at each step of
/// the `Ctrl+N` flow with the same footer chips. What makes it a model of the
/// race and not just a script is the submit: like the real submit handler,
/// which spawns every role through the daemon before it redraws or reads
/// another key, the fake reads no input and leaves the form's ` COMMAND `
/// frame on screen until the test opens a gate file. So the order of events in
/// the race is the test's to choose, rather than the scheduler's.
#[cfg(test)]
mod quit_dialog_race_tests {
    use super::*;
    use std::io::{Read, Write};

    const GATE_ENV: &str = "XVER_FAKE_TUI_GATE";
    const CHILD_TEST: &str = "inner::quit_dialog_race_tests::fake_tui_child";
    /// Set: the fake draws issue #2895's form, `[dispatcher] [No mode] [Orch:
    /// xver]` opening on dispatcher, as the branch does in a repository.
    /// Unset: the older `[No mode] [Orch: xver]` opening on No mode.
    const DISPATCHER_FIRST_ENV: &str = "XVER_FAKE_TUI_DISPATCHER_FIRST";
    /// What the fake's orchestrator pane shows when a `Ctrl+C` reached it — the
    /// `$ ^C` of the #1579 run's final grid.
    const PANE_GOT_CTRL_C: &str = "$ ^C";

    /// The file the fake writes when it enters the busy submit, beside the gate.
    fn submitted_marker(gate: &Path) -> PathBuf {
        gate.with_extension("submitted")
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Screen {
        Dashboard,
        Picker,
        /// The new-pane form, on the chip at this index of the row; the
        /// orchestration chip, the last, hides the Command field. `Name` is
        /// focus moved on to the Name field.
        Form(usize),
        Name,
        Orchestration,
        Quit,
    }

    /// Not a test of its own: the fake deck for the tests below. Without
    /// [`GATE_ENV`] it returns at once.
    #[test]
    fn fake_tui_child() {
        let Some(gate) = std::env::var_os(GATE_ENV).map(PathBuf::from) else {
            return;
        };
        // Raw mode, as the real TUI sets it: without it the line discipline
        // turns Ctrl+C into SIGINT and holds every key until a newline.
        // SAFETY: plain termios calls on this process's own stdin, a PTY slave.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(0, &mut t), 0, "tcgetattr on the PTY");
            libc::cfmakeraw(&mut t);
            assert_eq!(libc::tcsetattr(0, libc::TCSANOW, &t), 0, "tcsetattr");
        }
        let dispatcher_first = std::env::var_os(DISPATCHER_FIRST_ENV).is_some();
        // The title names the mode only while dispatcher is selected
        // (`dispatcher_title` below); every other state reads `New Agent`.
        let title = "New Agent";
        let row = if dispatcher_first {
            "Mode: [dispatcher] [No mode] [Orch: xver]"
        } else {
            "Mode: [No mode] [Orch: xver]"
        };
        // The orchestration chip is the last; the form opens on the first.
        let orch_index = usize::from(dispatcher_first) + 1;
        let dispatcher_title = "New Agent — dispatcher mode";
        let mut out = std::io::stdout().lock();
        let mut input = std::io::stdin().lock();
        let mut screen = Screen::Dashboard;
        let mut typing = false;
        let mut pane = String::from("$ ");
        loop {
            let (body, footer): (Vec<&str>, &str) = match screen {
                Screen::Dashboard => (vec!["No active agents"], " COMMAND  [New Agent Ctrl+N]"),
                Screen::Picker => (vec!["Pick a directory"], " COMMAND  Space: select"),
                Screen::Form(i) if i == orch_index => (vec![title, row], " COMMAND  Enter: next"),
                Screen::Form(0) if dispatcher_first => (
                    vec![dispatcher_title, row, "Command:"],
                    " COMMAND  Enter: next",
                ),
                Screen::Form(_) => (vec![title, row, "Command:"], " COMMAND  Enter: next"),
                Screen::Name => (vec![title, row, "Name:"], " COMMAND  Enter: submit"),
                Screen::Orchestration if typing => (vec!["┌orchestrator", &pane], " TYPING "),
                Screen::Orchestration => (
                    vec!["┌orchestrator", &pane],
                    " COMMAND  [Back to Pane Ctrl+D] [New Agent Ctrl+N]",
                ),
                Screen::Quit => (
                    vec!["Quit dot-agent-deck?", "> Detach", "  Stop"],
                    " COMMAND ",
                ),
            };
            let mut frame = String::from("\x1b[2J\x1b[H");
            for (row, line) in body.iter().enumerate() {
                frame.push_str(&format!("\x1b[{};1H{line}", row + 1));
            }
            frame.push_str(&format!("\x1b[24;1H{footer}"));
            out.write_all(frame.as_bytes()).unwrap();
            out.flush().unwrap();

            let mut key = [0u8; 1];
            if input.read(&mut key).unwrap_or(0) == 0 {
                return;
            }
            screen = match (screen, key[0]) {
                (Screen::Dashboard, 0x0e) => Screen::Picker,
                (Screen::Picker, b' ') => Screen::Form(0),
                (Screen::Form(i), 0x1b) => {
                    let mut rest = [0u8; 2];
                    input.read_exact(&mut rest).unwrap();
                    match &rest {
                        b"[C" => Screen::Form((i + 1).min(orch_index)),
                        b"[D" => Screen::Form(i.saturating_sub(1)),
                        _ => Screen::Form(i),
                    }
                }
                (Screen::Form(i), b'\r') if i == orch_index => Screen::Name,
                (Screen::Name, b'\r') => {
                    // The submit: busy until the gate opens, reading nothing
                    // and redrawing nothing, then on the start role in
                    // PaneInput — the order the real handler does it in. The
                    // marker tells the test the busy section has begun.
                    std::fs::write(submitted_marker(&gate), b"").unwrap();
                    while !gate.exists() {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    typing = true;
                    Screen::Orchestration
                }
                (Screen::Orchestration, 0x04) => {
                    typing = !typing;
                    Screen::Orchestration
                }
                (Screen::Orchestration, 0x03) if typing => {
                    pane.push_str("^C");
                    Screen::Orchestration
                }
                (Screen::Orchestration, 0x03) => Screen::Quit,
                (Screen::Quit, b'\r') => return,
                (s, _) => s,
            };
        }
    }

    struct Fake {
        deck: pty::PtyDeck,
        gate: PathBuf,
        dir: PathBuf,
    }

    impl Fake {
        fn spawn(tag: &str) -> Self {
            Self::spawn_with(tag, false)
        }

        fn spawn_with(tag: &str, dispatcher_first: bool) -> Self {
            let dir = std::env::temp_dir().join(format!("xver-1579-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("scratch dir");
            let gate = dir.join("spawns-returned");
            let exe = std::env::current_exe().expect("current_exe: this is a test binary");
            let mut env = vec![(GATE_ENV.to_string(), gate.display().to_string())];
            if dispatcher_first {
                env.push((DISPATCHER_FIRST_ENV.to_string(), "1".to_string()));
            }
            let deck = pty::PtyDeck::spawn(pty::PtySpec {
                label: "fake-tui",
                bin: &exe,
                args: &[CHILD_TEST, "--exact", "--nocapture", "--test-threads=1"],
                cwd: &dir,
                env: &env,
                cols: 80,
                rows: 24,
                stream_log: dir.join("fake-tui.stream.txt"),
            })
            .expect("spawn the fake deck under a PTY");
            assert!(
                deck.wait_for_grid_string("No active agents", STEP_TIMEOUT),
                "the fake deck never drew its dashboard:\n{}",
                deck.grid()
            );
            Self { deck, gate, dir }
        }

        fn open_gate(&self) {
            std::fs::write(&self.gate, b"").expect("open the gate");
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.deck.shutdown();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// The control: the sequence step 3 ran before the fix reproduces the #1579
    /// run's end state against the fake, on every run. Without this the fix's
    /// test below could pass against a fake that never models the race.
    #[test]
    fn a_ctrl_c_sent_while_the_open_is_still_busy_reaches_the_orchestrator_pane() {
        let fake = Fake::spawn("control");
        let deck = &fake.deck;
        // `open_orchestration` before the fix: every key up to and including
        // the submit, and no wait after it.
        deck.send(b"\x0e");
        assert!(deck.wait_for_grid_string("Space: select", STEP_TIMEOUT));
        deck.send(b" ");
        assert!(deck.wait_for_grid_string("No mode", STEP_TIMEOUT));
        deck.send(b"\x1b[C");
        assert!(deck.wait_for_grid(STEP_TIMEOUT, |g| !g.contains("Command:")));
        deck.send(b"\r");
        assert!(deck.wait_for_grid_string("Enter: submit", STEP_TIMEOUT));
        deck.send(b"\r");
        // Step 3 before the fix, while the submit is still busy: the form's
        // stale COMMAND chip satisfies the check, so no Ctrl+D is sent.
        assert!(
            ensure_command_mode(deck),
            "the form's frame reads COMMAND, which is the whole race:\n{}",
            deck.grid()
        );
        deck.send(b"\x03");
        fake.open_gate();
        assert!(
            deck.wait_for_grid(STEP_TIMEOUT, |g| g.contains(PANE_GOT_CTRL_C)
                && footer_mode(g) == Some(FooterMode::Typing)),
            "the Ctrl+C should have reached the orchestrator pane in PaneInput, as in the \
             #1579 run:\n{}",
            deck.grid()
        );
        assert!(!deck.grid().contains("Quit dot-agent-deck?"));
    }

    /// The fix: `open_orchestration` returns only once the deck is on the start
    /// role in PaneInput, so step 3's `Ctrl+D` is pressed and its `Ctrl+C` opens
    /// the quit dialog — however long the open stays busy.
    #[test]
    fn step_three_waits_out_the_open_and_its_ctrl_c_opens_the_quit_dialog() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let fake = Fake::spawn("fixed");
        // The spawns return a while after the submit, from outside the steps
        // under test — the way the daemon finishes on its own schedule. The
        // gate opens only once the fake is inside the busy submit, so that
        // section is exercised on every run however slow the form flow was,
        // and only after checking `open_orchestration` is still waiting it out:
        // without the fix it returns as soon as the submit key is sent.
        let returned = Arc::new(AtomicBool::new(false));
        let gate = fake.gate.clone();
        let returned_seen = Arc::clone(&returned);
        let opener = std::thread::spawn(move || {
            let deadline = Instant::now() + STEP_TIMEOUT;
            while !submitted_marker(&gate).exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            let reached = submitted_marker(&gate).exists();
            std::thread::sleep(Duration::from_millis(500));
            let returned_early = returned_seen.load(Ordering::SeqCst);
            std::fs::write(&gate, b"").expect("open the gate");
            (reached, returned_early)
        });
        let opened = open_orchestration(&fake.deck);
        returned.store(true, Ordering::SeqCst);
        let (reached, returned_early) = opener.join().unwrap();
        opened.expect("the orchestration opens");
        assert!(reached, "the fake never entered the busy submit");
        assert!(
            !returned_early,
            "open_orchestration returned while the deck was still busy opening the orchestration"
        );
        assert_eq!(
            footer_mode(&fake.deck.grid()),
            Some(FooterMode::Typing),
            "open_orchestration returned before the deck left the form"
        );
        open_quit_dialog(&fake.deck, "the fake TUI").expect("the quit dialog opens");
        let grid = fake.deck.grid();
        assert!(grid.contains("> Detach"), "{grid}");
        assert!(
            !fake.deck.stream_text().contains(PANE_GOT_CTRL_C),
            "the Ctrl+C reached the orchestrator pane:\n{grid}"
        );
    }

    /// Issue #2895: a setup TUI whose form opens on dispatcher, as the branch
    /// does in the sandbox's repository from that issue on, still has its
    /// orchestration chip selected and opened by `open_orchestration` — one
    /// Right to No mode, a second to the orchestration — rather than the run
    /// aborting with the Command field still shown.
    #[test]
    fn open_orchestration_steps_past_a_dispatcher_default() {
        let fake = Fake::spawn_with("dispatcher-first", true);
        let gate = fake.gate.clone();
        let opener = std::thread::spawn(move || {
            let deadline = Instant::now() + STEP_TIMEOUT;
            while !submitted_marker(&gate).exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            std::fs::write(&gate, b"").expect("open the gate");
        });
        let opened = open_orchestration(&fake.deck);
        opener.join().unwrap();
        opened.expect("the orchestration opens past the dispatcher default");
        assert!(
            submitted_marker(&fake.gate).exists(),
            "the form was never submitted on the orchestration chip:\n{}",
            fake.deck.grid()
        );
        assert_eq!(footer_mode(&fake.deck.grid()), Some(FooterMode::Typing));
    }
}

/// Issue #1755: tells 3 and 4 judge inbox delivery from what the panes'
/// `inbox fetch --json` and `inbox list --json` printed.
#[cfg(test)]
mod inbox_delivery_tests {
    use super::*;

    const SENTINEL: &str = "XVER-DELEGATE-1792517562";
    const ID: &str = "m-oj4hazfz-17f1ec8fb174012f";

    fn fetch_capture(pane: &str, text: &str) -> String {
        let reply = serde_json::json!({"messages": [{
            "id": ID, "subject": "Task from orchestrator", "from": "orchestrator",
            "text": format!("[dot-agent-deck message {ID} from orchestrator]\n{text}\n[end of dot-agent-deck message {ID}]"),
        }]});
        format!("pane={pane}\nexit=0\n{reply}\n")
    }

    fn list_capture(pane: &str, state: &str) -> String {
        let reply = serde_json::json!({"armed": 0, "messages": [{
            "id": ID, "kind": "task", "to": "coder",
            "recipient": {"pane_id": pane, "agent_id": "a-1"},
            "from": {"pane_id": "1"}, "subject": "Task from orchestrator",
            "body_trust": "untrusted", "state": state, "ack_how": "explicit",
            "deliveries": 1, "age_ms": 1200,
        }]});
        format!("pane=1\n{reply}\nexit=0\n")
    }

    /// Scenario: Tell 3 in halves. A fetch that took the delegate and a listing that shows it acknowledged pass both halves; a listing that shows it unacknowledged fails only the listing half; a fetch that took nothing, or ran in another pane, fails the fetch half and leaves no listing half, since the listing has nothing to show.
    #[test]
    fn tell_3_is_judged_in_a_fetch_and_a_listing_half() {
        let fetched = fetch_capture("2", &format!("{SENTINEL} list the files"));
        let halves = |fetch: &str, list: &str| {
            inbox_delivery_halves(Some(fetch), Some(list), SENTINEL, "2", "1").0
        };
        assert_eq!(
            halves(&fetched, &list_capture("2", "acknowledged")),
            vec![("fetch", true), ("listing", true)]
        );
        assert_eq!(
            halves(&fetched, &list_capture("2", "fetched")),
            vec![("fetch", true), ("listing", false)]
        );
        let refused = "pane=2\nError: Could not fetch messages\nexit=1\n";
        assert_eq!(
            halves(refused, &list_capture("2", "queued")),
            vec![("fetch", false)]
        );
        assert_eq!(
            halves(
                &fetch_capture("5", &format!("{SENTINEL} list")),
                &list_capture("2", "acknowledged")
            ),
            vec![("fetch", false)]
        );
        assert_eq!(
            inbox_delivery_halves(None, None, SENTINEL, "2", "1").0,
            vec![("fetch", false)]
        );
        assert_eq!(
            client_output("fetch", Some(refused)),
            vec![("fetch".to_string(), "2".to_string(), refused.to_string())]
        );
        assert!(client_output("fetch", Some("exit=1\n")).is_empty());
    }

    /// Scenario: The coder fetches its delegate and the orchestrator lists that exact message acknowledged in coder's inbox.
    #[test]
    fn a_handed_over_message_listed_as_acknowledged_in_its_pane_passes() {
        let (ok, note) = judge_inbox_delivery(
            Some(&fetch_capture("2", &format!("{SENTINEL} list the files"))),
            Some(&list_capture("2", "acknowledged")),
            SENTINEL,
            "2",
            "1",
        );
        assert!(ok, "{note}");
        assert!(note.contains(ID) && note.contains("`explicit`"), "{note}");
    }

    /// Scenario: The coder fetches an empty inbox while a listing names an acknowledged message; the tell must fail.
    #[test]
    fn an_empty_inbox_fails_whatever_the_listing_says() {
        let empty = format!("pane=2\nexit=0\n{}\n", serde_json::json!({"messages": []}));
        let (ok, note) = judge_inbox_delivery(
            Some(&empty),
            Some(&list_capture("2", "acknowledged")),
            SENTINEL,
            "2",
            "1",
        );
        assert!(!ok);
        assert!(note.contains("no message"), "{note}");
    }

    /// Scenario: The worker fetches an unrelated task; an acknowledged listing must not satisfy this delegate.
    #[test]
    fn a_hand_over_without_the_sentinel_fails() {
        let (ok, _) = judge_inbox_delivery(
            Some(&fetch_capture("2", "some other task")),
            Some(&list_capture("2", "acknowledged")),
            SENTINEL,
            "2",
            "1",
        );
        assert!(!ok);
    }

    /// Scenario: The worker fetches its task but the listing is queued, fetched or undeliverable; each must fail.
    #[test]
    fn a_message_not_yet_acknowledged_fails() {
        for state in ["queued", "fetched", "undeliverable"] {
            let (ok, note) = judge_inbox_delivery(
                Some(&fetch_capture("2", SENTINEL)),
                Some(&list_capture("2", state)),
                SENTINEL,
                "2",
                "1",
            );
            assert!(!ok, "{state}");
            assert!(note.contains(&format!("`{state}`")), "{note}");
        }
    }

    /// Scenario: The coder fetches its delegate but the listing names another recipient; the tell must fail.
    #[test]
    fn the_listing_must_name_the_pane_that_fetched() {
        let (ok, note) = judge_inbox_delivery(
            Some(&fetch_capture("2", SENTINEL)),
            Some(&list_capture("3", "acknowledged")),
            SENTINEL,
            "2",
            "1",
        );
        assert!(!ok);
        assert!(note.contains("no entry"), "{note}");
    }

    /// Scenario: The reviewer receives the delegate and both captures consistently
    /// name that reviewer. Tell 3 must fail because the intended recipient is coder.
    #[test]
    fn a_consistently_wrong_recipient_fails() {
        let (ok, note) = judge_inbox_delivery(
            Some(&fetch_capture("3", SENTINEL)),
            Some(&list_capture("3", "acknowledged")),
            SENTINEL,
            "2",
            "1",
        );
        assert!(!ok, "coder pane 2 was required, but: {note}");
    }

    /// Scenario: A missing capture or empty fetching pane identity must fail the tell.
    #[test]
    fn a_missing_capture_or_pane_id_fails() {
        assert!(
            !judge_inbox_delivery(
                None,
                Some(&list_capture("2", "acknowledged")),
                SENTINEL,
                "2",
                "1"
            )
            .0
        );
        assert!(
            !judge_inbox_delivery(
                Some(&fetch_capture("2", SENTINEL)),
                None,
                SENTINEL,
                "2",
                "1"
            )
            .0
        );
        let no_pane = fetch_capture("", SENTINEL);
        let (ok, note) = judge_inbox_delivery(
            Some(&no_pane),
            Some(&list_capture("", "acknowledged")),
            SENTINEL,
            "2",
            "1",
        );
        assert!(!ok);
        assert!(note.contains("DOT_AGENT_DECK_PANE_ID"), "{note}");
    }

    /// Scenario: Each pane command must start one inbox client, with its executable
    /// quoted literally, so the harness can check isolation before the next ask.
    #[test]
    fn a_fetch_command_starts_one_client_without_a_shell_retry_loop() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("xver-fetch-command-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let cli = root.join("it's a cli $(false)");
        std::fs::write(&cli, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        let script = fetch_command(cli.to_str().unwrap());
        let reply = Command::new("sh").args(["-c", &script]).output().unwrap();
        assert!(reply.status.success(), "{reply:?}");
        assert_eq!(
            String::from_utf8_lossy(&reply.stdout),
            "inbox\nfetch\n--json\nexit=0\n"
        );
        assert!(!script.contains("for ") && !script.contains("while "));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Scenario: The right worker fetches the delegate but the listing was
    /// captured in the reviewer pane. The tell must reject the wrong observer.
    #[test]
    fn the_listing_must_run_in_the_expected_orchestrator_pane() {
        let wrong = list_capture("2", "acknowledged").replacen("pane=1", "pane=3", 1);
        let (ok, note) = judge_inbox_delivery(
            Some(&fetch_capture("2", SENTINEL)),
            Some(&wrong),
            SENTINEL,
            "2",
            "1",
        );
        assert!(!ok, "{note}");
        assert!(note.contains("expected orchestrator pane 1"), "{note}");
    }
}
