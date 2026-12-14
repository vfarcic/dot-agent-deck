//! Security contracts for the local docs evaluator; fake credentials and children only.

use super::*;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::fs;
#[cfg(unix)]
use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::sync::atomic::AtomicBool;
#[cfg(target_os = "linux")]
use std::time::Instant;

#[cfg(unix)]
fn fake_seed(home: &Path) -> Result<(), String> {
    fs::write(home.join("fake-token"), "not-a-real-credential").map_err(|e| e.to_string())
}

#[cfg(unix)]
fn private_dir(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[cfg(unix)]
fn rejects_writable_base(mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let tmp = private_tempdir();
    let base = tmp.path().join("base");
    private_dir(&base);
    fs::set_permissions(&base, fs::Permissions::from_mode(mode)).unwrap();
    let seeded = Cell::new(false);
    let result = with_workspace(
        &base,
        &tmp.path().join("checkout"),
        &tmp.path().join("out"),
        false,
        || Ok("stand-in".into()),
        |_| {
            seeded.set(true);
            Ok(())
        },
        |_, _, _| Ok(()),
    );
    assert!(
        !seeded.get(),
        "credentials seeded into writable base mode {mode:o}"
    );
    assert!(result.is_err(), "writable base mode {mode:o} was accepted");
}

/// Scenario: A group-writable work base is refused before a credential can be copied.
#[cfg(unix)]
#[test]
fn workspace_refuses_group_writable_base_before_seeding() {
    rejects_writable_base(0o770);
}

/// Scenario: An other-writable work base is refused before a credential can be copied.
#[cfg(unix)]
#[test]
fn workspace_refuses_other_writable_base_before_seeding() {
    rejects_writable_base(0o707);
}

/// Scenario: Injected ownership metadata permits our private base and refuses a foreign owner's base before seeding.
#[cfg(unix)]
#[test]
fn workspace_refuses_foreign_owner_before_seeding() {
    // SAFETY: geteuid has no pointer arguments or side effects.
    let ours = unsafe { libc::geteuid() };
    for owner in [ours, ours.wrapping_add(1)] {
        let tmp = private_tempdir();
        let base = tmp.path().join("base");
        private_dir(&base);
        let seeded = Cell::new(false);
        let inspected = Cell::new(false);
        let result = with_workspace_owner(
            &base,
            &tmp.path().join("checkout"),
            &tmp.path().join("out"),
            false,
            || Ok("stand-in".into()),
            |_| {
                seeded.set(true);
                Ok(())
            },
            |_, _, _| Ok(()),
            |path| {
                assert_eq!(path, base);
                inspected.set(true);
                Ok(owner)
            },
        );
        assert!(inspected.get(), "work base ownership was never inspected");
        assert_eq!(
            seeded.get(),
            owner == ours,
            "credential seeding ignored base ownership"
        );
        assert_eq!(
            result.is_ok(),
            owner == ours,
            "foreign base was accepted or private base refused"
        );
    }
}

/// Scenario: A newly allocated base is private before the credential seed callback is invoked.
#[cfg(unix)]
#[test]
fn workspace_creates_base_mode_0700_before_seeding() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = private_tempdir();
    let base = tmp.path().join("new-base");
    with_workspace(
        &base,
        &tmp.path().join("checkout"),
        &tmp.path().join("out"),
        false,
        || Ok("stand-in".into()),
        |_| {
            assert_eq!(
                fs::metadata(&base).unwrap().permissions().mode() & 0o777,
                0o700,
                "new work base is not private before credential seeding"
            );
            Ok(())
        },
        |_, _, _| Ok(()),
    )
    .unwrap();
}

/// Scenario: A run callback panics after seeding; unwinding removes HOME even when the site is kept.
// Unix only: the workspace these use refuses to run off Unix
// (`UNSUPPORTED_PLATFORM`), since only there can it hold the work directory
// by descriptor and kill a timed-out agent's process tree.
#[cfg(unix)]
#[test]
fn credential_home_is_removed_when_run_panics() {
    for keep in [false, true] {
        let tmp = private_tempdir();
        let home_path = RefCell::new(None);
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            with_workspace(
                &tmp.path().join("base"),
                &tmp.path().join("checkout"),
                &tmp.path().join("out"),
                keep,
                || Ok("stand-in".into()),
                fake_seed,
                |_, _, home| {
                    assert!(home.join("fake-token").exists());
                    *home_path.borrow_mut() = Some(home.to_path_buf());
                    panic!("injected panic after seeding")
                },
            )
        }));
        assert!(panicked.is_err(), "injected panic did not unwind");
        let home = home_path.into_inner().expect("run callback never started");
        assert!(
            !home.exists(),
            "credential HOME survived run panic: keep={keep}"
        );
    }
}

/// Scenario: An unrepresentable timeout is rejected before the evaluator could seed credentials.
#[test]
fn absurd_timeout_is_refused_before_seeding() {
    let parsed = catch_unwind(|| parse_args(&["--timeout".into(), u64::MAX.to_string()]));
    assert!(parsed.is_ok(), "timeout validation panicked");
    assert!(
        parsed.unwrap().is_err(),
        "u64::MAX timeout was accepted before credential seeding"
    );
    assert!(
        parse_args(&["--timeout".into(), "300".into()])
            .unwrap()
            .is_some()
    );
}

/// Scenario: The source metadata commands disable executable fsmonitor and global/system config.
#[test]
fn source_git_commands_disable_execution_capable_configuration() {
    for args in [
        vec!["rev-parse", "HEAD"],
        vec!["status", "--porcelain", "--", "docs"],
    ] {
        let cmd = git_command(Path::new("/source"), &args);
        let argv: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            argv.windows(2).any(|w| w == ["-c", "core.fsmonitor=false"]),
            "source metadata command can execute core.fsmonitor: {argv:?}"
        );
        let env: std::collections::BTreeMap<_, _> = cmd.get_envs().collect();
        assert_eq!(
            env.get(std::ffi::OsStr::new("GIT_CONFIG_NOSYSTEM")),
            Some(&Some(std::ffi::OsStr::new("1"))),
            "source metadata inherits system config"
        );
        assert_eq!(
            env.get(std::ffi::OsStr::new("GIT_CONFIG_GLOBAL")),
            Some(&Some(std::ffi::OsStr::new(if cfg!(windows) {
                "NUL"
            } else {
                "/dev/null"
            }))),
            "source metadata inherits global config"
        );
    }
}

/// Scenario: Provenance is observed at the build boundary and unchanged sources remain unflagged.
#[test]
fn provenance_captures_git_state_before_model_runs() {
    let observations = Cell::new(0);
    let snapshot = SourceSnapshot::capture(|| {
        observations.set(observations.get() + 1);
        ("built-commit".into(), false)
    });
    assert_eq!(
        observations.get(),
        1,
        "source provenance was not captured at site-build time"
    );
    assert_eq!(snapshot.finish(), ("built-commit".into(), false, false));
    assert_eq!(
        observations.get(),
        2,
        "source was not compared again after the model runs"
    );
}

/// Scenario: A commit or dirty-state change during evaluation preserves the built snapshot and flags the change.
#[test]
fn provenance_preserves_built_state_and_flags_source_changes() {
    for before in [
        ("built-commit".to_string(), false),
        ("built-commit".to_string(), true),
    ] {
        let state = RefCell::new(before.clone());
        let snapshot = SourceSnapshot::capture(|| state.borrow().clone());
        *state.borrow_mut() = ("new-commit".into(), false);
        let (commit, dirty, changed) = snapshot.finish();
        assert_eq!(
            (commit, dirty),
            before,
            "report provenance identifies post-run docs instead of built docs"
        );
        assert!(changed, "source changes during evaluation were not flagged");
    }
    let state = Cell::new(false);
    let snapshot = SourceSnapshot::capture(|| ("same-commit".into(), state.get()));
    state.set(true);
    assert!(
        snapshot.finish().2,
        "dirty-only source change during evaluation was not flagged"
    );
}

/// Scenario: Both authentication modes disable ancestor instructions while retaining the restricted file tools.
#[test]
fn claude_disables_customizations_without_weakening_confinement() {
    let args = agent::claude_args("haiku", "fixture prompt");
    for flag in [
        "-p",
        "--restricted",
        "--strict-mcp-config",
        "--disable-slash-commands",
    ] {
        assert!(
            args.iter().any(|a| a == flag),
            "confinement flag missing: {flag}"
        );
    }
    for flag in ["--tools", "--allowedTools"] {
        let index = args.iter().position(|a| a == flag).unwrap();
        assert_eq!(args[index + 1], "Read,Glob,Grep");
    }
    assert!(
        args.iter().any(|a| a == "--safe-mode"),
        "ancestor CLAUDE.md/customizations are not disabled with --safe-mode"
    );
    assert!(
        !args.iter().any(|a| a == "--bare"),
        "--bare disables OAuth authentication"
    );
    assert_eq!(args.last().unwrap(), "fixture prompt");
}

fn passing_question_and_run() -> (questions::Question, agent::Run) {
    let q = questions::parse(include_str!("../questions.toml"))
        .unwrap()
        .into_iter()
        .find(|q| q.id == "session-management-01")
        .unwrap();
    let run = agent::Run {
        stdout: json!({"type":"result", "is_error":false, "result":"ANSWER: Blocked"}).to_string(),
        stderr: "stand-in diagnostic".into(),
        duration: Duration::ZERO,
        error: None,
    };
    (q, run)
}

fn artifact_failure_is_reported(extension: &str) {
    let tmp = private_tempdir();
    let (q, run) = passing_question_and_run();
    let attempted = RefCell::new(Vec::new());
    let result = record_run(&q, &run, tmp.path(), tmp.path(), |path, text| {
        attempted
            .borrow_mut()
            .push(path.extension().unwrap().to_string_lossy().into_owned());
        if path.extension().unwrap() == extension {
            Err(std::io::Error::other(format!(
                "injected {extension} write failure"
            )))
        } else {
            fs::write(path, text)
        }
    });
    assert!(
        result.correct,
        "artifact failure discarded the passing answer/grade"
    );
    assert_eq!(result.answer, "ANSWER: Blocked");
    assert_eq!(
        *attempted.borrow(),
        ["jsonl", "stderr"],
        "one artifact failure skipped the other write"
    );
    assert!(
        result
            .error
            .as_deref()
            .is_some_and(|e| e.contains(&format!("injected {extension} write failure"))),
        "{extension} artifact write failure was silently dropped: {:?}",
        result.error
    );
    let report = Report::new(
        RunInfo {
            started: "fixture".into(),
            model: "stand-in".into(),
            commit: "fixture".into(),
            docs_dirty: false,
        },
        vec![result],
        &[q.page],
        vec![],
        0,
    );
    assert_eq!(report.errors, 1, "report hides artifact failure");
    assert!(
        report
            .markdown()
            .contains(&format!("injected {extension} write failure")),
        "summary hides artifact failure for a correct answer"
    );
    for threshold in [None, Some(100.0)] {
        let out = tmp.path().join(if threshold.is_some() {
            "gate"
        } else {
            "ungated"
        });
        assert!(
            write_and_check(&report, &out, threshold).is_err(),
            "lost evidence still exits successfully"
        );
        let json: Value =
            serde_json::from_slice(&fs::read(out.join("results.json")).unwrap()).unwrap();
        assert_eq!(json["correct"], 1);
        assert!(
            json["results"][0]["error"]
                .as_str()
                .unwrap()
                .contains("write failure")
        );
    }
}

/// Scenario: Losing a raw transcript preserves the grade but records the failure and fails the release gate.
#[test]
fn transcript_write_failure_is_reported_and_fails_the_gate() {
    artifact_failure_is_reported("jsonl");
}

/// Scenario: Losing nonempty stderr preserves the grade but records the failure and fails the release gate.
#[test]
fn stderr_write_failure_is_reported_and_fails_the_gate() {
    artifact_failure_is_reported("stderr");
}

#[cfg(target_os = "linux")]
fn process_running(pid: libc::pid_t) -> bool {
    // A killed descendant can await init's reap. A zombie cannot retain a pipe or run requests.
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, fields)| !fields.starts_with('Z'))
    })
}

#[cfg(target_os = "linux")]
fn cancellation_stops_group(leader_exits: bool) {
    use std::os::unix::fs::PermissionsExt;
    let tmp = private_tempdir();
    let cli = tmp.path().join("stand-in");
    // Both shell and descendant self-terminate in two seconds on the broken implementation.
    // The pid file is the readiness handshake; no real signal is sent to the test process.
    fs::write(
        &cli,
        format!(
            "#!/bin/sh\n/bin/sleep 2 &\nprintf '%s %s\\n' \"$$\" \"$!\" > \"$HOME/pids\"\n{}\n",
            if leader_exits { "exit 0" } else { "wait" }
        ),
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let cancellation = AtomicBool::new(false);
    let captured = RefCell::new(None);
    let started = Instant::now();
    let status = with_workspace(
        &tmp.path().join("base"),
        &tmp.path().join("checkout"),
        &tmp.path().join("out"),
        true,
        || Ok(cli.clone()),
        fake_seed,
        |cli, site, home| {
            let pids_path = home.join("pids");
            let (run, pids) = std::thread::scope(|scope| {
                let ready = scope.spawn(|| {
                    let limit = Instant::now() + Duration::from_secs(5);
                    loop {
                        if let Ok(text) = fs::read_to_string(&pids_path) {
                            let pids: Vec<libc::pid_t> = text
                                .split_whitespace()
                                .map(|p| p.parse().unwrap())
                                .collect();
                            if pids.len() == 2 {
                                cancellation.store(true, Ordering::SeqCst);
                                return pids;
                            }
                        }
                        assert!(Instant::now() < limit, "stand-in did not publish readiness");
                        std::thread::yield_now();
                    }
                });
                let run = agent::run_claude_cancellable(
                    cli,
                    site,
                    home,
                    agent::Auth::OAuth,
                    "stand-in",
                    "fixture",
                    Duration::from_secs(4),
                    &cancellation,
                );
                (run, ready.join().unwrap())
            });
            *captured.borrow_mut() = Some((home.to_path_buf(), pids, run.error.clone()));
            match run.error {
                Some(error) => Err(error),
                None => Ok(()),
            }
        },
    );
    let (home, pids, error) = captured.into_inner().expect("run never started");
    assert!(
        cancellation.load(Ordering::SeqCst),
        "cancellation was never requested"
    );
    assert!(!home.exists(), "credential HOME survived cancellation");
    assert!(
        error
            .as_deref()
            .is_some_and(|e| e.to_ascii_lowercase().contains("cancel")),
        "running child ignored cancellation: {error:?}; leader_exits={leader_exits}"
    );
    assert!(status.is_err(), "cancelled evaluation returned success");
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "cancellation waited for child deadline/natural exit"
    );
    for pid in &pids {
        assert!(
            !process_running(*pid),
            "cancelled process group member {pid} is still running"
        );
    }
    // SAFETY: waitpid is restricted to our recorded stand-in child and a stack status integer.
    let mut child_status = 0;
    let waited = unsafe { libc::waitpid(pids[0], &mut child_status, libc::WNOHANG) };
    assert_eq!(
        waited, -1,
        "stand-in leader was not reaped by the evaluator"
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );
}

/// Scenario: Cancellation kills a running stand-in and its descendant, reaps the child, and removes HOME before returning.
#[cfg(target_os = "linux")]
#[test]
fn cancellation_kills_and_reaps_the_running_process_group_and_removes_home() {
    cancellation_stops_group(false);
}

/// Scenario: Cancellation also kills a pipe-holding descendant after its leader exits, then removes HOME.
#[cfg(target_os = "linux")]
#[test]
fn cancellation_bounds_pipe_collection_after_the_leader_exits() {
    cancellation_stops_group(true);
}

/// Scenario: The work base is given through an intermediate symlink that is repointed at an attacker's tree after the run starts; cleanup still removes only the real run's HOME and an outside `home/sentinel` survives.
#[cfg(unix)]
#[test]
fn workspace_pins_the_canonical_base_past_a_repointed_intermediate_symlink() {
    use std::os::unix::fs::symlink;
    let tmp = private_tempdir();
    let root = tmp.path().canonicalize().unwrap();
    let trusted = root.join("trusted");
    private_dir(&trusted);
    private_dir(&trusted.join("base"));
    let outside = root.join("outside");
    fs::create_dir_all(outside.join("home")).unwrap();
    fs::write(outside.join("home/sentinel"), "must survive").unwrap();
    let evil = root.join("evil");
    fs::create_dir_all(evil.join("base")).unwrap();
    let link = root.join("link");
    symlink(&trusted, &link).unwrap();
    let real_home = RefCell::new(None);
    let result = with_workspace(
        &link.join("base"),
        &root.join("checkout"),
        &root.join("out"),
        false,
        || Ok("stand-in".into()),
        fake_seed,
        |_, _, home| {
            assert!(
                home.starts_with(trusted.join("base")),
                "the run was allocated through the mutable link: {}",
                home.display()
            );
            let run_name = home.parent().unwrap().file_name().unwrap();
            // The link's owner repoints it at a tree whose copy of the run
            // directory leads outside.
            symlink(&outside, evil.join("base").join(run_name)).unwrap();
            fs::remove_file(&link).unwrap();
            symlink(&evil, &link).unwrap();
            *real_home.borrow_mut() = Some(home.to_path_buf());
            Ok(())
        },
    );
    assert!(result.is_ok(), "{result:?}");
    assert!(
        outside.join("home/sentinel").exists(),
        "cleanup followed the repointed link and deleted outside/home/sentinel"
    );
    let home = real_home.into_inner().expect("run callback never started");
    assert!(!home.exists(), "the real credential HOME survived");
    assert!(
        !home.parent().unwrap().exists(),
        "the real run directory survived"
    );
}

/// How the injected collector start fails after the child was spawned.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug)]
enum CollectorFailure {
    Error,
    Panic,
}

#[cfg(target_os = "linux")]
fn collector_failure_stops_group(failure: CollectorFailure) {
    use std::os::unix::fs::PermissionsExt;
    let tmp = private_tempdir();
    let cli = tmp.path().join("stand-in");
    // The descendant self-terminates in two seconds, bounding the fixture if
    // the evaluator leaves it running. The pid file is the readiness handshake.
    fs::write(
        &cli,
        "#!/bin/sh\n/bin/sleep 2 &\nprintf '%s %s\\n' \"$$\" \"$!\" > \"$HOME/pids\"\nwait\n",
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let captured = RefCell::new(None);
    let started = Instant::now();
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        with_workspace(
            &tmp.path().join("base"),
            &tmp.path().join("checkout"),
            &tmp.path().join("out"),
            false,
            || Ok(cli.clone()),
            fake_seed,
            |cli, site, home| {
                let calls = Cell::new(0);
                let spawn = |reader: Box<dyn FnOnce() + Send + 'static>| {
                    calls.set(calls.get() + 1);
                    if calls.get() == 1 {
                        std::thread::Builder::new().spawn(reader).map(drop)
                    } else {
                        let limit = Instant::now() + Duration::from_secs(5);
                        let pids: Vec<libc::pid_t> = loop {
                            if let Ok(text) = fs::read_to_string(home.join("pids")) {
                                let pids: Vec<libc::pid_t> = text
                                    .split_whitespace()
                                    .filter_map(|p| p.parse().ok())
                                    .collect();
                                if pids.len() == 2 {
                                    break pids;
                                }
                            }
                            assert!(Instant::now() < limit, "stand-in did not publish readiness");
                            std::thread::yield_now();
                        };
                        *captured.borrow_mut() = Some((home.to_path_buf(), pids));
                        match failure {
                            CollectorFailure::Error => {
                                Err(std::io::Error::other("injected thread-creation failure"))
                            }
                            CollectorFailure::Panic => panic!("injected panic after spawn"),
                        }
                    }
                };
                let run = agent::run_claude_supervised(
                    cli,
                    site,
                    home,
                    agent::Auth::OAuth,
                    "stand-in",
                    "fixture",
                    Duration::from_secs(4),
                    &AtomicBool::new(false),
                    &spawn,
                );
                match run.error {
                    Some(error) => Err(error),
                    None => Ok(()),
                }
            },
        )
    }));
    let (home, pids) = captured
        .into_inner()
        .expect("the failing collector was never started");
    match (failure, &outcome) {
        (CollectorFailure::Error, Ok(Err(e))) => assert!(
            e.contains("injected thread-creation failure"),
            "collector failure was not reported: {e}"
        ),
        (CollectorFailure::Panic, Err(_)) => {}
        _ => panic!("unexpected outcome for {failure:?}: {outcome:?}"),
    }
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "the evaluator waited for the child's natural exit"
    );
    assert!(!home.exists(), "credential HOME survived {failure:?}");
    for pid in &pids {
        assert!(
            !process_running(*pid),
            "process group member {pid} survived {failure:?}"
        );
    }
    // SAFETY: waitpid is restricted to our recorded stand-in child and a stack status integer.
    let mut child_status = 0;
    let waited = unsafe { libc::waitpid(pids[0], &mut child_status, libc::WNOHANG) };
    assert_eq!(
        waited, -1,
        "stand-in leader was not reaped after {failure:?}"
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );
}

/// Scenario: Starting the stderr reader fails after the stand-in agent was spawned; its process group is killed, the child reaped and HOME removed.
#[cfg(target_os = "linux")]
#[test]
fn collector_start_failure_kills_and_reaps_the_spawned_group() {
    collector_failure_stops_group(CollectorFailure::Error);
}

/// Scenario: A panic while starting the stderr reader unwinds past a spawned stand-in agent; its process group is killed, the child reaped and HOME removed.
#[cfg(target_os = "linux")]
#[test]
fn panic_after_spawn_kills_and_reaps_the_spawned_group() {
    collector_failure_stops_group(CollectorFailure::Panic);
}

/// Scenario: A run is cancelled and its reports cannot be written; the cancellation error says so instead of pointing at partial reports.
#[test]
fn cancellation_keeps_a_report_write_failure() {
    let tmp = private_tempdir();
    let (q, run) = passing_question_and_run();
    let result = record_run(&q, &run, tmp.path(), tmp.path(), |_, _| Ok(()));
    let report = Report::new(
        RunInfo {
            started: "fixture".into(),
            model: "stand-in".into(),
            commit: "fixture".into(),
            docs_dirty: false,
        },
        vec![result],
        &[q.page],
        vec![],
        0,
    );
    // A file where the output directory should be: the write fails.
    let out = tmp.path().join("occupied");
    fs::write(&out, "not a directory").unwrap();
    let err = conclude(&report, &out, None, true, 2).unwrap_err();
    assert!(err.contains("cancelled"), "{err}");
    assert!(
        err.contains("could not be written"),
        "cancellation hid the report-write failure: {err}"
    );
    assert!(!err.contains("partial reports in"), "{err}");
    let written = tmp.path().join("written");
    let err = conclude(&report, &written, None, true, 2).unwrap_err();
    assert!(err.contains("partial reports in"), "{err}");
    assert!(written.join("results.json").exists());
}

/// Run [`with_workspace_hooks`] on `base` with a stand-in CLI, the fake seed
/// and `run`, judging owners with `uid` and calling `after_step` after each
/// resolver step.
#[cfg(unix)]
fn workspace_with_hooks(
    base: &Path,
    root: &Path,
    uid: &mut dyn FnMut(&Path, workdir::Kind, &workdir::Observed) -> Result<u32, String>,
    after_step: &mut dyn FnMut(&Path),
    run: impl FnOnce(&Path, &Path, &Path) -> Result<(), String>,
) -> Result<(), String> {
    with_workspace_hooks(
        base,
        &root.join("checkout"),
        &root.join("out"),
        false,
        || Ok("stand-in".into()),
        fake_seed,
        run,
        &mut workdir::Hooks { uid, after_step },
    )
}

#[cfg(unix)]
fn run_dirs_in(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("run-"))
        .collect()
}

/// Scenario: The work base is given through an intermediate symlink that is retargeted at an attacker's tree right after the resolver read it; the owner the base is judged by is the one `fstat` reports for the held descriptor of the genuine base, the run stays in the genuine tree, and an outside `home/sentinel` survives cleanup.
#[cfg(unix)]
#[test]
fn workspace_owner_comes_from_the_held_descriptor_past_a_retargeted_link() {
    use std::os::unix::fs::{MetadataExt, symlink};
    let tmp = private_tempdir();
    let root = tmp.path().canonicalize().unwrap();
    let trusted = root.join("trusted");
    private_dir(&trusted);
    private_dir(&trusted.join("base"));
    let evil = root.join("evil");
    private_dir(&evil);
    private_dir(&evil.join("base"));
    let outside = root.join("outside");
    fs::create_dir_all(outside.join("home")).unwrap();
    fs::write(outside.join("home/sentinel"), "must survive").unwrap();
    let link = root.join("link");
    symlink(&trusted, &link).unwrap();
    let genuine = fs::metadata(trusted.join("base")).unwrap();
    let judged = RefCell::new(Vec::new());
    let retargeted = Cell::new(false);
    let result = workspace_with_hooks(
        &link.join("base"),
        &root,
        &mut |path, kind, observed| {
            judged
                .borrow_mut()
                .push((path.to_path_buf(), kind, *observed));
            Ok(observed.uid)
        },
        &mut |path| {
            if path == link {
                // The link's owner repoints it between the resolver reading
                // it and the base being opened and judged.
                fs::remove_file(&link).unwrap();
                symlink(&evil, &link).unwrap();
                retargeted.set(true);
            }
        },
        |_, _, home| {
            assert!(
                home.starts_with(trusted.join("base")),
                "the run left the checked tree: {}",
                home.display()
            );
            let run_name = home.parent().unwrap().file_name().unwrap();
            symlink(&outside, evil.join("base").join(run_name)).unwrap();
            Ok(())
        },
    );
    assert!(retargeted.get(), "the link was never resolved");
    assert!(result.is_ok(), "{result:?}");
    let judged = judged.into_inner();
    let base_judgement = judged
        .iter()
        .find(|(_, kind, _)| *kind == workdir::Kind::Base)
        .expect("the base's owner was never judged");
    assert_eq!(base_judgement.0, trusted.join("base"));
    assert_eq!(
        (
            base_judgement.2.uid,
            base_judgement.2.dev,
            base_judgement.2.ino
        ),
        (genuine.uid(), genuine.dev(), genuine.ino()),
        "the owner was not read from the held descriptor of the checked base"
    );
    assert!(
        !judged.iter().any(|(p, _, _)| p.starts_with(&evil)),
        "the retargeted link's tree was inspected: {judged:?}"
    );
    assert!(outside.join("home/sentinel").exists());
    assert!(run_dirs_in(&trusted.join("base")).is_empty());
}

/// Scenario: A symlink owned by another user (presented through the injected owner) sits in the supplied work-dir path; the eval refuses it before seeding with a message to pass the real path, and creates nothing behind it.
#[cfg(unix)]
#[test]
fn workspace_refuses_a_symlink_component_another_user_could_repoint() {
    use std::os::unix::fs::symlink;
    let tmp = private_tempdir();
    let root = tmp.path().canonicalize().unwrap();
    let trusted = root.join("trusted");
    private_dir(&trusted);
    private_dir(&trusted.join("base"));
    let link = root.join("link");
    symlink(&trusted, &link).unwrap();
    // SAFETY: geteuid has no pointer arguments or side effects.
    let foreign = unsafe { libc::geteuid() }.wrapping_add(1);
    let ran = Cell::new(false);
    let result = workspace_with_hooks(
        &link.join("base"),
        &root,
        &mut |_, kind, observed| {
            Ok(if kind == workdir::Kind::Symlink {
                foreign
            } else {
                observed.uid
            })
        },
        &mut |_| {},
        |_, _, _| {
            ran.set(true);
            Ok(())
        },
    );
    let err = result.unwrap_err();
    assert!(!ran.get(), "the run started behind a foreign symlink");
    assert!(
        err.contains("symlink") && err.contains("real path") && err.contains("link"),
        "unclear refusal: {err}"
    );
    assert!(run_dirs_in(&trusted.join("base")).is_empty());
}

/// Scenario: At every step of resolving the work base (after each component is opened, and after the run directory is allocated) the prefix `A` is renamed away and an attacker's tree moved into its place, with a symlink to an outside directory planted where the run directory would be; each run is either refused before seeding or confined to the genuinely checked base, nothing is left behind there, and the outside `home/sentinel` survives.
#[cfg(unix)]
#[test]
fn workspace_prefix_swapped_between_component_opens_is_refused_or_confined() {
    use std::os::unix::fs::{MetadataExt, symlink};
    // SAFETY: geteuid has no pointer arguments or side effects.
    let foreign = unsafe { libc::geteuid() }.wrapping_add(1);
    for step in 0.. {
        let tmp = private_tempdir();
        let root = tmp.path().canonicalize().unwrap();
        let a = root.join("A");
        private_dir(&a);
        private_dir(&a.join("inner"));
        private_dir(&a.join("inner/base"));
        let replacement = root.join("replacement");
        private_dir(&replacement);
        private_dir(&replacement.join("inner"));
        private_dir(&replacement.join("inner/base"));
        let outside = root.join("outside");
        fs::create_dir_all(outside.join("home")).unwrap();
        fs::write(outside.join("home/sentinel"), "must survive").unwrap();
        let id = |p: &Path| {
            let m = fs::metadata(p).unwrap();
            (m.dev(), m.ino())
        };
        let genuine = id(&a.join("inner/base"));
        // The attacker's inner directories, presented as another user's.
        let hostile = [
            id(&replacement.join("inner")),
            id(&replacement.join("inner/base")),
        ];
        let calls = Cell::new(0);
        let swapped = Cell::new(false);
        let confined = Cell::new(None);
        let result = workspace_with_hooks(
            &a.join("inner/base"),
            &root,
            &mut |_, _, observed| {
                Ok(if hostile.contains(&(observed.dev, observed.ino)) {
                    foreign
                } else {
                    observed.uid
                })
            },
            &mut |path| {
                let n = calls.get();
                calls.set(n + 1);
                if n != step {
                    return;
                }
                fs::rename(&a, root.join("A-old")).unwrap();
                fs::rename(&replacement, &a).unwrap();
                if let Some(name) = path
                    .file_name()
                    .filter(|n| n.to_string_lossy().starts_with("run-"))
                {
                    symlink(&outside, a.join("inner/base").join(name)).unwrap();
                }
                swapped.set(true);
            },
            |_, _, home| {
                let base = home.parent().unwrap().parent().unwrap();
                confined.set(Some(id(base) == genuine));
                Ok(())
            },
        );
        if !swapped.get() {
            // Past the last step: the unswapped run succeeds.
            assert!(result.is_ok(), "{result:?}");
            assert!(step > 3, "the walk took only {step} step(s)");
            break;
        }
        match &result {
            Ok(()) => assert_eq!(
                confined.get(),
                Some(true),
                "step {step}: the run used a tree that was not checked"
            ),
            Err(e) => assert_eq!(
                confined.get(),
                None,
                "step {step}: refused ({e}) only after the run started"
            ),
        }
        assert_eq!(
            fs::read_to_string(outside.join("home/sentinel")).unwrap(),
            "must survive",
            "step {step}: cleanup followed the swapped tree"
        );
        let genuine_now = [root.join("A-old/inner/base"), a.join("inner/base")]
            .into_iter()
            .find(|p| p.exists() && id(p) == genuine)
            .expect("the genuine base vanished");
        assert!(
            run_dirs_in(&genuine_now).is_empty(),
            "step {step}: a run directory was left in the genuine base"
        );
    }
}

/// Scenario: The run leaves symlinks to an outside directory inside its `site/` and `home/`; cleanup unlinks them without entering them, so the outside `home/sentinel` survives and the run directory is gone.
#[cfg(unix)]
#[test]
fn workspace_cleanup_never_follows_a_symlink_inside_the_run_directory() {
    use std::os::unix::fs::symlink;
    let tmp = private_tempdir();
    let root = tmp.path().canonicalize().unwrap();
    let outside = root.join("outside");
    fs::create_dir_all(outside.join("home")).unwrap();
    fs::write(outside.join("home/sentinel"), "must survive").unwrap();
    let run_dir = RefCell::new(None);
    with_workspace(
        &root.join("base"),
        &root.join("checkout"),
        &root.join("out"),
        false,
        || Ok("stand-in".into()),
        fake_seed,
        |_, site, home| {
            symlink(&outside, site.join("escape")).unwrap();
            symlink(&outside, home.join("escape")).unwrap();
            symlink(outside.join("home"), home.join("nested")).unwrap();
            *run_dir.borrow_mut() = Some(home.parent().unwrap().to_path_buf());
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(outside.join("home/sentinel")).unwrap(),
        "must survive"
    );
    assert!(!run_dir.into_inner().unwrap().exists());
}

/// Scenario: SIGINT arrives while the reports are being written (an injected writer sets the cancellation flag after writing); the run still ends in a cancellation error naming the partial reports, while the same passing run without the flag succeeds.
#[test]
fn cancellation_during_report_writing_fails_the_run() {
    let tmp = private_tempdir();
    let (q, run) = passing_question_and_run();
    let result = record_run(&q, &run, tmp.path(), tmp.path(), |_, _| Ok(()));
    let report = Report::new(
        RunInfo {
            started: "fixture".into(),
            model: "stand-in".into(),
            commit: "fixture".into(),
            docs_dirty: false,
        },
        vec![result],
        &[q.page],
        vec![],
        0,
    );
    for signal in [false, true] {
        let flag = AtomicBool::new(false);
        let out = tmp.path().join(format!("out-{signal}"));
        let outcome = conclude_with(
            &report,
            &out,
            None,
            || flag.load(Ordering::SeqCst),
            1,
            |report, out| {
                let written = write_reports(report, out);
                flag.store(signal, Ordering::SeqCst);
                written
            },
        );
        assert!(out.join("results.json").exists());
        if signal {
            let err = outcome.unwrap_err();
            assert!(
                err.contains("cancelled") && err.contains("partial reports in"),
                "{err}"
            );
        } else {
            assert!(outcome.is_ok(), "{outcome:?}");
        }
    }
}

/// Scenario: During the run the same user renames the run directory aside and puts a real directory holding a sentinel at its name; cleanup compares the directory at that name with the held run descriptor, removes nothing there, and reports the leftover, so the substitute and its sentinel survive.
#[cfg(unix)]
#[test]
fn workspace_cleanup_leaves_a_directory_swapped_in_at_the_run_name() {
    let tmp = private_tempdir();
    let root = tmp.path().canonicalize().unwrap();
    let base = root.join("base");
    let run_dir = RefCell::new(None);
    let result = with_workspace(
        &base,
        &root.join("checkout"),
        &root.join("out"),
        false,
        || Ok("stand-in".into()),
        fake_seed,
        |_, _, home| {
            let run = home.parent().unwrap().to_path_buf();
            fs::rename(&run, base.join("saved-run")).unwrap();
            fs::create_dir(&run).unwrap();
            fs::write(run.join("sentinel"), "must survive").unwrap();
            *run_dir.borrow_mut() = Some(run);
            Ok(())
        },
    );
    let run = run_dir.into_inner().unwrap();
    let e = result.unwrap_err();
    assert!(
        e.contains(&format!("cannot remove {}", run.display()))
            && e.contains("no longer this run's own"),
        "{e}"
    );
    assert_eq!(
        fs::read_to_string(run.join("sentinel")).unwrap(),
        "must survive"
    );
    assert!(
        !base.join("saved-run/home").exists(),
        "the credential HOME, removed through the held run descriptor, survived"
    );
}

/// Scenario: The run leaves a tree nested one directory deeper than the cleanup limit inside its run directory; cleanup returns an error naming the run directory instead of recursing without bound, the credential HOME is still removed, and a file in the base outside the run survives.
#[cfg(unix)]
#[test]
fn workspace_cleanup_refuses_a_tree_deeper_than_the_limit_and_touches_nothing_outside() {
    let tmp = private_tempdir();
    let root = tmp.path().canonicalize().unwrap();
    let base = root.join("base");
    private_dir(&base);
    fs::write(base.join("outside"), "must survive").unwrap();
    let run_dir = RefCell::new(None);
    let result = with_workspace(
        &base,
        &root.join("checkout"),
        &root.join("out"),
        false,
        || Ok("stand-in".into()),
        fake_seed,
        |_, site, home| {
            let mut deepest = site.to_path_buf();
            // `site` is one level below the run directory being removed.
            for _ in 0..workdir::MAX_REMOVE_DEPTH {
                deepest.push("d");
            }
            fs::create_dir_all(&deepest).unwrap();
            *run_dir.borrow_mut() = Some(home.parent().unwrap().to_path_buf());
            Ok(())
        },
    );
    let run = run_dir.into_inner().unwrap();
    let e = result.unwrap_err();
    assert!(
        e.contains(&format!("cannot remove {}", run.display())) && e.contains("nested more than"),
        "{e}"
    );
    assert!(!run.join("home").exists(), "the credential HOME survived");
    assert!(run.join("site").is_dir(), "the over-deep tree was entered");
    assert_eq!(
        fs::read_to_string(base.join("outside")).unwrap(),
        "must survive"
    );
}

/// The fake, non-secret login the HOME-limit regressions write.
#[cfg(unix)]
const FAKE_LOGIN: &str = "FAKE-NOT-A-CREDENTIAL";

/// Over-deep trees the HOME-limit seed creates on each side of the login.
#[cfg(unix)]
const OVER_DEEP_TREES_PER_SIDE: usize = 16;

/// Create `home/<name>/d/d/...`, its last `d` `MAX_REMOVE_DEPTH + 1` levels
/// below `home` (the top of its own removal), so cleanup refuses it.
#[cfg(unix)]
fn over_deep_tree(home: &Path, name: &str) {
    let mut deepest = home.join(name);
    for _ in 0..workdir::MAX_REMOVE_DEPTH {
        deepest.push("d");
    }
    fs::create_dir_all(&deepest).unwrap();
}

/// Run a workspace whose seed builds, in HOME, trees nested one directory
/// past the cleanup limit, some created before and some after the login copy
/// (written through the real [`agent::write_login`], holding
/// [`FAKE_LOGIN`]); return the run directory and the result. The listing
/// order is the filesystem's: in creation order or its reverse a refused tree
/// comes before `.claude`, and in a hashed order one very likely does. The
/// callers' assertions hold in either order, but a listing that returns
/// `.claude` first lets the general removal delete the login, so they do not
/// prove the scrub on their own: the `..._when_the_home_removal_fails` tests
/// do, in any order.
#[cfg(unix)]
fn workspace_with_an_over_deep_home(root: &Path, keep_work: bool) -> (PathBuf, Result<(), String>) {
    let base = root.join("base");
    let run_dir = RefCell::new(None);
    let result = with_workspace(
        &base,
        &root.join("checkout"),
        &root.join("out"),
        keep_work,
        || Ok("stand-in".into()),
        |home| {
            for n in 0..OVER_DEEP_TREES_PER_SIDE {
                over_deep_tree(home, &format!("a{n:02}"));
            }
            agent::write_login(home, &json!({ "fake": FAKE_LOGIN }))?;
            for n in 0..OVER_DEEP_TREES_PER_SIDE {
                over_deep_tree(home, &format!("z{n:02}"));
            }
            Ok(())
        },
        |_, _, home| {
            let login = home.join(".claude/.credentials.json");
            assert!(fs::read_to_string(&login).unwrap().contains(FAKE_LOGIN));
            *run_dir.borrow_mut() = Some(home.parent().unwrap().to_path_buf());
            Ok(())
        },
    );
    (
        run_dir.into_inner().expect("run callback never started"),
        result,
    )
}

/// Scenario: With `--keep-work`, HOME holds trees nested past the cleanup limit, created before and after `.claude`; whichever the directory listing returns first, cleanup reports the HOME it could not remove and the fake login copy is gone.
#[cfg(unix)]
#[test]
fn kept_workspace_removes_the_login_copy_past_an_over_deep_home_tree() {
    let tmp = private_tempdir();
    let root = tmp.path().canonicalize().unwrap();
    let (run, result) = workspace_with_an_over_deep_home(&root, true);
    let e = result.unwrap_err();
    assert!(
        e.contains("cannot remove the credential HOME") && e.contains("nested more than"),
        "{e}"
    );
    assert!(!e.contains("cannot remove the credential copy"), "{e}");
    let login = run.join("home/.claude/.credentials.json");
    assert!(
        login.symlink_metadata().is_err(),
        "the login copy survived a HOME traversal stopped by the depth limit"
    );
    assert!(
        run.join("home").is_dir(),
        "HOME, holding trees cleanup refuses, is gone"
    );
}

/// Scenario: Without `--keep-work`, HOME holds trees nested past the cleanup limit, created before and after `.claude`; whichever the directory listing returns first, cleanup reports what it could not remove and the fake login copy is gone.
#[cfg(unix)]
#[test]
fn workspace_removes_the_login_copy_past_an_over_deep_home_tree() {
    let tmp = private_tempdir();
    let root = tmp.path().canonicalize().unwrap();
    let (run, result) = workspace_with_an_over_deep_home(&root, false);
    let e = result.unwrap_err();
    assert!(
        e.contains("cannot remove the credential HOME")
            && e.contains(&format!("cannot remove {}", run.display()))
            && e.contains("nested more than"),
        "{e}"
    );
    assert!(!e.contains("cannot remove the credential copy"), "{e}");
    let login = run.join("home/.claude/.credentials.json");
    assert!(
        login.symlink_metadata().is_err(),
        "the login copy survived a HOME traversal stopped by the depth limit"
    );
}

/// Sets [`FAIL_GENERAL_REMOVAL`] for this thread while it lives.
#[cfg(unix)]
struct GeneralRemovalFails;

#[cfg(unix)]
impl GeneralRemovalFails {
    fn start() -> Self {
        FAIL_GENERAL_REMOVAL.with(|f| f.set(true));
        GeneralRemovalFails
    }
}

#[cfg(unix)]
impl Drop for GeneralRemovalFails {
    fn drop(&mut self) {
        FAIL_GENERAL_REMOVAL.with(|f| f.set(false));
    }
}

/// Run a workspace that seeds the fake login through the real
/// [`agent::write_login`] while every general removal fails before touching
/// any entry, so only the login scrub can remove the copy; return the run
/// directory and the result.
#[cfg(unix)]
fn workspace_whose_general_removal_fails(
    root: &Path,
    keep_work: bool,
) -> (PathBuf, Result<(), String>) {
    let run_dir = RefCell::new(None);
    let fault = GeneralRemovalFails::start();
    let result = with_workspace(
        &root.join("base"),
        &root.join("checkout"),
        &root.join("out"),
        keep_work,
        || Ok("stand-in".into()),
        |home| agent::write_login(home, &json!({ "fake": FAKE_LOGIN })),
        |_, _, home| {
            let login = home.join(".claude/.credentials.json");
            assert!(fs::read_to_string(&login).unwrap().contains(FAKE_LOGIN));
            *run_dir.borrow_mut() = Some(home.parent().unwrap().to_path_buf());
            Ok(())
        },
    );
    drop(fault);
    (
        run_dir.into_inner().expect("run callback never started"),
        result,
    )
}

/// Scenario: With `--keep-work`, the general HOME removal is made to fail before it touches any entry; cleanup reports that HOME could not be removed, and the fake login copy is gone anyway because the login scrub removed it.
#[cfg(unix)]
#[test]
fn kept_workspace_removes_the_login_copy_when_the_home_removal_fails() {
    let tmp = private_tempdir();
    let root = tmp.path().canonicalize().unwrap();
    let (run, result) = workspace_whose_general_removal_fails(&root, true);
    let e = result.unwrap_err();
    assert!(
        e.contains("cannot remove the credential HOME") && e.contains(INJECTED_REMOVAL_FAILURE),
        "{e}"
    );
    assert!(!e.contains("cannot remove the credential copy"), "{e}");
    assert!(
        run.join("home/.claude").is_dir(),
        "the general removal ran after all"
    );
    assert!(
        run.join("home/.claude/.credentials.json")
            .symlink_metadata()
            .is_err(),
        "the login copy survived a HOME removal that failed before touching anything"
    );
}

/// Scenario: Without `--keep-work`, the general HOME and run-directory removals are made to fail before they touch any entry; cleanup reports both, and the fake login copy is gone anyway because the login scrub removed it.
#[cfg(unix)]
#[test]
fn workspace_removes_the_login_copy_when_the_home_removal_fails() {
    let tmp = private_tempdir();
    let root = tmp.path().canonicalize().unwrap();
    let (run, result) = workspace_whose_general_removal_fails(&root, false);
    let e = result.unwrap_err();
    assert!(
        e.contains("cannot remove the credential HOME")
            && e.contains(&format!(
                "cannot remove {}: {INJECTED_REMOVAL_FAILURE}",
                run.display()
            )),
        "{e}"
    );
    assert!(!e.contains("cannot remove the credential copy"), "{e}");
    assert!(
        run.join("home/.claude").is_dir(),
        "the general removal ran after all"
    );
    assert!(
        run.join("home/.claude/.credentials.json")
            .symlink_metadata()
            .is_err(),
        "the login copy survived removals that failed before touching anything"
    );
}

/// Scenario: The run replaces HOME's `.claude` with a symlink to an outside directory holding a `.credentials.json`; the login scrub does not follow it, so the outside file survives, the scrub's failure is reported, and the general removal still removes HOME.
#[cfg(unix)]
#[test]
fn login_scrub_never_follows_a_symlinked_login_directory() {
    use std::os::unix::fs::symlink;
    let tmp = private_tempdir();
    let root = tmp.path().canonicalize().unwrap();
    let outside = root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join(".credentials.json"), "must survive").unwrap();
    let run_dir = RefCell::new(None);
    let result = with_workspace(
        &root.join("base"),
        &root.join("checkout"),
        &root.join("out"),
        true,
        || Ok("stand-in".into()),
        fake_seed,
        |_, _, home| {
            symlink(&outside, home.join(".claude")).unwrap();
            *run_dir.borrow_mut() = Some(home.parent().unwrap().to_path_buf());
            Ok(())
        },
    );
    let e = result.unwrap_err();
    assert!(e.contains("cannot remove the credential copy"), "{e}");
    assert!(!e.contains("cannot remove the credential HOME"), "{e}");
    assert_eq!(
        fs::read_to_string(outside.join(".credentials.json")).unwrap(),
        "must survive"
    );
    assert!(!run_dir.into_inner().unwrap().join("home").exists());
}

/// Add an ACL entry with macOS `chmod +a`.
#[cfg(target_os = "macos")]
fn add_ace(path: &Path, ace: &str) {
    let status = std::process::Command::new("/bin/chmod")
        .arg("+a")
        .arg(ace)
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success(), "chmod +a {ace:?} {}", path.display());
}

/// Run a workspace on `base` with a stand-in CLI and return whether the seed ran.
#[cfg(target_os = "macos")]
fn workspace_seeds(base: &Path, root: &Path) -> (bool, Result<(), String>) {
    let seeded = Cell::new(false);
    let result = with_workspace(
        base,
        &root.join("checkout"),
        &root.join("out"),
        false,
        || Ok("stand-in".into()),
        |home| {
            seeded.set(true);
            fake_seed(home)
        },
        |_, _, _| Ok(()),
    );
    (seeded.get(), result)
}

/// Scenario: On macOS, a mode-0700 work base carrying an ACL entry that allows everyone to add and delete entries is refused with the `chmod -N` remedy before a credential is copied; the same holds for an allow entry on a directory above the base.
#[cfg(target_os = "macos")]
#[test]
fn workspace_refuses_an_acl_allow_entry_before_seeding() {
    let tmp = private_tempdir();
    let root = tmp.path().canonicalize().unwrap();
    let base = root.join("base");
    private_dir(&base);
    add_ace(
        &base,
        "everyone allow add_file,add_subdirectory,delete_child,search",
    );
    let (seeded, result) = workspace_seeds(&base, &root);
    assert!(!seeded, "credentials seeded into a base with an allow ACE");
    let e = result.unwrap_err();
    assert!(
        e.contains("access-control list that grants rights beyond its mode bits")
            && e.contains(&format!("chmod -N {}", base.display())),
        "{e}"
    );

    let above = root.join("above");
    private_dir(&above);
    add_ace(&above, "everyone allow delete_child");
    let (seeded, result) = workspace_seeds(&above.join("base"), &root);
    assert!(
        !seeded,
        "credentials seeded under an ancestor with an allow ACE"
    );
    assert!(
        result
            .unwrap_err()
            .contains(&format!("chmod -N {}", above.display()))
    );
}

/// Scenario: On macOS, a work base carrying only a deny entry (`everyone deny delete`, as macOS home folders do) is accepted, the credential is seeded and the run directory is cleaned up.
#[cfg(target_os = "macos")]
#[test]
fn workspace_accepts_a_deny_only_acl() {
    let tmp = private_tempdir();
    let root = tmp.path().canonicalize().unwrap();
    let base = root.join("base");
    private_dir(&base);
    add_ace(&base, "everyone deny delete");
    let (seeded, result) = workspace_seeds(&base, &root);
    result.unwrap();
    assert!(seeded);
    assert!(run_dirs_in(&base).is_empty());
}

/// Scenario: On macOS, the login is written into a `home/` whose ACL carries an inheritable allow entry, so the `.claude/` directory and the credential file inherit it; the login writer refuses before writing the login and leaves no credential file behind.
#[cfg(target_os = "macos")]
#[test]
fn credential_copy_with_an_inherited_allow_entry_is_refused_and_removed() {
    let tmp = private_tempdir();
    let home = tmp.path().canonicalize().unwrap().join("home");
    private_dir(&home);
    add_ace(
        &home,
        "everyone allow read,search,file_inherit,directory_inherit",
    );
    let e = agent::write_login(&home, &json!({"claudeAiOauth": {}})).unwrap_err();
    assert!(
        e.contains("access-control list that grants rights beyond its mode bits"),
        "{e}"
    );
    assert!(!home.join(".claude/.credentials.json").exists());
}
