//! PRD #1741: the deck's binary run as the telemetry `PATH` shim — the
//! hidden entrypoint the shim scripts `exec` — finds the real program past
//! the shim directory and replaces itself with it.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use dot_agent_deck::telemetry::shim;
use spec::spec;

#[path = "../src/test_temp.rs"]
mod test_temp;

/// A shim directory as the daemon installs it, and a directory holding a
/// real `codex` with `script` as its body, installed where npm installs
/// Codex's launcher — `bin/codex.js` in an `@openai/codex` package, linked
/// from the directory — which is one of the forms the shim adds to.
fn fixture(root: &Path, script: &str) -> (PathBuf, PathBuf) {
    let deck = env!("CARGO_BIN_EXE_dot-agent-deck");
    let shim_dir = shim::install(&root.join("telemetry"), deck).unwrap();
    let package = root.join("lib/node_modules/@openai/codex/bin");
    std::fs::create_dir_all(&package).unwrap();
    let launcher = package.join("codex.js");
    std::fs::write(&launcher, script).unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    let real = root.join("real");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&launcher, real.join("codex")).unwrap();
    (shim_dir, real)
}

fn path_of(dirs: &[&Path]) -> std::ffi::OsString {
    std::env::join_paths(dirs).unwrap()
}

/// The first `name` on this process's `PATH`.
fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

/// A stand-in for the real Codex, printing its `argv` one per line, then
/// `guard=` and the shim's guard variable, and exiting with `status`.
/// Python, by absolute path, so it runs on the cleared `PATH` these tests
/// use; the shim adds to it because of where [`fixture`] puts it.
fn recorder(status: u8) -> String {
    let python = on_path("python3").expect("python3 on PATH for the Codex stand-in");
    format!(
        "#!{}\nimport os, sys\nfor a in sys.argv: print(a)\nprint('guard=' + os.environ.get('DOT_AGENT_DECK_TELEMETRY_SHIMMED', ''))\nsys.exit({status})\n",
        python.display()
    )
}

/// `cmd`'s output, failing the test instead of hanging when it has not
/// finished within ten seconds: a shim that keeps running itself never would.
fn output_within(cmd: &mut Command) -> std::process::Output {
    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > deadline {
            child.kill().unwrap();
            panic!("the shim did not reach the real program within 10 seconds");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

/// Run the installed `codex` shim script with `path` as `PATH` and `pairs`
/// as the rest of its environment.
fn run_shim(
    shim_dir: &Path,
    path: &std::ffi::OsStr,
    pairs: &[(&str, &Path)],
) -> std::process::Output {
    let mut cmd = Command::new(shim_dir.join("codex"));
    cmd.args(["a b", "--continue"])
        .env_clear()
        .env("PATH", path);
    for (k, v) in pairs {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

/// The shim execs the real program in its own place: it gets Codex's
/// exporters in front of the user's arguments and the guard, and its exit
/// status is the shim's.
#[test]
fn the_shim_execs_the_real_program_with_its_additions() {
    let root = test_temp::tempdir().unwrap();
    let (shim_dir, real) = fixture(root.path(), &recorder(7));
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let mut cmd = Command::new(shim_dir.join("codex"));
    cmd.args(["a b", "--continue"])
        .env_clear()
        .env("PATH", path_of(&[&shim_dir, &real]))
        .env("HOME", &home)
        .env("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c:4318")
        .env("OTEL_METRICS_EXPORTER", "none");
    let out = cmd.output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(7),
        "the program's own status: {out:?}"
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 6, "{lines:?}");
    assert_eq!(
        lines[0],
        real.join("codex").to_str().unwrap(),
        "the real program, past the shim"
    );
    assert_eq!(lines[1], "-c");
    assert!(
        lines[2]
            .starts_with("otel.trace_exporter={otlp-http={endpoint=\"http://c:4318/v1/traces\""),
        "{lines:?}"
    );
    assert_eq!(lines[3..], ["a b", "--continue", "guard=codex"]);
}

/// With nothing to add, the program gets exactly its own arguments.
#[test]
fn a_declined_launch_reaches_the_program_unchanged() {
    let root = test_temp::tempdir().unwrap();
    let (shim_dir, real) = fixture(root.path(), "#!/bin/sh\nprintf '%s\\n' \"$@\"\n");
    let out = run_shim(
        &shim_dir,
        &path_of(&[&shim_dir, &real]),
        &[("HOME", root.path())],
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "a b\n--continue\n");
}

/// No real program on `PATH` past the shim: the shell's message and status.
#[test]
fn a_missing_program_is_command_not_found() {
    let root = test_temp::tempdir().unwrap();
    let (shim_dir, _real) = fixture(root.path(), "#!/bin/sh\n");
    let out = run_shim(&shim_dir, &path_of(&[&shim_dir]), &[]);
    assert_eq!(out.status.code(), Some(127), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "codex: command not found\n"
    );
}

fn stale_shim(restore: bool, current_directory: bool) -> std::process::Output {
    let root = test_temp::tempdir().unwrap();
    let script = recorder(23).replace(
        "sys.exit(23)",
        "print('mark=' + os.environ.get('DOT_AGENT_DECK_LAUNCH_MARK', ''))\nsys.exit(23)",
    );
    let (shim_dir, real) = fixture(root.path(), &script);
    let removed_deck = root.path().join("removed-deck-build");
    std::fs::copy(env!("CARGO_BIN_EXE_dot-agent-deck"), &removed_deck).unwrap();
    // Install against a real executable, then remove exactly that copy, as
    // deleting a development worktree does to its already-installed shim.
    shim::install(
        &root.path().join("telemetry"),
        removed_deck.to_str().unwrap(),
    )
    .unwrap();
    std::fs::remove_file(&removed_deck).unwrap();
    let mut cmd = Command::new(shim_dir.join("codex"));
    cmd.args(["a b", "--model", "synthetic"])
        .env_clear()
        .env(
            "PATH",
            if current_directory {
                path_of(&[&shim_dir, Path::new("")])
            } else {
                path_of(&[&shim_dir, &real])
            },
        )
        .current_dir(&real)
        .env("HOME", root.path())
        .env("DOT_AGENT_DECK_SHIM_PASSTHROUGH", "1");
    if restore {
        cmd.env("DOT_AGENT_DECK_RESUME_AGENT", "codex")
            .env(
                "DOT_AGENT_DECK_RESUME_SESSION",
                "01100000-89ab-4cde-8fab-0123456789ab",
            )
            .env("DOT_AGENT_DECK_RESUME_TOKEN", "stale-shim-140");
    }
    output_within(&mut cmd)
}

/// Scenario: With telemetry off, remove the deck executable an installed PATH shim points at, then launch the synthetic Codex through it. The real program still receives the original arguments and returns its own exit status, without a launch mark.
#[spec("journal/restore/140")]
#[test]
fn journal_restore_140_an_ordinary_launch_survives_a_stale_shim() {
    let out = stale_shim(false, false);
    assert_eq!(
        out.status.code(),
        Some(23),
        "an ordinary telemetry-off launch must reach the real program even when the shim's deck was removed: {out:?}"
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<_> = stdout.lines().collect();
    assert_eq!(&lines[1..4], ["a b", "--model", "synthetic"]);
    assert_eq!(
        lines.last(),
        Some(&"mark="),
        "a stale shim cannot attest this launch"
    );
}

/// Scenario: Send a restore request through the same installed shim after its deck executable disappears. It fails closed instead of launching the real program without the saved conversation.
#[spec("journal/restore/140")]
#[test]
fn journal_restore_140_a_restore_through_a_stale_shim_still_fails_closed() {
    let out = stale_shim(true, false);
    assert!(!out.status.success(), "a stale restore must fail: {out:?}");
    assert!(
        out.stdout.is_empty(),
        "a stale restore must not execute the real program: {out:?}"
    );
}

/// Scenario: A stale shim is first on PATH and its final empty PATH entry names the current directory, which holds the real program. An ordinary launch still reaches that program with its arguments and exit status; a restore still fails closed.
#[spec("journal/restore/140")]
#[test]
fn journal_restore_140_a_stale_shim_preserves_a_trailing_empty_path_entry() {
    let restore = stale_shim(true, true);
    assert!(
        !restore.status.success(),
        "a stale restore must fail: {restore:?}"
    );
    assert!(
        restore.stdout.is_empty(),
        "a restore must execute nothing: {restore:?}"
    );
    let out = stale_shim(false, true);
    assert_eq!(
        out.status.code(),
        Some(23),
        "the trailing empty PATH entry must find the real program in cwd: {out:?}"
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<_> = stdout.lines().collect();
    assert_eq!(&lines[1..4], ["a b", "--model", "synthetic"]);
    assert_eq!(lines.last(), Some(&"mark="));
}

/// The resolved `codex` is the user's own wrapper that points `CODEX_HOME`
/// at a configuration opting out of both exporters and then runs the real
/// Codex by its full path: the shim cannot have read the configuration Codex
/// will, so it adds nothing — whether the wrapper is a shell script, a script
/// for a shell under another name, or a Python script.
#[test]
fn a_users_wrapper_named_codex_gets_nothing() {
    let python = on_path("python3").expect("python3 on PATH for the Python wrapper");
    let root = test_temp::tempdir().unwrap();
    let (shim_dir, real) = fixture(root.path(), &recorder(0));
    let opted_out = root.path().join("opted-out");
    std::fs::create_dir(&opted_out).unwrap();
    std::fs::write(
        opted_out.join("config.toml"),
        "[otel]\ntrace_exporter = \"none\"\nmetrics_exporter = \"none\"\n",
    )
    .unwrap();
    let custom_shell = root.path().join("custom-shell");
    std::os::unix::fs::symlink("/bin/sh", &custom_shell).unwrap();
    let shell_body = format!(
        "export CODEX_HOME='{}'\nexec '{}' \"$@\"\n",
        opted_out.display(),
        real.join("codex").display()
    );
    let wrappers = [
        ("shell", format!("#!/bin/sh\n{shell_body}")),
        (
            "aliased shell",
            format!("#!{}\n{shell_body}", custom_shell.display()),
        ),
        (
            "python",
            format!(
                "#!{}\nimport os, sys\nos.environ['CODEX_HOME'] = '{}'\nos.execv('{}', ['codex'] + sys.argv[1:])\n",
                python.display(),
                opted_out.display(),
                real.join("codex").display()
            ),
        ),
    ];
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    for (what, body) in wrappers {
        let wrapper_dir = root
            .path()
            .join(format!("wrapper-{}", what.replace(' ', "-")));
        std::fs::create_dir(&wrapper_dir).unwrap();
        std::fs::write(wrapper_dir.join("codex"), body).unwrap();
        std::fs::set_permissions(
            wrapper_dir.join("codex"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let mut cmd = Command::new(shim_dir.join("codex"));
        cmd.args(["a b", "--continue"])
            .env_clear()
            .env("PATH", path_of(&[&shim_dir, &wrapper_dir, &real]))
            .env("HOME", &home)
            .env("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c:4318");
        let out = output_within(&mut cmd);
        assert!(out.status.success(), "{what}: {out:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(
            lines,
            [
                real.join("codex").to_str().unwrap(),
                "a b",
                "--continue",
                "guard=codex"
            ],
            "{what}: the wrapper ran, the real Codex got no overrides"
        );
    }
}

/// Codex as npm installs it — a Node script in the `@openai/codex` package —
/// gets the additions.
#[test]
fn npms_codex_launcher_gets_the_additions() {
    let Some(node) = on_path("node") else {
        eprintln!("SKIP: node is not on PATH for the npm-style Codex launcher");
        return;
    };
    let root = test_temp::tempdir().unwrap();
    let (shim_dir, real) = fixture(
        root.path(),
        "#!/usr/bin/env node\nfor (const a of process.argv.slice(2)) console.log(a);\n",
    );
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let mut cmd = Command::new(shim_dir.join("codex"));
    cmd.args(["a b"])
        .env_clear()
        .env(
            "PATH",
            path_of(&[
                &shim_dir,
                &real,
                node.parent().unwrap(),
                Path::new("/usr/bin"),
            ]),
        )
        .env("HOME", &home)
        .env("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c:4318");
    let out = output_within(&mut cmd);
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 5, "{lines:?}");
    assert_eq!(lines[0], "-c");
    assert!(lines[1].starts_with("otel.trace_exporter="), "{lines:?}");
    assert_eq!(lines[2], "-c");
    assert!(lines[3].starts_with("otel.metrics_exporter="), "{lines:?}");
    assert_eq!(lines[4], "a b");
}

/// Two deck installations on one `PATH`, each before the real program, and
/// a shim script copied or hard-linked outside its directory: the real
/// program runs, instead of the shims running each other forever.
#[test]
fn other_shims_on_path_are_passed_over() {
    let root = test_temp::tempdir().unwrap();
    let (shim_a, real) = fixture(root.path(), &recorder(0));
    let deck = env!("CARGO_BIN_EXE_dot-agent-deck");
    let shim_b = shim::install(&root.path().join("other-telemetry"), deck).unwrap();
    let copied = root.path().join("copied");
    std::fs::create_dir(&copied).unwrap();
    std::fs::copy(shim_a.join("codex"), copied.join("codex")).unwrap();
    let linked = root.path().join("linked");
    std::fs::create_dir(&linked).unwrap();
    std::fs::hard_link(shim_b.join("codex"), linked.join("codex")).unwrap();
    for (first, path) in [
        (&shim_a, path_of(&[&shim_a, &shim_b, &real])),
        (&shim_b, path_of(&[&shim_b, &shim_a, &real])),
        (
            &shim_a,
            path_of(&[&shim_a, &copied, &linked, &shim_b, &real]),
        ),
        (&copied, path_of(&[&copied, &linked, &real])),
    ] {
        let mut cmd = Command::new(first.join("codex"));
        cmd.arg("x")
            .env_clear()
            .env("PATH", &path)
            .env("HOME", root.path());
        let out = output_within(&mut cmd);
        assert!(out.status.success(), "{path:?}: {out:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(
            stdout.lines().next(),
            real.join("codex").to_str(),
            "{path:?}: the real program"
        );
    }
}

/// An empty `PATH` entry is the current directory, for the shim as for the
/// shell: `PATH=<shim>:`, as the deck sets for an agent whose `PATH` was
/// empty, finds `./codex`.
#[test]
fn an_empty_path_entry_is_the_current_directory() {
    let root = test_temp::tempdir().unwrap();
    let (shim_dir, real) = fixture(root.path(), &recorder(0));
    let mut path = shim_dir.clone().into_os_string();
    path.push(":");
    let mut cmd = Command::new(shim_dir.join("codex"));
    cmd.current_dir(&real)
        .env_clear()
        .env("PATH", &path)
        .env("HOME", root.path());
    let out = output_within(&mut cmd);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().lines().next(),
        Some("./codex")
    );
}

/// A configuration home that is not UTF-8 cannot be read exactly as Codex
/// will read it, so the launch gets nothing rather than a decision made from
/// another configuration.
#[test]
fn a_configuration_home_it_cannot_read_exactly_gets_nothing() {
    use std::os::unix::ffi::OsStrExt;
    let root = test_temp::tempdir().unwrap();
    let (shim_dir, real) = fixture(root.path(), &recorder(0));
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let mut cmd = Command::new(shim_dir.join("codex"));
    cmd.arg("x")
        .env_clear()
        .env("PATH", path_of(&[&shim_dir, &real]))
        .env("HOME", &home)
        .env("CODEX_HOME", std::ffi::OsStr::from_bytes(b"/opted/out\xff"))
        .env("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c:4318");
    let out = output_within(&mut cmd);
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        stdout.lines().skip(1).collect::<Vec<_>>(),
        ["x", "guard=codex"]
    );
}

/// PRD #1790 stage 3 (review R3): a launch script that asks the agent for
/// its version before it starts the agent does not spend the restore's
/// resume request on that question. The version call reaches the real agent
/// unchanged and claims nothing; the script's second call, the real start,
/// gets the resume arguments in front of its own, owns the acknowledgement,
/// and no longer carries the request. For Claude Code and, since #2629,
/// Antigravity's `agy`.
#[test]
fn a_wrapper_that_asks_for_the_version_first_resumes_on_its_real_start() {
    for (program, prefix) in [("claude", "--resume"), ("agy", "--conversation")] {
        version_first_then_resume(program, prefix);
    }
}

fn version_first_then_resume(program: &str, prefix: &str) {
    const ID: &str = "01234567-89ab-4cde-8fab-0123456789ab";
    let root = test_temp::tempdir().unwrap();
    let deck = env!("CARGO_BIN_EXE_dot-agent-deck");
    let telemetry = root.path().join("telemetry");
    let shim_dir = shim::install(&telemetry, deck).unwrap();
    let real = root.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let python = on_path("python3").expect("python3 on PATH for the agent stand-in");
    let agent = real.join(program);
    std::fs::write(
        &agent,
        format!(
            "#!{}\nimport os, sys\nprint('call ' + ' '.join(sys.argv[1:]) + ' token=' + os.environ.get('DOT_AGENT_DECK_RESUME_TOKEN', ''))\n",
            python.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let wrapper = root.path().join(format!("start-{program}.sh"));
    std::fs::write(
        &wrapper,
        format!("#!/bin/sh\n{program} --version\nexec {program} --model cheap \"$@\"\n"),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let token = shim::mint_token(now, 120).expect("OS randomness");
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let mut cmd = Command::new(&wrapper);
    cmd.env_clear()
        .env("PATH", path_of(&[&shim_dir, &real]))
        .env("HOME", &home)
        .env(shim::RESUME_AGENT_ENV, program)
        .env(shim::RESUME_SESSION_ENV, ID)
        .env(shim::RESUME_TOKEN_ENV, &token);
    let out = output_within(&mut cmd);
    assert!(out.status.success(), "{program}: {out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    let calls: Vec<&str> = stdout.lines().collect();
    let acks = telemetry.join(shim::RESUME_ACKS_DIR);
    // #2629: agy also gets the log file its restore is confirmed from, and
    // its acknowledgement names that file at mark 0.
    let log = acks.join(format!("{token}{}", shim::LOG_SUFFIX));
    let (added, ack) = if program == "agy" {
        use std::os::unix::fs::MetadataExt as _;
        let meta = std::fs::metadata(&log).unwrap();
        (
            format!(" --log-file {}", log.display()),
            format!(
                "{program}\n{}\n0 {} {}\n",
                log.display(),
                meta.dev(),
                meta.ino()
            ),
        )
    } else {
        (String::new(), format!("{program}\n"))
    };
    assert_eq!(
        calls,
        [
            "call --version token=".to_string(),
            format!("call {prefix} {ID}{added} --model cheap token="),
        ],
        "{program}: the version call is unchanged and the real start resumes"
    );
    assert_eq!(
        std::fs::read_to_string(acks.join(&token)).unwrap(),
        ack,
        "{program}: the real start owns the acknowledgement"
    );
    assert!(
        !acks
            .join(format!("{token}{}", shim::REFUSED_SUFFIX))
            .exists()
    );
}
