//! Fast command-detection coverage for wrapper-strategy launch forms.

use dot_agent_deck::event::{AgentType, AgentType::Codex};
// PRD #42 M8: the `#[spec]` tests below are Unix-gated (they drive the socket
// harness), so the macro import is too — otherwise it is unused on Windows.
#[cfg(unix)]
use spec::spec;

dot_agent_deck_test_harness::link!();

/// Budget for a PATH recorder shim to append its launch line. The shims are one
/// `printf` away from `exec cat`, so the happy path lands in milliseconds — this
/// whole file passes in well under a second — and this ceiling is only ever paid
/// when something is genuinely broken. Deliberately far above any plausible
/// scheduling delay on a loaded CI runner executing a debug binary, so a timeout
/// here means "nothing was ever recorded", never "the runner was slow".
#[cfg(unix)]
const RECORD_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Serializes the launch-shape tests below and points the wrapper rewrite at a
/// per-test recorder for as long as the guard lives.
///
/// [`wrap::DOT_AGENT_DECK_WRAP_BIN`](dot_agent_deck::wrap::DOT_AGENT_DECK_WRAP_BIN)
/// is read from the *spawning* process's environment, so every test here mutates
/// one process-global. `cargo nextest run` gives each test its own process and
/// they cannot collide — but CI's Linux `build` job runs plain `cargo test`,
/// where all tests in this binary are THREADS OF ONE PROCESS. Unserialized, a
/// test's spawn then names a *sibling* test's recorder, whose shim appends to an
/// env var that is unset in this child; the write goes nowhere and the recorder
/// file stays empty forever. That is precisely how `codex/spawn/005` and
/// `codex/spawn/006` failed on CI while passing locally under nextest (PRD
/// #225). Holding the lock across the whole set-env → spawn → observe window
/// makes the override honest under both runners. It excludes sibling tests, and
/// only sibling tests: it does not make the `set_var` calls sound on its own
/// (issue #1516), which is what the SAFETY comments below are about.
#[cfg(unix)]
static WRAP_BIN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(unix)]
struct WrapBinOverride {
    _exclusive: std::sync::MutexGuard<'static, ()>,
}

#[cfg(unix)]
impl WrapBinOverride {
    fn pointing_at(recorder: &std::path::Path) -> Self {
        // A test that panics while holding the lock poisons it; recover the
        // guard rather than cascading one real failure into three confusing
        // ones.
        let exclusive = WRAP_BIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Issue #668: every spawning test in this file goes through this
        // constructor, so this is the file's single arming point for the
        // wrapped-child lifetime bound.
        common::init_test_env();
        common::env_write::assert_no_tokio_runtime("WrapBinOverride::pointing_at");
        // SAFETY: a stated residual, not a proof (issue #1516). Every caller
        // takes this guard before it builds a runtime or spawns an agent, which
        // the assertion above checks for the runtime half. The threads that can
        // exist: this test's own, libtest's runner thread waiting for it, and
        // the harness's `load-context` heartbeat once a harness temp dir exists,
        // which sleeps and reads `/proc`, never the environment. The guard
        // above keeps the sibling tests of this binary out under plain
        // `cargo test`.
        unsafe {
            std::env::set_var(dot_agent_deck::wrap::DOT_AGENT_DECK_WRAP_BIN, recorder);
        }
        Self {
            _exclusive: exclusive,
        }
    }
}

#[cfg(unix)]
impl Drop for WrapBinOverride {
    fn drop(&mut self) {
        // Leave no override pointing at a deleted fixture.
        if !std::thread::panicking() {
            common::env_write::assert_no_tokio_runtime("WrapBinOverride::drop");
        }
        // SAFETY: as in `pointing_at`, and the exclusion guard is still held.
        // The guard is declared before any runtime in its test, so the runtime
        // has already dropped and joined its threads. What can still be running
        // besides the threads named there is the detached PTY reader of an
        // agent whose PTY has not reached EOF (`agent_pty::pump_reader`), which
        // reads its PTY and updates the registry, and reads no environment
        // variable.
        unsafe {
            std::env::remove_var(dot_agent_deck::wrap::DOT_AGENT_DECK_WRAP_BIN);
        }
    }
}

/// Bounded wait for `record` to hold `want` complete launch lines, panicking
/// with what the file actually holds when it does not.
///
/// The point is that the wait FAILS rather than falls through: asserting on a
/// value that a timed-out wait produced reports the *symptom* of the timeout
/// (`observed ""`) instead of the timeout itself, which is what made the CI
/// failure above look like a wrap-strategy regression. This keeps the two
/// diagnoses distinguishable — "no line was ever recorded" is this panic, "the
/// wrong line was recorded" is the caller's `assert_eq!`.
#[cfg(unix)]
fn expect_launch_lines(record: &std::path::Path, want: usize) {
    common::wait_for_file_lines(record, want, RECORD_WAIT).unwrap_or_else(|state| {
        panic!(
            "recorder never captured {want} complete launch line(s) within {RECORD_WAIT:?}: {state}"
        )
    });
}

/// Scenario: Infer Codex from common shell command forms rather than only when
/// `codex` is the first whitespace token. Environment and sudo options that
/// consume arguments, quoted paths, and nested command-mode shells must resolve
/// correctly, while an unrelated shell option must not consume its argument as a script.
#[test]
fn codex_detection_matrix_handles_common_launchers() {
    for command in [
        "env FOO=1 codex",
        "sudo codex",
        "\"/opt/OpenAI Codex/codex\" --model mini",
        "sh -c 'codex'",
        "bash -lc \"codex --model mini\"",
        "sh -c \"sh -c 'codex'\"",
        "sudo -u root codex",
        "env -u FOO codex",
    ] {
        assert_eq!(
            AgentType::from_command(Some(command)),
            Some(Codex),
            "common launch form must resolve to Codex so the wrapper strategy is applied: {command:?}"
        );
    }

    assert_eq!(
        AgentType::from_command(Some("bash --rcfile codex")),
        None,
        "--rcfile consumes a startup file; it is not a shell command-mode flag"
    );
}

#[cfg(unix)]
fn write_executable(path: &std::path::Path, contents: &str) {
    use std::os::unix::fs::PermissionsExt;

    std::fs::write(path, contents).expect("write respawn recorder");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .expect("chmod respawn recorder");
}

/// Scenario: Respawn one pane first with an already-prefixed synthetic Codex command and then with bare Codex through the real wrapper. Each replacement must receive the embedded pair exactly once, preserving the existing-prefix control across respawn.
#[spec("codex/spawn/005")]
#[test]
#[cfg(unix)]
fn spawn_005_respawn_wraps_codex() {
    use dot_agent_deck::agent_pty::{AgentPtyRegistry, DOT_AGENT_DECK_PANE_ID, SpawnOptions};
    use std::sync::Arc;

    let fixture = common::harness_tempdir().expect("respawn recorder fixture");
    let bin_dir = fixture.path().join("bin");
    let record = fixture.path().join("respawn.log");
    std::fs::create_dir(&bin_dir).expect("create respawn bin dir");
    write_executable(
        &bin_dir.join("dot-agent-deck"),
        "#!/bin/sh\nprintf 'WRAPPED %s\\n' \"$*\" >> \"$CODEX_RESPAWN_RECORD\"\nexec \"$EMBEDDED_DECK_BIN\" \"$@\"\n",
    );
    write_executable(
        &bin_dir.join("codex"),
        include_str!("fixtures/codex-embedded.py"),
    );
    // The fixture directory comes first, so its `codex` and `dot-agent-deck`
    // shadow any real ones; the rest is the parent's PATH, not a bare
    // `/usr/bin:/bin`. On macOS `/usr/bin/python3` is an xcrun stub, and in a
    // devbox shell `DEVELOPER_DIR` names a nix Apple SDK with no python3, so the
    // stub finds an interpreter only through PATH: with the bare system dirs the
    // fixture never starts ("tool 'python3' not found").
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into())
    );
    // Point the wrapper rewrite at the recorder. The rewrite names the
    // co-located build by absolute path (so the suite tests what it just
    // compiled rather than whatever is installed on $PATH), which means a fake
    // `dot-agent-deck` on the child's PATH is no longer what runs — this
    // override is the seam for observing it. Taken before the runtime is built
    // (not inside the async block) so the guard is never held across an await.
    let _wrap_bin = WrapBinOverride::pointing_at(&bin_dir.join("dot-agent-deck"));

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build respawn runtime");
    runtime.block_on(async {
        let registry = Arc::new(AgentPtyRegistry::new());
        registry
            .spawn_agent(SpawnOptions {
                command: Some("cat"),
                env: vec![
                    (DOT_AGENT_DECK_PANE_ID.into(), "respawn-pane".into()),
                    ("PATH".into(), path),
                    ("HOME".into(), fixture.path().to_string_lossy().into_owned()),
                    (
                        "CODEX_HOME".into(),
                        fixture
                            .path()
                            .join("codex-home")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    (
                        "CODEX_ARGS_RECORD".into(),
                        fixture
                            .path()
                            .join("args.jsonl")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    (
                        "EMBEDDED_DECK_BIN".into(),
                        env!("CARGO_BIN_EXE_dot-agent-deck").into(),
                    ),
                    ("OTEL_SDK_DISABLED".into(), "true".into()),
                    (
                        "DOT_AGENT_DECK_SOCKET".into(),
                        fixture
                            .path()
                            .join("unbound.sock")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    (
                        "CODEX_RESPAWN_RECORD".into(),
                        record.to_string_lossy().into_owned(),
                    ),
                ],
                ..SpawnOptions::default()
            })
            .expect("spawn initial pane process");
        let mut failures = Vec::new();
        for (index, command) in ["codex -c 'shell_environment_policy.set={}'", "codex"]
            .iter()
            .enumerate()
        {
            registry
                .respawn_agent_for_pane("respawn-pane", command)
                .await
                .expect("respawn pane as Codex");
            expect_launch_lines(&record, index + 1);
            common::wait_for_file_lines(&fixture.path().join("args.jsonl"), index + 1, RECORD_WAIT)
                .expect("respawned synthetic child starts");
            let launched = std::fs::read_to_string(&record).unwrap();
            assert_eq!(
                launched.lines().nth(index).unwrap(),
                format!(
                    "WRAPPED wrap --agent codex -- {}",
                    command.replace('\'', "")
                ),
                "wrapper once per respawn"
            );
            let recorded = std::fs::read_to_string(fixture.path().join("args.jsonl")).unwrap();
            let args: Vec<String> =
                serde_json::from_str(recorded.lines().nth(index).unwrap()).unwrap();
            if args != ["-c", "shell_environment_policy.set={}"] {
                failures.push(format!(
                    "respawn {command}: missing prepended embedded pair; argv={args:?}"
                ));
            } else {
                eprintln!("PASS respawn existing-prefix control: {command}");
            }
        }
        registry.shutdown_all();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    });
}

/// Scenario: Spawn a pane with an explicit Codex identity but a non-Codex
/// launcher basename, while PATH recorder shims capture the executed argv. The
/// command must still pass through the Codex wrapper and the live registry must
/// retain the same explicit Codex identity.
#[spec("codex/spawn/006")]
#[test]
#[cfg(unix)]
fn spawn_006_explicit_codex_identity_wraps_noninferable_launcher() {
    use dot_agent_deck::agent_pty::{AgentPtyRegistry, SpawnOptions};
    use std::sync::Arc;

    let fixture = common::harness_tempdir().expect("explicit Codex identity fixture");
    let bin_dir = fixture.path().join("bin");
    let record = fixture.path().join("spawn.log");
    std::fs::create_dir(&bin_dir).expect("create explicit identity bin dir");
    write_executable(
        &bin_dir.join("dot-agent-deck"),
        "#!/bin/sh\nprintf 'WRAPPED %s\\n' \"$*\" >> \"$CODEX_SPAWN_RECORD\"\nexec cat\n",
    );
    write_executable(
        &bin_dir.join("devbox"),
        "#!/bin/sh\nprintf 'BARE %s\\n' \"$*\" >> \"$CODEX_SPAWN_RECORD\"\nexec cat\n",
    );
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").expect("test runner PATH")
    );
    // Point the wrapper rewrite at the recorder. The rewrite names the
    // co-located build by absolute path (so the suite tests what it just
    // compiled rather than whatever is installed on $PATH), which means a
    // fake `dot-agent-deck` on the child's PATH is no longer what runs —
    // this override is the seam for observing it.
    let _wrap_bin = WrapBinOverride::pointing_at(&bin_dir.join("dot-agent-deck"));
    let registry = Arc::new(AgentPtyRegistry::new());
    registry
        .spawn_agent(SpawnOptions {
            command: Some("devbox run codex-big"),
            env: vec![
                ("PATH".into(), path),
                (
                    "CODEX_SPAWN_RECORD".into(),
                    record.to_string_lossy().into_owned(),
                ),
            ],
            agent_type: Some(AgentType::Codex),
            ..SpawnOptions::default()
        })
        .expect("spawn explicitly identified Codex launcher");

    // Wait for a COMPLETE recorded line, not merely for the file to exist: the
    // shim appends with `>>`, and the shell creates the file before `printf`
    // writes into it, so an existence-only wait can read an empty string
    // (PRD #225 — same defect as `orchestration/delegate/009`).
    expect_launch_lines(&record, 1);
    let launched = std::fs::read_to_string(&record).expect("read spawn recorder");
    let recorded_type = registry
        .agent_records()
        .first()
        .and_then(|entry| entry.agent_type.clone());
    registry.shutdown_all();

    assert_eq!(
        (launched.trim(), recorded_type),
        (
            "WRAPPED wrap --agent codex -- devbox run codex-big",
            Some(AgentType::Codex),
        ),
        "explicit Codex identity must drive both launch wrapping and pane metadata"
    );
}

/// Scenario: Spawn three explicitly-Codex panes through the real `dot-agent-deck
/// wrap` — one whose command starts with an environment assignment, one that
/// starts with a `( … ); exec` shell compound, and a plain launcher as the
/// control — with a shim recording the wrapper's exact argv and a stand-in agent
/// recording that it started. All three agents must start under the wrapper; the
/// first two must reach it as the user's shell running their command verbatim,
/// while the plain one keeps its direct `-- <program> <args>` shape.
#[spec("codex/spawn/014")]
#[test]
#[cfg(unix)]
fn spawn_014_assignment_and_compound_commands_start_under_the_wrapper() {
    use dot_agent_deck::agent_pty::{AgentPtyRegistry, SpawnOptions};
    use std::sync::Arc;

    let fixture = common::harness_tempdir().expect("shell-syntax launch fixture");
    let bin_dir = fixture.path().join("bin");
    std::fs::create_dir(&bin_dir).expect("create shell-syntax bin dir");
    // Records the argv the spawn seam hands the wrapper, one `[arg]` per
    // argument so word boundaries survive, then runs the REAL wrapper: what is
    // asserted is that the agent actually starts under it, not just its argv.
    write_executable(
        &bin_dir.join("dot-agent-deck"),
        "#!/bin/sh\n{ printf 'WRAPPED'; for a in \"$@\"; do printf ' [%s]' \"$a\"; done; printf '\\n'; } >> \"$WRAP_RECORD\"\nexec \"$REAL_DECK\" \"$@\"\n",
    );
    // Not named `codex`, so a wrapper without a pane installs no Codex hooks.
    let standin = bin_dir.join("codex-standin");
    write_executable(
        &standin,
        "#!/bin/sh\nprintf 'AGENT probe=%s args=%s\\n' \"${CODEX_WRAPPER_PROBE:-unset}\" \"$*\" >> \"$AGENT_RECORD\"\nexec cat\n",
    );
    let standin = standin.to_str().expect("fixture path is UTF-8").to_string();
    let _wrap_bin = WrapBinOverride::pointing_at(&bin_dir.join("dot-agent-deck"));

    let marker = fixture.path().join("compound-ran");
    let cases = [
        (
            "assignment",
            format!("CODEX_WRAPPER_PROBE=1 '{standin}'"),
            "AGENT probe=1 args=",
        ),
        (
            "compound",
            format!(
                "(umask 077; : > '{}'); exec '{standin}'",
                marker.to_str().expect("fixture path is UTF-8")
            ),
            "AGENT probe=unset args=",
        ),
        (
            "plain control",
            format!("{standin} --flag"),
            "AGENT probe=unset args=--flag",
        ),
    ];

    let registry = Arc::new(AgentPtyRegistry::new());
    let mut observed = Vec::new();
    for (name, command, want_agent) in &cases {
        let wrap_record = fixture
            .path()
            .join(format!("{}-wrap.log", name.replace(' ', "-")));
        let agent_record = fixture
            .path()
            .join(format!("{}-agent.log", name.replace(' ', "-")));
        std::fs::write(&wrap_record, "").expect("initialize wrap record");
        std::fs::write(&agent_record, "").expect("initialize agent record");
        registry
            .spawn_agent(SpawnOptions {
                command: Some(command),
                env: vec![
                    // Pins the shell the seam runs a command line under, so the
                    // recorded argv is the same on every host.
                    ("SHELL".into(), "/bin/sh".into()),
                    ("HOME".into(), fixture.path().to_string_lossy().into_owned()),
                    (
                        "CODEX_HOME".into(),
                        fixture
                            .path()
                            .join("codex-home")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    (
                        "REAL_DECK".into(),
                        env!("CARGO_BIN_EXE_dot-agent-deck").into(),
                    ),
                    (
                        "WRAP_RECORD".into(),
                        wrap_record.to_string_lossy().into_owned(),
                    ),
                    (
                        "AGENT_RECORD".into(),
                        agent_record.to_string_lossy().into_owned(),
                    ),
                ],
                agent_type: Some(AgentType::Codex),
                ..SpawnOptions::default()
            })
            .unwrap_or_else(|e| panic!("spawn the {name} case: {e}"));
        let started = common::wait_for_file_lines(&agent_record, 1, RECORD_WAIT);
        let wrapped = std::fs::read_to_string(&wrap_record).unwrap_or_default();
        let agent = std::fs::read_to_string(&agent_record).unwrap_or_default();
        observed.push((name, command.clone(), started, wrapped, agent, *want_agent));
    }
    registry.shutdown_all();

    let report = observed
        .iter()
        .map(|(name, command, started, wrapped, agent, _)| {
            format!(
                "{name}: command={command:?}\n  wrapper argv: {:?}\n  agent: {:?} ({})",
                wrapped.trim_end(),
                agent.trim_end(),
                match started {
                    Ok(()) => "started".to_string(),
                    Err(state) => format!("NEVER STARTED: {state}"),
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let shell_line =
        |command: &str| format!("WRAPPED [wrap] [--agent] [codex] [--] [/bin/sh] [-c] [{command}]");
    let expected_wrapper = [
        shell_line(&cases[0].1),
        shell_line(&cases[1].1),
        format!("WRAPPED [wrap] [--agent] [codex] [--] [{standin}] [--flag]"),
    ];
    for ((name, _, started, wrapped, agent, want_agent), want_wrapper) in
        observed.iter().zip(&expected_wrapper)
    {
        assert!(
            started.is_ok()
                && agent.trim_end() == *want_agent
                && wrapped.trim_end() == want_wrapper,
            "the {name} case must start its agent under the wrapper, reached as {want_wrapper:?}\n{report}"
        );
    }
    assert!(
        marker.exists(),
        "the compound's own `( … )` must have run before its `exec`\n{report}"
    );
}

/// Scenario: Spawn a pane from the non-inferable `devbox run codex-big` command, then model a native Codex hook teaching the registry its display badge before respawning the pane. The captured launch lines before and after respawn must be byte-identical bare commands; learned display identity must never introduce a wrapper.
#[spec("codex/spawn/007")]
#[test]
#[cfg(unix)]
fn spawn_007_hook_learned_badge_does_not_change_respawn_launch() {
    use dot_agent_deck::agent_pty::{AgentPtyRegistry, DOT_AGENT_DECK_PANE_ID, SpawnOptions};
    use std::sync::Arc;

    let fixture = common::harness_tempdir().expect("stable respawn fixture");
    let bin_dir = fixture.path().join("bin");
    let record = fixture.path().join("launch.log");
    std::fs::create_dir_all(&bin_dir).expect("create stable respawn bin dir");
    write_executable(
        &bin_dir.join("devbox"),
        "#!/bin/sh\nprintf 'BARE devbox %s\\n' \"$*\" >> \"$STABLE_RESPAWN_RECORD\"\nexec cat\n",
    );
    write_executable(
        &bin_dir.join("dot-agent-deck"),
        "#!/bin/sh\nprintf 'WRAPPED %s\\n' \"$*\" >> \"$STABLE_RESPAWN_RECORD\"\nexec cat\n",
    );
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").expect("test runner PATH")
    );
    // Point the wrapper rewrite at the recorder (same seam as spawn/005 and
    // spawn/006). Without it this assertion cannot fail for the regression it
    // guards: the rewrite now names the co-located build by absolute path, so an
    // unwanted wrapper would exec the REAL deck, which in turn execs `devbox run
    // codex-big` — and the devbox stub would record the very same `BARE devbox
    // run codex-big` line as the unwrapped launch. With the override, a wrapper
    // shows up as a `WRAPPED …` line instead. Taken before the runtime is built
    // (not inside the async block) so the guard is never held across an await.
    let _wrap_bin = WrapBinOverride::pointing_at(&bin_dir.join("dot-agent-deck"));

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build stable respawn runtime");
    runtime.block_on(async {
        let registry = Arc::new(AgentPtyRegistry::new());
        registry
            .spawn_agent(SpawnOptions {
                command: Some("devbox run codex-big"),
                env: vec![
                    (DOT_AGENT_DECK_PANE_ID.into(), "stable-pane".into()),
                    ("PATH".into(), path),
                    (
                        "STABLE_RESPAWN_RECORD".into(),
                        record.to_string_lossy().into_owned(),
                    ),
                ],
                ..SpawnOptions::default()
            })
            .expect("spawn initially unwrapped launcher");

        expect_launch_lines(&record, 1);
        registry.set_agent_type("stable-pane", &AgentType::Codex);
        assert_eq!(
            registry.agent_records()[0].agent_type,
            Some(AgentType::Codex),
            "native-hook learning should upgrade the display badge"
        );

        registry
            .respawn_agent_for_pane("stable-pane", "devbox run codex-big")
            .await
            .expect("respawn non-inferable launcher");
        expect_launch_lines(&record, 2);
        let launched = std::fs::read_to_string(&record).expect("read stable respawn recorder");
        registry.shutdown_all();

        assert_eq!(
            launched.lines().collect::<Vec<_>>(),
            vec![
                "BARE devbox run codex-big",
                "BARE devbox run codex-big"
            ],
            "the respawn launch line must remain byte-identical after a hook-learned Codex badge; observed {launched:?}"
        );
    });
}

/// Scenario: Spawn a pane with an explicit Codex identity on the non-inferable `devbox run codex-big` launcher, respawn it once with that same command, then respawn it again with the role command edited to a Claude one — with PATH recorder stubs capturing every exec line. The unchanged respawn must relaunch byte-identically through the Codex wrapper, while the edited command must launch as itself rather than being wrapped as Codex.
#[spec("codex/spawn/008")]
#[test]
#[cfg(unix)]
fn spawn_008_respawn_wrap_decision_follows_the_launched_command() {
    use dot_agent_deck::agent_pty::{AgentPtyRegistry, DOT_AGENT_DECK_PANE_ID, SpawnOptions};
    use std::sync::Arc;

    let fixture = common::harness_tempdir().expect("launch-shape coherence fixture");
    let bin_dir = fixture.path().join("bin");
    let record = fixture.path().join("launch.log");
    std::fs::create_dir_all(&bin_dir).expect("create launch-shape bin dir");
    write_executable(
        &bin_dir.join("devbox"),
        "#!/bin/sh\nprintf 'BARE devbox %s\\n' \"$*\" >> \"$SHAPE_RECORD\"\nexec cat\n",
    );
    write_executable(
        &bin_dir.join("claude"),
        "#!/bin/sh\nprintf 'BARE claude %s\\n' \"$*\" >> \"$SHAPE_RECORD\"\nexec cat\n",
    );
    write_executable(
        &bin_dir.join("dot-agent-deck"),
        "#!/bin/sh\nprintf 'WRAPPED %s\\n' \"$*\" >> \"$SHAPE_RECORD\"\nexec cat\n",
    );
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").expect("test runner PATH")
    );
    // Point the wrapper rewrite at the recorder (same seam as spawn/005 and
    // spawn/006). The rewrite names the co-located build by absolute path, so a
    // fake `dot-agent-deck` on the child's PATH is no longer what runs — without
    // this override the wrapped launches would exec the REAL deck and the
    // recorder would only ever see the inner `devbox` line. Taken before the
    // runtime is built (not inside the async block) so the guard is never held
    // across an await.
    let _wrap_bin = WrapBinOverride::pointing_at(&bin_dir.join("dot-agent-deck"));

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build launch-shape coherence runtime");
    runtime.block_on(async {
        let registry = Arc::new(AgentPtyRegistry::new());
        registry
            .spawn_agent(SpawnOptions {
                command: Some("devbox run codex-big"),
                env: vec![
                    (DOT_AGENT_DECK_PANE_ID.into(), "shape-pane".into()),
                    ("PATH".into(), path),
                    (
                        "SHAPE_RECORD".into(),
                        record.to_string_lossy().into_owned(),
                    ),
                ],
                agent_type: Some(AgentType::Codex),
                ..SpawnOptions::default()
            })
            .expect("spawn explicitly identified Codex launcher");
        // Each launch is observed before the next respawn replaces the pane, so
        // the recorded sequence stays attributable line by line.
        expect_launch_lines(&record, 1);

        // The role command is untouched: the frozen identity is the only thing
        // that knows this launcher is Codex, so the wrapper must come back.
        registry
            .respawn_agent_for_pane("shape-pane", "devbox run codex-big")
            .await
            .expect("respawn with the unchanged role command");
        expect_launch_lines(&record, 2);

        // The user edited the role command in `.dot-agent-deck.toml` to a
        // different agent. The wrap decision must follow the command actually
        // being launched — never `wrap --agent codex -- claude …`.
        registry
            .respawn_agent_for_pane("shape-pane", "claude --model haiku")
            .await
            .expect("respawn with the edited role command");
        expect_launch_lines(&record, 3);

        let launched = std::fs::read_to_string(&record).expect("read launch-shape recorder");
        let badge = registry
            .agent_records()
            .first()
            .and_then(|entry| entry.agent_type.clone());
        registry.shutdown_all();

        assert_eq!(
            launched
                .lines()
                .map(str::trim_end)
                .collect::<Vec<_>>(),
            vec![
                "WRAPPED wrap --agent codex -- devbox run codex-big",
                "WRAPPED wrap --agent codex -- devbox run codex-big",
                "BARE claude --model haiku",
            ],
            "an unchanged role command must relaunch byte-identically while an edited one must launch as itself, never wrapped as the previous agent; observed {launched:?}"
        );
        assert_eq!(
            badge,
            Some(AgentType::ClaudeCode),
            "the badge must follow the newly launched command too, not keep advertising the replaced agent"
        );
    });
}

/// Scenario: Launch a pane whose declared Codex identity conflicts with a
/// Claude-derived command, then remove and re-create that same pane twice as a
/// `clear = true` delegate can. The declaration must win every launch, while a
/// conflicting learned badge update must never rewrite the replacement exec line.
#[spec("codex/spawn/010")]
#[test]
#[cfg(unix)]
fn spawn_010_declared_identity_wins_spawn_recreate_and_learning() {
    use dot_agent_deck::agent_pty::{
        AgentPtyRegistry, DOT_AGENT_DECK_PANE_ID, PaneRecreateIdentity, SpawnOptions,
    };
    use std::sync::Arc;

    let fixture = common::harness_tempdir().expect("declared identity precedence fixture");
    let bin_dir = fixture.path().join("bin");
    let record = fixture.path().join("launch.log");
    std::fs::create_dir_all(&bin_dir).expect("create declared identity bin dir");
    write_executable(
        &bin_dir.join("claude"),
        "#!/bin/sh\nprintf 'BARE claude %s\\n' \"$*\" >> \"$DECLARED_PRECEDENCE_RECORD\"\nexec cat\n",
    );
    write_executable(
        &bin_dir.join("dot-agent-deck"),
        "#!/bin/sh\nprintf 'WRAPPED %s\\n' \"$*\" >> \"$DECLARED_PRECEDENCE_RECORD\"\nexec cat\n",
    );
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").expect("test runner PATH")
    );
    let _wrap_bin = WrapBinOverride::pointing_at(&bin_dir.join("dot-agent-deck"));

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build declared identity precedence runtime");
    runtime.block_on(async {
        let registry = Arc::new(AgentPtyRegistry::new());
        let command = "claude --model haiku";
        let pane_id = "declared-precedence-pane";
        let env = vec![
            (DOT_AGENT_DECK_PANE_ID.into(), pane_id.into()),
            ("PATH".into(), path),
            (
                "DECLARED_PRECEDENCE_RECORD".into(),
                record.to_string_lossy().into_owned(),
            ),
        ];

        registry
            .spawn_agent(SpawnOptions {
                command: Some(command),
                env: env.clone(),
                agent_type: Some(AgentType::Codex),
                ..SpawnOptions::default()
            })
            .expect("spawn command with declared Codex identity");
        expect_launch_lines(&record, 1);

        // Model the `clear = true` recovery seam where the old registry entry
        // disappeared before dispatch could replace it. The caller has just
        // re-read this identity from the role config, so it is current rather
        // than the frozen spawn-time fallback guarded by spawn/008.
        let initial_id = registry.agent_records()[0].id.clone();
        registry
            .close_agent(&initial_id)
            .expect("remove initial declared pane record");
        let recreate_identity = PaneRecreateIdentity {
            agent_type: Some(AgentType::Codex),
            env: env.clone(),
            ..PaneRecreateIdentity::default()
        };
        let first_recreate = registry
            .respawn_or_recreate_agent_for_pane(pane_id, command, &recreate_identity)
            .await
            .expect("re-create declared pane for clear=true");
        assert!(
            first_recreate.recreated,
            "the fixture must exercise the missing-record re-create seam"
        );
        expect_launch_lines(&record, 2);

        // A hook observation is display-side only. For a pane whose declared
        // identity already populated the badge this conflicting observation is
        // intentionally a no-op, and in either case it must not influence the
        // next launch decision.
        registry.set_agent_type(pane_id, &AgentType::OpenCode);
        let badge_after_learning = registry.agent_records()[0].agent_type.clone();

        let first_recreated_id = registry.agent_records()[0].id.clone();
        registry
            .close_agent(&first_recreated_id)
            .expect("remove learned-badge pane record");
        let second_recreate = registry
            .respawn_or_recreate_agent_for_pane(pane_id, command, &recreate_identity)
            .await
            .expect("re-create declared pane after learned badge update");
        assert!(
            second_recreate.recreated,
            "the learned-badge leg must exercise the same re-create seam"
        );
        expect_launch_lines(&record, 3);

        let launched = std::fs::read_to_string(&record)
            .expect("read declared identity precedence recorder");
        let final_badge = registry.agent_records()[0].agent_type.clone();
        registry.shutdown_all();

        assert_eq!(
            (
                launched.lines().collect::<Vec<_>>(),
                badge_after_learning,
                final_badge,
            ),
            (
                vec![
                    "WRAPPED wrap --agent codex -- claude --model haiku",
                    "WRAPPED wrap --agent codex -- claude --model haiku",
                    "WRAPPED wrap --agent codex -- claude --model haiku",
                ],
                Some(AgentType::Codex),
                Some(AgentType::Codex),
            ),
            "the current config declaration must beat command derivation on spawn and every missing-record clear=true re-create, while learned display identity never changes the exec line; observed {launched:?}"
        );
    });
}
