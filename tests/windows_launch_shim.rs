//! How an agent starts in a Windows pane when the deck's launch shim stands
//! before it on `PATH` (PRD #2828): the shim is what hands an agent its
//! conversation after a restart, and an ordinary start goes through it too. It
//! must change nothing a user could notice: the same program, the same
//! arguments, its keys and its exit code. Catalog area
//! `telemetry/windows-shim`.
//!
//! The agent is one small program, compiled once, that writes down what it was
//! given. Each test first checks that it was started through the shim, which
//! leaves its guard in the environment; without that, every one of these tests
//! would describe `cmd.exe` alone.
//!
//! Fast tier, because `build-windows` runs no other: no agent and no
//! credential.
#![cfg(windows)]

#[path = "support/windows_deck.rs"]
mod windows_deck;

use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use dot_agent_deck::daemon_client::StartAgentOptions;
use dot_agent_deck::event::AgentType;
use dot_agent_deck::telemetry::shim::GUARD_ENV;
use spec::spec;
use windows_deck::*;

/// The agent. It writes which file it ran as, its arguments and the shim's
/// guard to the file `DAD_TEST_RECORD` names. With `--wait` it then stays, counts
/// each Ctrl-C it gets on its screen and ends at the second one. Beside that
/// file it leaves how many it got, and ends with the code after `--exit`, or 0.
const AGENT: &str = r#"
use std::io::Write;
use std::sync::atomic::{AtomicU32, Ordering};
static STOPS: AtomicU32 = AtomicU32::new(0);
extern "system" fn stop(kind: u32) -> i32 {
    if kind != 0 {
        return 0;
    }
    println!("ctrl-c number {}", STOPS.fetch_add(1, Ordering::SeqCst) + 1);
    1
}
#[link(name = "kernel32")]
extern "system" {
    fn SetConsoleCtrlHandler(handler: Option<extern "system" fn(u32) -> i32>, add: i32) -> i32;
}
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let after = |flag: &str| {
        let at = args.iter().position(|arg| arg == flag)?;
        args.get(at + 1).cloned()
    };
    let wait = args.iter().any(|arg| arg == "--wait");
    if wait {
        unsafe { SetConsoleCtrlHandler(Some(stop), 1) };
    }
    let record = std::env::var_os("DAD_TEST_RECORD").expect("where to write");
    let part = std::path::PathBuf::from(&record).with_extension("part");
    let mut out = std::fs::File::create(&part).unwrap();
    writeln!(out, "program={}", std::env::current_exe().unwrap().display()).unwrap();
    writeln!(out, "guard={}", std::env::var("GUARD").unwrap_or_default()).unwrap();
    for arg in &args {
        writeln!(out, "arg={arg}").unwrap();
    }
    drop(out);
    std::fs::rename(&part, &record).unwrap();
    println!("agent is ready");
    let since = std::time::Instant::now();
    while wait && STOPS.load(Ordering::SeqCst) < 2 && since.elapsed().as_secs() < 240 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let stops = STOPS.load(Ordering::SeqCst).to_string();
    // A name of its own: the next agent of the same test may be writing too.
    let ended = std::path::PathBuf::from(&record).with_extension("ended");
    let part = ended.with_extension(format!("ended-{}", std::process::id()));
    std::fs::write(&part, stops).unwrap();
    std::fs::rename(&part, &ended).unwrap();
    std::process::exit(after("--exit").map_or(0, |code| code.parse().unwrap()));
}
"#;

/// The compiled [`AGENT`].
fn agent_program() -> &'static Path {
    static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
    PROGRAM.get_or_init(|| {
        let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join("windows_launch_shim");
        std::fs::create_dir_all(&base).unwrap();
        // One build per test process, so that no two write the same file.
        let source = base.join(format!("agent-{}.rs", std::process::id()));
        let program = source.with_extension("exe");
        std::fs::write(
            &source,
            AGENT.replace("\"GUARD\"", &format!("{GUARD_ENV:?}")),
        )
        .unwrap();
        let built = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .args(["--edition", "2021", "-o"])
            .arg(&program)
            .arg(&source)
            .current_dir(&base)
            .output()
            .expect("run rustc");
        assert!(built.status.success(), "{built:?}");
        program
    })
}

/// What an agent wrote down.
#[derive(Debug, PartialEq)]
struct Started {
    program: PathBuf,
    guard: String,
    args: Vec<String>,
}

impl Started {
    fn read(record: &Path) -> Self {
        let text = std::fs::read_to_string(record).expect("the record");
        let all = |key: &str| -> Vec<String> {
            text.lines()
                .filter_map(|line| line.strip_prefix(key)?.strip_prefix('='))
                .map(str::to_string)
                .collect()
        };
        Self {
            program: all("program").remove(0).into(),
            guard: all("guard").remove(0),
            args: all("arg"),
        }
    }

    fn assert_through_the_shim(&self) {
        assert!(
            !self.guard.is_empty(),
            "the agent was not started through the deck's shim, which does not exist on Windows: {self:?}"
        );
    }
}

/// A deck with an agent on `PATH`, in a folder with a blank in its name, and
/// nothing beside the system's programs: no `sh`.
struct Machine {
    daemon: Daemon,
    tools: PathBuf,
    project: PathBuf,
}

impl Machine {
    /// `install` puts the agent in the folder it is given.
    fn new(install: impl FnOnce(&Path)) -> Self {
        let tools = test_temp::tempdir().expect("tempdir").keep();
        let tools = tools.join("the tools");
        std::fs::create_dir(&tools).expect("create the tools' folder");
        install(&tools);
        for folder in [&tools, &system32()] {
            assert!(!folder.join("sh.exe").exists(), "{}", folder.display());
        }
        let daemon = Daemon::start_installed_with(
            Start::Detached,
            &[],
            std::slice::from_ref(&tools),
            |_| {},
        );
        let project = daemon.dir.path().join("project");
        std::fs::create_dir(&project).expect("create the project");
        Self {
            daemon,
            tools,
            project,
        }
    }

    /// Start `command` as the agent of a pane.
    fn start(&self, command: &str, record: &Path) -> Pane<'_> {
        let id = self.daemon.start_agent_with(StartAgentOptions {
            command: Some(command.into()),
            cwd: Some(self.project.to_str().expect("UTF-8").into()),
            env: vec![(
                "DAD_TEST_RECORD".into(),
                record.to_str().expect("UTF-8").into(),
            )],
            agent_type: Some(AgentType::ClaudeCode),
            ..StartAgentOptions::default()
        });
        self.daemon.pane(&id)
    }

    /// What the agent of `command` was given, in a pane and, as `cmd.exe` gives
    /// it, typed in a terminal where no shim is on `PATH`.
    fn in_a_pane_and_typed(&self, command: &str) -> (Started, Started) {
        let record = |name: &str| {
            let path = self.daemon.dir.path().join(name);
            let _ = std::fs::remove_file(&path);
            path
        };
        let typed = record("typed");
        let ran = Command::new(system32().join("cmd.exe"))
            .raw_arg(format!("/S /C \"{command}\""))
            .current_dir(&self.project)
            .env(
                "PATH",
                std::env::join_paths([&self.tools, &system32()]).unwrap(),
            )
            .env("DAD_TEST_RECORD", &typed)
            // As in a pane, what lies in the project's folder is not found.
            .env("NoDefaultCurrentDirectoryInExePath", "1")
            .env_remove(GUARD_ENV)
            .output()
            .expect("run cmd.exe");
        assert!(typed.exists(), "the premise: `{command}` runs: {ran:?}");
        let paned = record("paned");
        let mut pane = self.start(command, &paned);
        pane.wait_for("agent is ready", WAIT)
            .unwrap_or_else(|why| panic!("`{command}` in a pane: {why}"));
        (Started::read(&paned), Started::read(&typed))
    }

    fn assert_arguments_arrive(&self) {
        for command in [
            "claude",
            r#"claude --model "a model" "" last"#,
            r#"claude "say \"hello\"" C:\path\ "C:\a b\\""#,
            r#"claude "50% & more | <all> ^of^ (it)!" 100% %OS%"#,
            r#"claude "Größe 日本""#,
        ] {
            let (paned, typed) = self.in_a_pane_and_typed(command);
            paned.assert_through_the_shim();
            assert_eq!(paned.args, typed.args, "`{command}`");
            assert_eq!(paned.program, typed.program, "`{command}`");
        }
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        // Best effort: a program in it can still be ending.
        let _ = std::fs::remove_dir_all(self.tools.parent().expect("made above"));
    }
}

fn install_exe(tools: &Path) {
    std::fs::copy(agent_program(), tools.join("claude.exe")).expect("install the agent");
}

/// Scenario: An agent installed as `claude.exe` is started in a pane with arguments that hold blanks, quotes, `%`, `&` and letters of two scripts, on a machine without `sh`. It goes through the deck's shim and is the same program with the same arguments as when the command is typed in a terminal.
#[spec("telemetry/windows-shim/001")]
#[test]
fn windows_shim_001_an_exe_gets_its_arguments_unchanged() {
    Machine::new(install_exe).assert_arguments_arrive();
}

/// Scenario: As for an `.exe`, with the agent installed as npm does it: `claude.cmd`, beside a `claude` for `sh` and a `claude.ps1`. The shim starts the `.cmd`, and not the `claude.cmd` that lies in the project's folder.
#[spec("telemetry/windows-shim/002")]
#[test]
fn windows_shim_002_npms_cmd_gets_its_arguments_unchanged() {
    let machine = Machine::new(|tools| {
        let package = tools.join("node_modules");
        std::fs::create_dir(&package).expect("create the package");
        std::fs::copy(agent_program(), package.join("agent.exe")).expect("install the agent");
        std::fs::write(
            tools.join("claude.cmd"),
            "@ECHO off\r\nSETLOCAL\r\nSET dp0=%~dp0\r\n\"%dp0%\\node_modules\\agent.exe\" %*\r\n",
        )
        .expect("write claude.cmd");
        std::fs::write(tools.join("claude"), "#!/bin/sh\nexit 9\n").expect("write claude");
        std::fs::write(tools.join("claude.ps1"), "exit 9\r\n").expect("write claude.ps1");
    });
    std::fs::write(
        machine.project.join("claude.cmd"),
        "@echo the project's\r\n",
    )
    .expect("write the project's own");
    machine.assert_arguments_arrive();
}

/// Scenario: A pane's command runs the agent and then prints its exit code. The agent ends with 37 and the command prints 37.
#[spec("telemetry/windows-shim/003")]
#[test]
fn windows_shim_003_the_exit_code_is_the_agents() {
    let machine = Machine::new(install_exe);
    let record = machine.daemon.dir.path().join("record");
    let mut pane = machine.start("claude --exit 37 & call echo code-%^ERRORLEVEL%-", &record);
    let shown = pane.wait_for("code-37-", WAIT);
    Started::read(&record).assert_through_the_shim();
    shown.expect("the agent's exit code");
}

/// Scenario: The user presses Ctrl-C twice in the pane of an agent that, like the real ones, does not end at the first. The agent gets each press once and runs on after the first; it ends at the second.
#[spec("telemetry/windows-shim/004")]
#[test]
fn windows_shim_004_ctrl_c_reaches_the_agent_and_ends_nothing_else() {
    let machine = Machine::new(install_exe);
    let record = machine.daemon.dir.path().join("record");
    let ended = record.with_extension("ended");
    let mut pane = machine.start("claude --wait", &record);
    pane.wait_for("agent is ready", WAIT).expect("the agent");
    Started::read(&record).assert_through_the_shim();
    pane.type_bytes(b"\x03");
    pane.wait_for("ctrl-c number 1", WAIT).expect("the first");
    assert!(
        pane.wait_for("ctrl-c number 2", std::time::Duration::from_secs(2))
            .is_err(),
        "one press reached the agent twice"
    );
    assert!(!ended.exists(), "the first press ended the agent");
    pane.type_bytes(b"\x03");
    pane.wait_for("ctrl-c number 2", WAIT).expect("the second");
    assert!(wait_until(WAIT, || ended.exists()), "the agent runs on");
    assert_eq!(std::fs::read_to_string(&ended).unwrap(), "2");
}
