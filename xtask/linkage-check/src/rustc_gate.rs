//! Issue #2669: `scripts/rustc-gate.sh`, the machine-wide limit on concurrent
//! compiles of the main `dot_agent_deck` crate.
//!
//! On 2026-12-05 a 27 GB box ran out of memory with four `rustc` processes
//! each compiling that crate at once. `.cargo/config.toml` now runs every
//! `rustc` through this script, so it sits in front of every build on every
//! contributor's machine and in CI. That is why most of what follows tests
//! that it gets OUT of the way: other crates pass straight through, CI and `0`
//! disable it, and every problem it can meet compiles ungated rather than
//! failing or hanging the build. The rest tests the bound itself, the release
//! of a killed holder's slot, and the line a waiting compile prints.
//!
//! The holding tests run twice, once with util-linux `flock` and once with
//! `perl` as the locker, each on a PATH that offers only that one, so the
//! macOS path (no `flock`) is exercised on Linux too. A host short of a tool
//! skips the test that needs it and says so.
//!
//! No test sleeps to wait for something to happen: each one polls for the
//! marker or the output that proves it did, with a deadline.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask/linkage-check sits two levels below the workspace root")
        .to_path_buf()
}

fn rustc_gate() -> PathBuf {
    repo_root().join("scripts/rustc-gate.sh")
}

fn which(tool: &str) -> Option<PathBuf> {
    let out = Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {tool}"))
        .output()
        .ok()?;
    let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && p.starts_with('/')).then(|| PathBuf::from(p))
}

#[derive(Clone, Copy, Debug)]
enum Locker {
    Flock,
    Perl,
    None,
}

/// A directory to use as PATH, holding only what the gate and the stand-in
/// compiler use, plus the chosen locker. `None` when a required tool is
/// missing on this host. `timeout` is optional: without it (macOS has none)
/// the gate's notice goes to its own stderr, which the tests capture too.
///
/// Every tool is resolved BEFORE anything is created, and each locker gets a
/// directory of its own, so a failed `Flock` attempt leaves nothing behind for
/// the `Perl` fallback to trip over. Sharing one directory made the fallback
/// fail on the already-linked `bash`, which on a host with `perl` and no
/// `flock` (macOS) turned most of these tests into silent skips.
fn tool_path(dir: &Path, locker: Locker) -> Option<PathBuf> {
    let mut tools = vec!["bash", "id", "mkdir", "sleep", "date", "cat"];
    match locker {
        Locker::Flock => tools.push("flock"),
        Locker::Perl => tools.push("perl"),
        Locker::None => {}
    }
    let mut found = tools
        .into_iter()
        .map(|tool| Some((tool, which(tool)?)))
        .collect::<Option<Vec<_>>>()?;
    if let Some(t) = which("timeout") {
        found.push(("timeout", t));
    }
    let bin = dir.join(format!("bin-{locker:?}").to_lowercase());
    fs::create_dir_all(&bin).ok()?;
    for (tool, path) in found {
        let link = bin.join(tool);
        if !link.exists() {
            std::os::unix::fs::symlink(path, link).ok()?;
        }
    }
    Some(bin)
}

/// The stand-in compiler. It writes its argv to `$RECORD` when set, creates
/// `$MARK` when set (proof that it is running, and so that its slot is held),
/// then `exec`s `sleep $HOLD`, so the process the test kills IS the holder:
/// the gate and this script both `exec`, keeping one pid throughout.
fn fake_rustc(dir: &Path) -> PathBuf {
    let path = dir.join("fake-rustc");
    fs::write(
        &path,
        "#!/usr/bin/env bash\n\
         [ -n \"${RECORD:-}\" ] && printf '%s\\n' \"$@\" > \"$RECORD\"\n\
         [ -n \"${MARK:-}\" ] && : > \"$MARK\"\n\
         [ -n \"${EXIT_WITH:-}\" ] && exit \"$EXIT_WITH\"\n\
         exec sleep \"${HOLD:-0}\"\n",
    )
    .expect("write the stand-in compiler");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

/// A gate invocation the way cargo makes it: as the CHILD of a process whose
/// stderr is where the user looks. That parent is a `bash` whose stderr goes to
/// `log`; the trailing `exit` keeps bash from exec'ing the gate in its place.
/// `gate_stderr_to_null` sends the gate's OWN stderr to /dev/null, so a line
/// in `log` can only have come through the parent's stderr.
struct Run<'a> {
    bin: &'a Path,
    pool: &'a Path,
    fake: &'a Path,
    crate_name: &'a str,
    env: Vec<(&'a str, String)>,
    gate_stderr_to_null: bool,
}

impl Run<'_> {
    fn command(&self, log: &Path) -> Command {
        let script = if self.gate_stderr_to_null {
            "\"$@\" 2>/dev/null; exit $?"
        } else {
            "\"$@\"; exit $?"
        };
        let mut cmd = Command::new(self.bin.join("bash"));
        cmd.arg("-c")
            .arg(script)
            .arg("cargo-stand-in")
            .arg(rustc_gate())
            .arg(self.fake)
            .args(["--edition=2024", "--crate-name", self.crate_name])
            .args(["--crate-type", "lib"])
            .env_clear()
            .env("PATH", self.bin)
            .env("DAD_BUILD_GATE_DIR", self.pool)
            .env("DAD_RUSTC_JOBS", "2")
            .stdout(Stdio::null())
            .stderr(fs::File::create(log).expect("create the stderr log"));
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        cmd
    }

    fn spawn(&self, log: &Path) -> Child {
        self.command(log).spawn().expect("spawn the gate")
    }

    fn output(&self, log: &Path) -> (Output, String) {
        let out = self.command(log).output().expect("run the gate");
        (out, fs::read_to_string(log).unwrap_or_default())
    }
}

/// Kills what it holds on drop, so a failed assertion leaves no `sleep 60`.
struct Holders(Vec<Child>);

impl Drop for Holders {
    fn drop(&mut self) {
        for c in &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn pool_dir(pool: &Path) -> PathBuf {
    pool.join("rustc")
}

/// Every crate but the main one runs exactly as cargo asked, through `exec`,
/// with no pool created at all: the ~500 dependency compiles of a cold build
/// must not notice the gate.
#[test]
fn rustc_gate_other_crates_pass_straight_through() {
    let dir = tempfile::tempdir().expect("temp dir");
    let Some(bin) =
        tool_path(dir.path(), Locker::Flock).or_else(|| tool_path(dir.path(), Locker::Perl))
    else {
        eprintln!("SKIP: needs bash, id, mkdir, sleep, date, cat and flock or perl");
        return;
    };
    let pool = tempfile::tempdir().expect("pool dir");
    let fake = fake_rustc(dir.path());
    for name in [
        "serde",
        "dot_agent_deck_desktop",
        "xtask_linkage_check",
        "e2e_smoke",
    ] {
        let record = dir.path().join(format!("argv-{name}"));
        let run = Run {
            bin: &bin,
            pool: pool.path(),
            fake: &fake,
            crate_name: name,
            env: vec![("RECORD", record.display().to_string())],
            gate_stderr_to_null: false,
        };
        let (out, log) = run.output(&dir.path().join("log"));
        assert!(out.status.success(), "{name}: {log}");
        assert_eq!(
            fs::read_to_string(&record).expect("the compiler ran"),
            format!("--edition=2024\n--crate-name\n{name}\n--crate-type\nlib\n"),
            "{name}: the argv must reach the compiler untouched"
        );
        assert!(log.is_empty(), "{name} must pass silently: {log}");
    }
    // `rustc -vV`, which cargo sends through the wrapper too, names no crate.
    let record = dir.path().join("argv-version");
    let out = Command::new(bin.join("bash"))
        .arg(rustc_gate())
        .arg(&fake)
        .arg("-vV")
        .env_clear()
        .env("PATH", &bin)
        .env("DAD_BUILD_GATE_DIR", pool.path())
        .env("RECORD", &record)
        .output()
        .expect("run the gate");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read_to_string(&record).unwrap_or_default(), "-vV\n");
    assert!(
        !pool_dir(pool.path()).exists(),
        "a compile that is not the main crate must not even create the pool"
    );
}

/// CI is unaffected: `0`, `off`, and an unset count where `CI` is set all run
/// the main crate's compile without touching a lock. Unset outside CI means
/// the default of 2, which does create the pool.
#[test]
fn rustc_gate_is_off_at_zero_and_in_ci_and_on_by_default() {
    let dir = tempfile::tempdir().expect("temp dir");
    let Some(bin) =
        tool_path(dir.path(), Locker::Flock).or_else(|| tool_path(dir.path(), Locker::Perl))
    else {
        eprintln!("SKIP: needs bash, id, mkdir, sleep, date, cat and flock or perl");
        return;
    };
    let fake = fake_rustc(dir.path());
    let off: [&[(&str, &str)]; 4] = [
        &[("DAD_RUSTC_JOBS", "0")],
        &[("DAD_RUSTC_JOBS", "off")],
        &[("DAD_RUSTC_JOBS", ""), ("CI", "true")],
        &[("DAD_RUSTC_JOBS", ""), ("CI", "1")],
    ];
    for case in off {
        let pool = tempfile::tempdir().expect("pool dir");
        let mark = dir.path().join("ran");
        let _ = fs::remove_file(&mark);
        let mut env = vec![("MARK", mark.display().to_string())];
        env.extend(case.iter().map(|(k, v)| (*k, v.to_string())));
        let run = Run {
            bin: &bin,
            pool: pool.path(),
            fake: &fake,
            crate_name: "dot_agent_deck",
            env,
            gate_stderr_to_null: false,
        };
        let (out, log) = run.output(&dir.path().join("log"));
        assert!(out.status.success() && mark.exists(), "{case:?}: {log}");
        assert!(
            !pool_dir(pool.path()).exists(),
            "{case:?} must disable the gate, but it built a pool"
        );
    }
    for case in [
        &[("DAD_RUSTC_JOBS", "")][..],
        &[("DAD_RUSTC_JOBS", ""), ("CI", "false")],
    ] {
        let pool = tempfile::tempdir().expect("pool dir");
        let run = Run {
            bin: &bin,
            pool: pool.path(),
            fake: &fake,
            crate_name: "dot_agent_deck",
            env: case.iter().map(|(k, v)| (*k, v.to_string())).collect(),
            gate_stderr_to_null: false,
        };
        let (out, log) = run.output(&dir.path().join("log"));
        assert!(out.status.success(), "{case:?}: {log}");
        assert!(
            pool_dir(pool.path()).join("slot.0").exists()
                || pool_dir(pool.path()).join("slot.1").exists(),
            "{case:?}: outside CI an unset count means 2 slots, so a slot must exist"
        );
    }
}

/// The bound and the release, with one locker. Two compiles hold both slots;
/// a third waits and says so, naming the holders; SIGKILLing one holder frees
/// its slot and the third proceeds. SIGKILL is the case that matters: the
/// incident this exists for ended in an OOM kill.
fn holds_at_n_and_frees_a_killed_holder(locker: Locker) {
    let dir = tempfile::tempdir().expect("temp dir");
    let Some(bin) = tool_path(dir.path(), locker) else {
        eprintln!("SKIP: needs bash, id, mkdir, sleep, date, cat and {locker:?} on PATH");
        return;
    };
    let pool = tempfile::tempdir().expect("pool dir");
    let fake = fake_rustc(dir.path());
    let run = |mark: &Path, hold: &str| Run {
        bin: &bin,
        pool: pool.path(),
        fake: &fake,
        crate_name: "dot_agent_deck",
        env: vec![
            ("MARK", mark.display().to_string()),
            ("HOLD", hold.to_string()),
        ],
        gate_stderr_to_null: false,
    };

    // The holders are spawned WITHOUT the bash parent, so the pid the test can
    // kill is the gate's own, which becomes the compiler's through `exec`.
    let mut holders = Holders(Vec::new());
    let marks: Vec<PathBuf> = (0..2)
        .map(|i| dir.path().join(format!("held-{i}")))
        .collect();
    for mark in &marks {
        let child = Command::new(bin.join("bash"))
            .arg(rustc_gate())
            .arg(&fake)
            .args(["--crate-name", "dot_agent_deck"])
            .env_clear()
            .env("PATH", &bin)
            .env("DAD_BUILD_GATE_DIR", pool.path())
            .env("DAD_RUSTC_JOBS", "2")
            .env("MARK", mark)
            .env("HOLD", "60")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn a holder");
        holders.0.push(child);
    }
    wait_for("both holders to start compiling", || {
        marks.iter().all(|m| m.exists())
    });

    // The binary shares the crate's name and never waits (issue #3074): it runs
    // to the end while both slots are held.
    let binary_mark = dir.path().join("binary");
    let binary = Command::new(bin.join("bash"))
        .arg(rustc_gate())
        .arg(&fake)
        .args(["--crate-name", "dot_agent_deck", "--edition=2024"])
        .args(["src/main.rs", "--crate-type", "bin"])
        .env_clear()
        .env("PATH", &bin)
        .env("DAD_BUILD_GATE_DIR", pool.path())
        .env("DAD_RUSTC_JOBS", "2")
        .env("DAD_RUSTC_GATE_WAIT", "20")
        .env("MARK", &binary_mark)
        .output()
        .expect("compile the binary");
    let said = String::from_utf8_lossy(&binary.stderr);
    assert!(binary.status.success() && binary_mark.exists(), "{said}");
    assert!(!said.contains("rustc-gate"), "the binary waited: {said}");

    let waiter_mark = dir.path().join("waited");
    let log = dir.path().join("waiter.log");
    let wait_log = dir.path().join("waits");
    let mut waiting = run(&waiter_mark, "0");
    waiting
        .env
        .push(("DAD_GATE_WAIT_LOG", wait_log.display().to_string()));
    let mut waiter = waiting.spawn(&log);
    wait_for("the waiting line", || {
        fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("waiting for a build slot to compile dot_agent_deck")
    });
    let line = fs::read_to_string(&log).unwrap_or_default();
    assert!(
        !waiter_mark.exists(),
        "a third compile ran while two held both slots: the bound did not hold ({locker:?})"
    );
    for h in &holders.0 {
        assert!(
            line.contains(&format!("pid {}", h.id())),
            "the waiting line must name each holder (pid {}): {line}",
            h.id()
        );
    }

    let mut first = holders.0.remove(0);
    first.kill().expect("SIGKILL a holder");
    first.wait().expect("reap the holder");

    let status = {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(s) = waiter.try_wait().expect("poll the waiter") {
                break s;
            }
            assert!(
                Instant::now() < deadline,
                "the waiter never got the slot a SIGKILLed holder left ({locker:?})"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let text = fs::read_to_string(&log).unwrap_or_default();
    assert!(status.success() && waiter_mark.exists(), "{text}");
    assert!(text.contains("got build slot"), "{text}");
    assert!(
        !text.contains("ungated"),
        "the waiter must have taken the freed slot, not fallen back: {text}"
    );
    let waits = fs::read_to_string(&wait_log).expect("the waiter records its wait");
    let fields: Vec<&str> = waits.split_whitespace().collect();
    assert!(
        fields.len() == 3 && fields[0] == "rustc" && fields[1] <= fields[2],
        "one `rustc <start> <end>` line, not {waits:?}"
    );
}

#[test]
fn rustc_gate_holds_at_n_and_frees_a_killed_holder_with_flock() {
    holds_at_n_and_frees_a_killed_holder(Locker::Flock);
}

/// macOS ships no `flock`; this is the path it takes.
#[test]
fn rustc_gate_holds_at_n_and_frees_a_killed_holder_with_perl() {
    holds_at_n_and_frees_a_killed_holder(Locker::Perl);
}

/// Cargo caches a compiler's stderr with the crate's diagnostics and replays it
/// on every later no-op build, so the waiting line must go to cargo's own
/// stderr, which Linux exposes as `/proc/$PPID/fd/2`. With the gate's own
/// stderr at /dev/null, the line still has to reach the parent's.
#[cfg(target_os = "linux")]
#[test]
fn rustc_gate_writes_the_waiting_line_to_cargo_not_the_compile_output() {
    let dir = tempfile::tempdir().expect("temp dir");
    let Some(bin) = tool_path(dir.path(), Locker::Flock) else {
        eprintln!("SKIP: needs bash, id, mkdir, sleep, date, cat and flock on PATH");
        return;
    };
    if !bin.join("timeout").exists() {
        eprintln!("SKIP: needs `timeout` on PATH");
        return;
    }
    let pool = tempfile::tempdir().expect("pool dir");
    let fake = fake_rustc(dir.path());
    let held = dir.path().join("held");
    let _holder = Holders(vec![
        Command::new(bin.join("bash"))
            .arg(rustc_gate())
            .arg(&fake)
            .args(["--crate-name", "dot_agent_deck"])
            .env_clear()
            .env("PATH", &bin)
            .env("DAD_BUILD_GATE_DIR", pool.path())
            .env("DAD_RUSTC_JOBS", "1")
            .env("MARK", &held)
            .env("HOLD", "60")
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the holder"),
    ]);
    wait_for("the holder to start compiling", || held.exists());
    // Cargo's stderr is a PIPE here, the case the `/proc` route is for: a
    // terminal, or an agent's tool reading the output.
    let mut cmd = Run {
        bin: &bin,
        pool: pool.path(),
        fake: &fake,
        crate_name: "dot_agent_deck",
        env: vec![("DAD_RUSTC_JOBS", "1".into())],
        gate_stderr_to_null: true,
    }
    .command(&dir.path().join("unused.log"));
    let mut waiter = cmd
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the waiter");
    let pipe = waiter.stderr.take().expect("the parent's stderr pipe");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(pipe).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    let line = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("no line reached the parent's stderr pipe");
    let _ = waiter.kill();
    let _ = waiter.wait();
    assert!(
        line.contains("waiting for a build slot"),
        "the parent's stderr got something else: {line}"
    );
}

/// When cargo's stderr is a regular file opened WITHOUT append (`cargo … 2>log`,
/// or an agent's tool capturing to a file), a second descriptor on it would
/// have its own offset, and cargo's next write would overwrite the line. So
/// there the line goes to the compiler's own stderr, which shares cargo's
/// offset. Measured before the fix: a three-build demo lost every waiting line.
#[test]
fn rustc_gate_waiting_line_survives_a_parent_writing_to_a_file() {
    let dir = tempfile::tempdir().expect("temp dir");
    let Some(bin) =
        tool_path(dir.path(), Locker::Flock).or_else(|| tool_path(dir.path(), Locker::Perl))
    else {
        eprintln!("SKIP: needs bash, id, mkdir, sleep, date, cat and flock or perl");
        return;
    };
    let pool = tempfile::tempdir().expect("pool dir");
    let fake = fake_rustc(dir.path());
    let held = dir.path().join("held");
    let mut holders = Holders(vec![
        Command::new(bin.join("bash"))
            .arg(rustc_gate())
            .arg(&fake)
            .args(["--crate-name", "dot_agent_deck"])
            .env_clear()
            .env("PATH", &bin)
            .env("DAD_BUILD_GATE_DIR", pool.path())
            .env("DAD_RUSTC_JOBS", "1")
            .env("MARK", &held)
            .env("HOLD", "60")
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the holder"),
    ]);
    wait_for("the holder to start compiling", || held.exists());

    // The stand-in for cargo writes a long line of its own AFTER the compile,
    // through its own descriptor, as cargo's `Finished` line would.
    let after = format!("cargo-after-the-compile {}", "x".repeat(200));
    let log = dir.path().join("cargo-stderr.log");
    let mut waiter = Command::new(bin.join("bash"))
        .arg("-c")
        .arg("\"$@\"; rc=$?; printf '%s\\n' \"$AFTER\" >&2; exit $rc")
        .arg("cargo-stand-in")
        .arg(rustc_gate())
        .arg(&fake)
        .args(["--crate-name", "dot_agent_deck"])
        .env_clear()
        .env("PATH", &bin)
        .env("DAD_BUILD_GATE_DIR", pool.path())
        .env("DAD_RUSTC_JOBS", "1")
        .env("AFTER", &after)
        .stderr(fs::File::create(&log).expect("create the log"))
        .spawn()
        .expect("spawn the waiter");
    wait_for("the waiting line", || {
        fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("waiting for a build slot")
    });
    let mut first = holders.0.remove(0);
    first.kill().expect("SIGKILL the holder");
    first.wait().expect("reap the holder");
    let status = waiter.wait().expect("wait for the waiter");
    let text = fs::read_to_string(&log).unwrap_or_default();
    assert!(status.success(), "{text}");
    for want in [
        "waiting for a build slot to compile dot_agent_deck",
        "got build slot 0",
        &after,
    ] {
        assert!(
            text.contains(want),
            "`{want}` is missing or overwritten in: {text}"
        );
    }
}

/// The budget bounds every wait: a slot that never frees costs a delay and a
/// line saying so, then the compile runs ungated. Never a hang.
#[test]
fn rustc_gate_compiles_ungated_once_the_wait_budget_runs_out() {
    let dir = tempfile::tempdir().expect("temp dir");
    let Some(bin) =
        tool_path(dir.path(), Locker::Flock).or_else(|| tool_path(dir.path(), Locker::Perl))
    else {
        eprintln!("SKIP: needs bash, id, mkdir, sleep, date, cat and flock or perl");
        return;
    };
    let pool = tempfile::tempdir().expect("pool dir");
    let fake = fake_rustc(dir.path());
    let held = dir.path().join("held");
    let _holder = Holders(vec![
        Command::new(bin.join("bash"))
            .arg(rustc_gate())
            .arg(&fake)
            .args(["--crate-name", "dot_agent_deck"])
            .env_clear()
            .env("PATH", &bin)
            .env("DAD_BUILD_GATE_DIR", pool.path())
            .env("DAD_RUSTC_JOBS", "1")
            .env("MARK", &held)
            .env("HOLD", "60")
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the holder"),
    ]);
    wait_for("the holder to start compiling", || held.exists());
    let ran = dir.path().join("ran");
    let began = Instant::now();
    let (out, log) = Run {
        bin: &bin,
        pool: pool.path(),
        fake: &fake,
        crate_name: "dot_agent_deck",
        env: vec![
            ("DAD_RUSTC_JOBS", "1".into()),
            ("DAD_RUSTC_GATE_WAIT", "1".into()),
            ("MARK", ran.display().to_string()),
        ],
        gate_stderr_to_null: false,
    }
    .output(&dir.path().join("log"));
    assert!(out.status.success() && ran.exists(), "{log}");
    assert!(log.contains("compiling ungated"), "{log}");
    assert!(
        began.elapsed() < Duration::from_secs(20),
        "took {:?}",
        began.elapsed()
    );
}

/// The compiler's exit status is the build's: a failing compile still fails.
/// And a chained wrapper (sccache) runs in front of the compiler for every
/// crate, gets the argv untouched, and does NOT inherit the slot's descriptor,
/// so a server it starts on first use cannot hold a slot for its lifetime.
#[test]
fn rustc_gate_keeps_exit_status_and_chains_a_wrapper_without_the_slot() {
    let dir = tempfile::tempdir().expect("temp dir");
    let Some(bin) =
        tool_path(dir.path(), Locker::Flock).or_else(|| tool_path(dir.path(), Locker::Perl))
    else {
        eprintln!("SKIP: needs bash, id, mkdir, sleep, date, cat and flock or perl");
        return;
    };
    let pool = tempfile::tempdir().expect("pool dir");
    let fake = fake_rustc(dir.path());

    let (out, log) = Run {
        bin: &bin,
        pool: pool.path(),
        fake: &fake,
        crate_name: "dot_agent_deck",
        env: vec![("EXIT_WITH", "3".into())],
        gate_stderr_to_null: false,
    }
    .output(&dir.path().join("log"));
    assert_eq!(out.status.code(), Some(3), "{log}");

    let chained = dir.path().join("chained");
    fs::write(
        &chained,
        "#!/usr/bin/env bash\n\
         printf '%s\\n' \"$@\" > \"$CHAIN_RECORD\"\n\
         if [ -d /proc/$$/fd ]; then for f in /proc/$$/fd/*; do\n\
           t=$(cd /proc/$$/fd && ls -l \"${f##*/}\" 2>/dev/null)\n\
           case \"$t\" in *\"$DAD_BUILD_GATE_DIR\"*) echo leaked > \"$CHAIN_RECORD.fd\";; esac\n\
         done; fi\n\
         exit 7\n",
    )
    .expect("write the chained wrapper");
    fs::set_permissions(&chained, fs::Permissions::from_mode(0o755)).expect("chmod");
    if let Some(ls) = which("ls") {
        let _ = std::os::unix::fs::symlink(ls, bin.join("ls"));
    }
    for name in ["serde", "dot_agent_deck"] {
        let record = dir.path().join(format!("chain-{name}"));
        let (out, log) = Run {
            bin: &bin,
            pool: pool.path(),
            fake: &fake,
            crate_name: name,
            env: vec![
                ("DAD_RUSTC_WRAPPER", chained.display().to_string()),
                ("CHAIN_RECORD", record.display().to_string()),
            ],
            gate_stderr_to_null: false,
        }
        .output(&dir.path().join("log"));
        assert_eq!(out.status.code(), Some(7), "{name}: {log}");
        assert_eq!(
            fs::read_to_string(&record).expect("the chained wrapper ran"),
            format!(
                "{}\n--edition=2024\n--crate-name\n{name}\n--crate-type\nlib\n",
                fake.display()
            ),
            "{name}: the chained wrapper must get the compiler and its argv"
        );
        assert!(
            !dir.path().join(format!("chain-{name}.fd")).exists(),
            "{name}: the chained wrapper inherited the slot's descriptor"
        );
    }
}

/// Cargo hands rustc its jobserver as inherited descriptors. The gate holds its
/// lock on a descriptor that was free, so one already open reaches the
/// compiler unchanged.
#[test]
fn rustc_gate_leaves_inherited_descriptors_alone() {
    let dir = tempfile::tempdir().expect("temp dir");
    let Some(bin) =
        tool_path(dir.path(), Locker::Flock).or_else(|| tool_path(dir.path(), Locker::Perl))
    else {
        eprintln!("SKIP: needs bash, id, mkdir, sleep, date, cat and flock or perl");
        return;
    };
    let pool = tempfile::tempdir().expect("pool dir");
    let token = dir.path().join("token");
    fs::write(&token, "jobserver\n").expect("write the token file");
    let reader = dir.path().join("reader");
    fs::write(
        &reader,
        "#!/usr/bin/env bash\ncat <&9 > \"$READ_TO\"\ncat <&8 >> \"$READ_TO\"\n",
    )
    .expect("write the reader");
    fs::set_permissions(&reader, fs::Permissions::from_mode(0o755)).expect("chmod");
    let read_to = dir.path().join("read");
    let out = Command::new(bin.join("bash"))
        .arg("-c")
        .arg("exec 9<\"$1\" 8<\"$1\"; shift; \"$@\"; exit $?")
        .arg("cargo-stand-in")
        .arg(&token)
        .arg(rustc_gate())
        .arg(&reader)
        .args(["--crate-name", "dot_agent_deck"])
        .env_clear()
        .env("PATH", &bin)
        .env("DAD_BUILD_GATE_DIR", pool.path())
        .env("DAD_RUSTC_JOBS", "2")
        .env("READ_TO", &read_to)
        .output()
        .expect("run the gate");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read_to_string(&read_to).unwrap_or_default(),
        "jobserver\njobserver\n",
        "descriptors 8 and 9 were open before the gate ran and must reach the compiler intact"
    );
    assert!(
        pool_dir(pool.path()).join("slot.0").exists()
            || pool_dir(pool.path()).join("slot.1").exists(),
        "the compile must still have been gated, on some other descriptor"
    );
}

/// Each way the gate can find itself unable to lock compiles ungated, promptly
/// and successfully: no locker at all, a pool base that is a file, a slot path
/// that is a FIFO (opening one for writing would block until a reader came,
/// hanging every compile on the machine), and a count that is not a number.
#[test]
fn rustc_gate_compiles_ungated_when_it_cannot_lock() {
    let dir = tempfile::tempdir().expect("temp dir");
    let fake = fake_rustc(dir.path());
    let check = |bin: &Path, pool: &Path, env: Vec<(&str, String)>, what: &str| -> String {
        let ran = dir.path().join("ran");
        let _ = fs::remove_file(&ran);
        let mut env = env;
        env.push(("MARK", ran.display().to_string()));
        let run = Run {
            bin,
            pool,
            fake: &fake,
            crate_name: "dot_agent_deck",
            env,
            gate_stderr_to_null: false,
        };
        let log = dir.path().join("log");
        let mut child = run.spawn(&log);
        let deadline = Instant::now() + Duration::from_secs(20);
        let status = loop {
            if let Some(s) = child.try_wait().expect("poll") {
                break s;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("{what}: the gate hung instead of compiling ungated");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let text = fs::read_to_string(&log).unwrap_or_default();
        assert!(status.success() && ran.exists(), "{what}: {text}");
        text
    };

    let none_dir = tempfile::tempdir().expect("temp dir");
    if let Some(bin) = tool_path(none_dir.path(), Locker::None) {
        let pool = tempfile::tempdir().expect("pool dir");
        check(&bin, pool.path(), vec![], "no flock and no perl");
        assert!(!pool_dir(pool.path()).exists(), "no locker, so no pool");
    }

    let Some(bin) =
        tool_path(dir.path(), Locker::Flock).or_else(|| tool_path(dir.path(), Locker::Perl))
    else {
        eprintln!("SKIP: needs bash, id, mkdir, sleep, date, cat and flock or perl");
        return;
    };
    let not_a_dir = dir.path().join("a-file");
    fs::write(&not_a_dir, "").expect("write a file where the pool would go");
    check(&bin, &not_a_dir, vec![], "a pool base that is a file");

    let pool = tempfile::tempdir().expect("pool dir");
    let rustc_pool = pool_dir(pool.path());
    fs::create_dir(&rustc_pool).expect("create the pool");
    fs::set_permissions(&rustc_pool, fs::Permissions::from_mode(0o700)).expect("chmod");
    let fifo = rustc_pool.join("slot.0");
    let made = Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if made {
        check(
            &bin,
            pool.path(),
            vec![("DAD_RUSTC_JOBS", "1".into())],
            "a FIFO at a slot path",
        );
    }

    // A FIFO beside a usable slot, where the holder records its pid: the
    // compile takes the slot, skips the record, and runs.
    let pool = tempfile::tempdir().expect("pool dir");
    let rustc_pool = pool_dir(pool.path());
    fs::create_dir(&rustc_pool).expect("create the pool");
    fs::set_permissions(&rustc_pool, fs::Permissions::from_mode(0o700)).expect("chmod");
    let made = Command::new("mkfifo")
        .arg(rustc_pool.join("slot.0.who"))
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if made {
        check(
            &bin,
            pool.path(),
            vec![("DAD_RUSTC_JOBS", "1".into())],
            "a FIFO at a holder record",
        );
        assert!(
            rustc_pool.join("slot.0").is_file(),
            "the slot itself was used"
        );
    }

    let pool = tempfile::tempdir().expect("pool dir");
    let text = check(
        &bin,
        pool.path(),
        vec![("DAD_RUSTC_JOBS", "two".into())],
        "a count that is not a number",
    );
    assert!(text.contains("not a number"), "it must say why: {text}");
    // Leading zeros are decimal, not a malformed octal number.
    let pool = tempfile::tempdir().expect("pool dir");
    check(
        &bin,
        pool.path(),
        vec![("DAD_RUSTC_JOBS", "08".into())],
        "a count of 08",
    );
    assert!(
        pool_dir(pool.path()).exists(),
        "`08` is eight slots, and gated"
    );
}

/// The wiring. Everything above tests a script that nothing would run if the
/// config stopped naming it, or that would gate nothing if the crate it looks
/// for were renamed.
#[test]
fn rustc_gate_is_wired_in_and_names_the_real_crate() {
    let cfg: toml_edit::DocumentMut = fs::read_to_string(repo_root().join(".cargo/config.toml"))
        .expect("read .cargo/config.toml")
        .parse()
        .expect(".cargo/config.toml parses");
    assert_eq!(
        cfg["build"]["rustc-wrapper"].as_str(),
        Some("./scripts/rustc-gate.sh"),
        "`.cargo/config.toml` must route every rustc through scripts/rustc-gate.sh"
    );
    let mode = fs::metadata(rustc_gate())
        .expect("scripts/rustc-gate.sh exists")
        .permissions()
        .mode();
    assert!(
        mode & 0o111 != 0,
        "scripts/rustc-gate.sh must be executable, or every build fails"
    );

    let manifest: toml_edit::DocumentMut = fs::read_to_string(repo_root().join("Cargo.toml"))
        .expect("read Cargo.toml")
        .parse()
        .expect("Cargo.toml parses");
    let crate_name = manifest["package"]["name"]
        .as_str()
        .expect("the root package has a name")
        .replace('-', "_");
    let script = fs::read_to_string(rustc_gate()).expect("read the script");
    assert!(
        script.contains(&format!("[ \"$crate\" = \"{crate_name}\" ]")),
        "the gate must look for the root package's crate name, `{crate_name}`"
    );

    // The binary passes through by its source path, so that path has to be the
    // one cargo uses for it.
    assert!(
        script.contains("src/main.rs) binary=1") && repo_root().join("src/main.rs").is_file(),
        "the gate must let the binary through by the path cargo compiles it from"
    );
    assert!(
        manifest.get("bin").is_none(),
        "a [[bin]] section can move the binary: update scripts/rustc-gate.sh with it"
    );

    // Builds with no `scripts/` or no shell to run it opt out with an EMPTY
    // `RUSTC_WRAPPER`, cargo's "no wrapper"; without it they fail outright.
    let flake = fs::read_to_string(repo_root().join("flake.nix")).expect("read flake.nix");
    assert!(
        flake.contains("RUSTC_WRAPPER = \"\";"),
        "flake.nix's sources carry no scripts/, so its build must set RUSTC_WRAPPER empty"
    );
    let ci = fs::read_to_string(repo_root().join(".github/workflows/ci.yml")).expect("read ci.yml");
    let windows = ci
        .split("\n  build-windows:\n")
        .nth(1)
        .expect("ci.yml has a build-windows job");
    let job = windows.split("\n  build-macos").next().unwrap_or(windows);
    assert!(
        job.contains("RUSTC_WRAPPER: \"\""),
        "build-windows must set RUSTC_WRAPPER empty: Windows cannot run a bash wrapper"
    );
}
