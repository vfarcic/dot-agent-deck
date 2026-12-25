//! What an agent gets when the deck's launch shim is started by a program
//! rather than typed in `cmd.exe`, as Git Bash, PowerShell and other agents do
//! (PRD #2828): exactly the arguments that were sent, nothing of them run as a
//! command, and a reason when it cannot be started. `windows_launch_shim.rs`
//! has the shim in a pane.
//!
//! Fast tier, because `build-windows` runs no other: no agent and no
//! credential.
#![cfg(windows)]

#[path = "../src/test_temp.rs"]
mod test_temp;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

/// The agent: writes each argument it got, in Rust's notation, on a line of the
/// file `DAD_TEST_RECORD` names.
const AGENT: &str = r#"
fn main() {
    let args: String = std::env::args().skip(1).map(|arg| format!("{arg:?}\n")).collect();
    std::fs::write(std::env::var_os("DAD_TEST_RECORD").unwrap(), args).unwrap();
}
"#;

fn agent_program() -> &'static Path {
    static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
    PROGRAM.get_or_init(|| {
        let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join("windows_shim_arguments");
        std::fs::create_dir_all(&base).unwrap();
        // One build per test process, so that no two write the same file.
        let source = base.join(format!("agent-{}.rs", std::process::id()));
        std::fs::write(&source, AGENT).unwrap();
        let program = source.with_extension("exe");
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

const NPMS_HEAD: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n";

/// The launcher npm writes for a package whose program is a script for Node.
fn npms_for_node() -> String {
    format!(
        "{NPMS_HEAD}\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\the agent\\cli.js\" %*\r\n"
    )
}

/// The shims, an agent called `claude` behind them, and a project to work in.
struct Machine {
    root: tempfile::TempDir,
    shim: PathBuf,
    tools: PathBuf,
    project: PathBuf,
}

impl Machine {
    /// `launcher` is the text of `claude.cmd`, beside a package that has the
    /// agent as a program and as a script.
    fn new(launcher: &str) -> Self {
        let root = test_temp::tempdir().unwrap();
        let tools = root.path().join("the tools");
        let package = tools.join("node_modules").join("the agent");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::copy(agent_program(), package.join("agent.exe")).unwrap();
        std::fs::write(package.join("cli.js"), "").unwrap();
        std::fs::write(tools.join("claude.cmd"), launcher).unwrap();
        let project = root.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let shims = dot_agent_deck::telemetry::shim::install(
            &root.path().join("telemetry"),
            env!("CARGO_BIN_EXE_dot-agent-deck"),
        )
        .expect("install the shims");
        Self {
            shim: shims.join("claude.exe"),
            root,
            tools,
            project,
        }
    }

    fn record(&self) -> PathBuf {
        self.root.path().join("record")
    }

    /// Start the shim with `args` in the project, on a `PATH` without `sh`.
    fn start(&self, args: &[&str]) -> Output {
        self.start_in(&self.project, args)
    }

    fn start_in(&self, folder: &Path, args: &[&str]) -> Output {
        let _ = std::fs::remove_file(self.record());
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let path = [
            self.shim.parent().unwrap(),
            &self.tools,
            &self.root.path().join("nodes"),
            &system,
        ];
        Command::new(&self.shim)
            .args(args)
            .current_dir(folder)
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("DAD_TEST_RECORD", self.record())
            .env("HOME", self.root.path())
            .env("USERPROFILE", self.root.path())
            .env("DOT_AGENT_DECK_STATE_DIR", self.root.path().join("state"))
            .env_remove("NoDefaultCurrentDirectoryInExePath")
            .output()
            .expect("start the shim")
    }

    /// What the agent got, or `None` when it was not started.
    fn got(&self) -> Option<String> {
        std::fs::read_to_string(self.record()).ok()
    }

    /// The agent gets `args`, after those in `before`, and nothing else ran.
    fn assert_arrive(&self, before: &[&str], args: &[&str]) {
        let ran = self.start(args);
        let sent: String = before
            .iter()
            .chain(args)
            .map(|arg| format!("{arg:?}\n"))
            .collect();
        assert_eq!(self.got().as_deref(), Some(sent.as_str()), "{ran:?}");
        assert_eq!(ran.status.code(), Some(0), "{ran:?}");
        self.assert_project_empty();
    }

    fn assert_refused(&self, args: &[&str], why: &str) {
        let refused = self.start(args);
        assert_eq!(self.got(), None, "{refused:?}");
        assert_eq!(refused.status.code(), Some(126), "{refused:?}");
        let said = String::from_utf8_lossy(&refused.stderr);
        assert!(said.contains(why), "{said}");
        self.assert_project_empty();
    }

    /// A part of an argument that ran as a command would have written a file.
    fn assert_project_empty(&self) {
        let left: Vec<_> = std::fs::read_dir(&self.project)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert!(left.is_empty(), "something ran in the project: {left:?}");
    }

    /// Every argument of [`hostile_arguments`] arrives as it was sent.
    fn assert_hostile_arguments_arrive(&self, before: &[&str]) {
        self.assert_all_arrive(before, &hostile_arguments());
    }

    fn assert_all_arrive(&self, before: &[&str], all: &[String]) {
        for some in all.chunks(12) {
            let some: Vec<&str> = some.iter().map(String::as_str).collect();
            self.assert_arrive(before, &some);
        }
    }
}

/// Whether `arg` has a quote with a blank anywhere after it, which a batch file
/// that is not npm's launcher is not given (audit N1, PRD #2828): the deck's
/// own rule, so the test cannot drift from it.
fn quote_then_blank(arg: &str) -> bool {
    use dot_agent_deck::platform::shell::{BatchArgRisk, batch_arg_risk};
    batch_arg_risk(arg) == Some(BatchArgRisk::QuoteThenBlank)
}

/// Every character `cmd.exe` gives a meaning to, alone, inside quotes and after
/// one, and text that writes a file when it runs.
fn hostile_arguments() -> Vec<String> {
    let mut all: Vec<String> = [
        "a&calc",
        r#"x " & calc & " y"#,
        // As those two, without a blank: what a batch file that is not
        // npm's launcher is still given.
        r#"x"&calc&"y"#,
        r#""&echo.hit>ran&""#,
        r#"explain "a & b""#,
        "a&echo.>ran&b",
        r#"" & echo hit > ran & ""#,
        r#"say "hi" | sort > ran"#,
        "https://host/?a=1&b=2",
        "%OS%",
        "!OS!",
        "100%",
        "%%OS%%",
        r"C:\a b\",
        r#"C:\a\"b\\" c\\"#,
        "",
        " ",
        "*",
        "Größe 日本",
    ]
    .map(String::from)
    .to_vec();
    for special in [
        "\"", "&", "|", "<", ">", "^", "(", ")", "%", "!", " ", "\\", "\t",
    ] {
        for shape in [
            "_",
            "a_b",
            "a _ b",
            "\"_",
            "_\"",
            "a \"x _ y\" b",
            "\\_\\",
            "__",
        ] {
            all.push(shape.replace('_', special));
        }
    }
    all
}

/// A batch file that is not npm's, such as another tool's or one the user wrote.
const OTHER: &str = "@echo off\r\n\"%~dp0node_modules\\the agent\\agent.exe\" %*\r\n";

#[test]
fn nothing_in_an_argument_for_a_batch_file_runs() {
    let machine = Machine::new(OTHER);
    let (refused, handed): (Vec<String>, Vec<String>) = hostile_arguments()
        .into_iter()
        .partition(|arg| quote_then_blank(arg));
    machine.assert_all_arrive(&[], &handed);
    assert!(!refused.is_empty());
    for arg in &refused {
        machine.assert_refused(&[arg], "a quote with a blank after it");
    }
}

#[test]
fn nothing_in_an_argument_for_npms_launcher_runs() {
    let program = format!("{NPMS_HEAD}\"%dp0%\\node_modules\\the agent\\agent.exe\"   %*\r\n");
    let machine = Machine::new(&program);
    machine.assert_hostile_arguments_arrive(&[]);
    // What no batch file can be given.
    machine.assert_arrive(&[], &["one\ntwo\r\nthree", &"long ".repeat(4_000)]);

    let machine = Machine::new(&npms_for_node());
    std::fs::copy(agent_program(), machine.tools.join("node.exe")).unwrap();
    let script = machine.tools.join(r"node_modules\the agent\cli.js");
    machine.assert_hostile_arguments_arrive(&[script.to_str().unwrap()]);
}

/// Refused in words, and never started with a part of its arguments. Close to
/// what `cmd.exe` can take, they arrive whole.
#[test]
fn a_batch_file_is_never_given_half_of_the_arguments() {
    let machine = Machine::new(OTHER);
    machine.assert_refused(&["one\ntwo"], "Install the agent with npm");
    machine.assert_refused(&["one\rtwo"], "line break");
    // Audit N1: a program that splits its line as `CommandLineToArgvW` does
    // would read a flag of its own after the quote.
    machine.assert_refused(&["fix it", r#"x" --flag "y"#], "Install the agent with npm");
    machine.assert_refused(&[&"a".repeat(7_600)], "longer");
    machine.assert_refused(&[&"a".repeat(20_000)], "longer");
    // `cmd.exe` gets each of these as the name of a variable, so the limit is
    // on what it gets and not on what the agent does.
    machine.assert_refused(&[&"\"".repeat(600)], "longer");
    machine.assert_refused(&[&"%".repeat(900)], "longer");
    machine.assert_arrive(&[], &[&"\"".repeat(500)]);
    machine.assert_arrive(&[], &[&"%".repeat(740)]);
    for length in [7_000, 7_200, 7_400] {
        let long = "a".repeat(length);
        let ran = machine.start(&[&long]);
        match machine.got() {
            Some(got) => assert_eq!(got, format!("{long:?}\n"), "{length}"),
            None => assert_eq!(ran.status.code(), Some(126), "{length}: {ran:?}"),
        }
    }
}

/// A project that brings a `node` of its own is not where Node comes from, for
/// npm's launcher and for another batch file.
#[test]
fn a_project_cannot_supply_node() {
    let other = "@echo off\r\nnode \"%~dp0node_modules\\the agent\\cli.js\" %*\r\n";
    for launcher in [npms_for_node().as_str(), other] {
        let machine = Machine::new(launcher);
        // Not beside the launcher: on `PATH` alone.
        let nodes = machine.root.path().join("nodes");
        std::fs::create_dir(&nodes).unwrap();
        std::fs::copy(agent_program(), nodes.join("node.exe")).unwrap();
        for name in ["node.cmd", "node.bat"] {
            let theirs = format!("@echo theirs>\"{}\"\r\n", machine.record().display());
            std::fs::write(machine.project.join(name), theirs).unwrap();
        }
        let ran = machine.start(&["go"]);
        let got = machine.got().unwrap_or_else(|| panic!("{ran:?}"));
        assert!(got.contains("cli.js") && got.contains("\"go\""), "{got}");
    }
}

/// An antivirus, a damaged download: the shim says so, and does not end without
/// a word.
#[test]
fn an_agent_that_cannot_be_started_is_reported() {
    let machine = Machine::new(OTHER);
    std::fs::write(machine.tools.join("claude.exe"), "no program").unwrap();
    let ran = machine.start(&["go"]);
    assert_eq!(ran.status.code(), Some(126), "{ran:?}");
    let said = String::from_utf8_lossy(&ran.stderr);
    assert!(said.starts_with("claude: "), "{said:?}");
}

/// In a network folder an agent npm installed works in that folder, and one
/// behind another batch file is refused: `cmd.exe` would run it in
/// `C:\Windows`.
#[test]
fn a_batch_file_does_not_run_in_a_network_folder() {
    for (launcher, runs) in [(npms_for_node(), true), (OTHER.to_string(), false)] {
        let machine = Machine::new(&launcher);
        std::fs::copy(agent_program(), machine.tools.join("node.exe")).unwrap();
        let local = std::fs::canonicalize(&machine.project).unwrap();
        let local = local.to_str().unwrap().trim_start_matches(r"\\?\");
        let (drive, rest) = local.split_once(':').expect("a path with a drive");
        let share = PathBuf::from(format!(r"\\localhost\{drive}${rest}"));
        let ran = machine.start_in(&share, &["go"]);
        assert_eq!(machine.got().is_some(), runs, "{ran:?}");
        if !runs {
            assert_eq!(ran.status.code(), Some(126), "{ran:?}");
            let said = String::from_utf8_lossy(&ran.stderr);
            assert!(
                said.contains("connect the share to a drive letter"),
                "{said}"
            );
        }
    }
}
