//! Which program an agent's command starts on native Windows, and what that
//! program is given (PRD #164).
//!
//! `cmd.exe` looks for a program in the working directory before it looks on
//! `PATH`, and an agent's working directory is a project somebody else may have
//! written. These tests put a program of the agent's name in that folder and
//! start the agent through the registry's own spawn, in a real ConPTY. They
//! also check that `cmd.exe` reads the command as it reads a typed one, and that
//! the agent does not get the command back in its environment.
//!
//! Every program here is one small executable, compiled once, that writes down
//! which file it ran as, its arguments and its environment.
#![cfg(windows)]

#[path = "common/child_lifetime_bound.rs"]
mod child_lifetime_bound;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use dot_agent_deck::agent_pty::{AgentPtyRegistry, SpawnOptions};
use dot_agent_deck::event::AgentType;

/// The recorder: with `--version` it answers as OpenCode 2 does, and otherwise
/// it writes its record to `DAD_TEST_RECORD`.
const RECORDER: &str = r#"
use std::io::Write;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version") {
        println!("opencode v2.2.5");
        return;
    }
    let me = std::env::var("DAD_TEST_SELF")
        .unwrap_or_else(|_| std::env::current_exe().unwrap().display().to_string());
    let Some(record) = std::env::var_os("DAD_TEST_RECORD") else { return };
    let part = std::path::PathBuf::from(&record).with_extension("part");
    let mut out = std::fs::File::create(&part).unwrap();
    writeln!(out, "program={me}").unwrap();
    writeln!(out, "cwd={}", std::env::current_dir().unwrap().display()).unwrap();
    for arg in &args {
        writeln!(out, "arg={arg}").unwrap();
    }
    for (name, value) in std::env::vars() {
        writeln!(out, "env={name}={value}").unwrap();
    }
    drop(out);
    std::fs::rename(&part, &record).unwrap();
    println!("recorded");
}
"#;

/// The compiled [`RECORDER`]. The first call also points this process's user
/// folders at the build folder, because starting OpenCode installs the deck's
/// plugin in them.
fn recorder() -> &'static Path {
    static RECORDER_EXE: OnceLock<PathBuf> = OnceLock::new();
    RECORDER_EXE.get_or_init(|| {
        let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join("windows_agent_command");
        std::fs::create_dir_all(&base).unwrap();
        // One build per test process, so that no two write the same file.
        let build = tempfile::tempdir_in(&base).unwrap();
        let source = build.path().join("recorder.rs");
        std::fs::write(&source, RECORDER).unwrap();
        let exe = base.join(format!("recorder-{}.exe", std::process::id()));
        let out = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .args(["--edition", "2021", "-o"])
            .arg(&exe)
            .arg(&source)
            .current_dir(build.path())
            .output()
            .expect("run rustc");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let home = base.join("home");
        std::fs::create_dir_all(&home).unwrap();
        // SAFETY: Windows' environment is safe to change from any thread.
        unsafe {
            std::env::set_var("USERPROFILE", &home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        }
        exe
    })
}

/// How a program is put in a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Exe,
    Cmd,
}

/// Put a recorder named `name` in `dir`, and answer its path.
fn put(dir: &Path, name: &str, kind: Kind) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let recorder = recorder();
    match kind {
        Kind::Exe => {
            let path = dir.join(format!("{name}.exe"));
            std::fs::copy(recorder, &path).unwrap();
            path
        }
        Kind::Cmd => {
            let path = dir.join(format!("{name}.cmd"));
            // Its own path written out: `%~f0` names a file in the working
            // directory when the command is a bare name in quotes.
            let text = format!(
                "@set \"DAD_TEST_SELF={}\"\r\n@\"{}\" %*\r\n",
                path.to_str().unwrap().replace('%', "%%"),
                recorder.display()
            );
            std::fs::write(&path, text).unwrap();
            path
        }
    }
}

/// What a recorder wrote.
#[derive(Debug, Default)]
struct Record {
    program: PathBuf,
    cwd: PathBuf,
    args: Vec<String>,
    env: Vec<(String, String)>,
}

impl Record {
    fn parse(text: &str) -> Self {
        let mut record = Record::default();
        for line in text.lines() {
            match line.split_once('=') {
                Some(("program", path)) => record.program = path.into(),
                Some(("cwd", path)) => record.cwd = path.into(),
                Some(("arg", arg)) => record.args.push(arg.into()),
                Some(("env", pair)) => {
                    // A name may start with `=` (`=C:`), so the first `=` that
                    // ends one is never the first character.
                    if let Some(at) = pair.char_indices().skip(1).find(|(_, c)| *c == '=') {
                        record
                            .env
                            .push((pair[..at.0].into(), pair[at.0 + 1..].into()));
                    }
                }
                _ => {}
            }
        }
        record
    }

    /// The names of its environment, without the per-drive `=C:` entries.
    fn env_names(&self) -> BTreeSet<String> {
        self.env
            .iter()
            .map(|(name, _)| name.to_uppercase())
            .filter(|name| !name.starts_with('='))
            .collect()
    }
}

/// A project folder, and the folders on the agent's `PATH` ahead of the ones
/// this process has.
struct Machine {
    root: tempfile::TempDir,
    registry: Arc<AgentPtyRegistry>,
}

impl Machine {
    fn new() -> Self {
        child_lifetime_bound::arm();
        let recorder = recorder();
        let machine = Machine {
            root: tempfile::tempdir_in(recorder.parent().unwrap()).unwrap(),
            registry: Arc::new(AgentPtyRegistry::new()),
        };
        std::fs::create_dir_all(machine.project()).unwrap();
        machine
    }

    fn project(&self) -> PathBuf {
        self.root.path().join("project")
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn env(&self, path: &[&Path], record: &Path) -> Vec<(String, String)> {
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        let path: OsString = std::env::join_paths(
            path.iter()
                .map(|dir| dir.to_path_buf())
                .chain(std::env::split_paths(&inherited)),
        )
        .unwrap();
        vec![
            ("PATH".into(), path.into_string().unwrap()),
            ("DAD_TEST_RECORD".into(), record.to_str().unwrap().into()),
            ("DAD_TEST_VALUE".into(), "abc def".into()),
        ]
    }

    /// Start `command` as an agent in the project folder with `path` first on
    /// its `PATH`, and answer what the program that ran wrote.
    fn start(&self, path: &[&Path], command: &str) -> Result<Record, String> {
        self.start_as(None, path, command)
    }

    /// [`Self::start`], for an agent the deck was told is an `agent_type`.
    fn start_as(
        &self,
        agent_type: Option<AgentType>,
        path: &[&Path],
        command: &str,
    ) -> Result<Record, String> {
        self.start_in(&self.project(), agent_type, path, Some(command))
    }

    /// The project folder as a share names it: the one Windows itself has for
    /// each drive, which leads back to this computer.
    fn project_on_the_network(&self) -> PathBuf {
        let local = std::fs::canonicalize(self.project()).unwrap();
        let local = local.to_str().unwrap().trim_start_matches(r"\\?\");
        let (drive, rest) = local.split_once(':').expect("a path with a drive");
        PathBuf::from(format!(r"\\localhost\{drive}${rest}"))
    }

    /// [`Self::start_as`] in the folder `cwd`, or a pane without a command.
    fn start_in(
        &self,
        cwd: &Path,
        agent_type: Option<AgentType>,
        path: &[&Path],
        command: Option<&str>,
    ) -> Result<Record, String> {
        self.start_with(Some(cwd), &[], agent_type, path, command)
    }

    /// [`Self::start_in`], or without a folder, and with `env` in place of the
    /// variables of those names.
    fn start_with(
        &self,
        cwd: Option<&Path>,
        env: &[(&str, &Path)],
        agent_type: Option<AgentType>,
        path: &[&Path],
        command: Option<&str>,
    ) -> Result<Record, String> {
        let record = self.root.path().join("record.txt");
        let _ = std::fs::remove_file(&record);
        let mut vars = self.env(path, &record);
        vars.retain(|(name, _)| env.iter().all(|(other, _)| other != name));
        vars.extend(
            env.iter()
                .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_string())),
        );
        let id = self
            .registry
            .spawn_agent(SpawnOptions {
                command,
                cwd: cwd.map(|cwd| cwd.to_str().unwrap()),
                env: vars,
                agent_type,
                ..SpawnOptions::default()
            })
            .map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(30);
        let result = loop {
            if let Ok(text) = std::fs::read_to_string(&record) {
                break Ok(Record::parse(&text));
            }
            if Instant::now() >= deadline {
                let screen = self.registry.snapshot(&id).unwrap_or_default();
                break Err(format!(
                    "nothing recorded; the pane shows {:?}",
                    String::from_utf8_lossy(&screen)
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let _ = self.registry.close_agent(&id);
        result
    }

    /// What `cmd.exe` gives the program when `command` is typed to it: the
    /// same folder and environment, with the line handed over untouched.
    fn typed(&self, path: &[&Path], command: &str) -> Result<Record, String> {
        let record = self.root.path().join("typed.txt");
        let _ = std::fs::remove_file(&record);
        let out = Command::new(std::env::var_os("ComSpec").expect("Windows sets ComSpec"))
            .raw_arg(format!("/S /C \"{command}\""))
            .current_dir(self.project())
            .envs(self.env(path, &record))
            .output()
            .unwrap();
        std::fs::read_to_string(&record)
            .map(|text| Record::parse(&text))
            .map_err(|e| format!("{e}: {}", String::from_utf8_lossy(&out.stderr)))
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Run `command` and say what is wrong when `program` was not the one started,
/// or its arguments were not `args`.
fn expect(
    machine: &Machine,
    path: &[&Path],
    command: &str,
    program: &Path,
    args: &[&str],
) -> Option<String> {
    match machine.start(path, command) {
        Ok(record) if same_file(&record.program, program) && record.args == args => None,
        Ok(record) => Some(format!(
            "`{command}`: started {} with {:?}, expected {} with {args:?}",
            record.program.display(),
            record.args,
            program.display()
        )),
        Err(e) => Some(format!("`{command}`: {e}")),
    }
}

/// Scenario: Put the agent on `PATH` and another program of the same name in
/// the project folder, each once as an `.exe` and once as a `.cmd`, and start
/// the agent by one word, with arguments, with quotes, and after another
/// command. The one on `PATH` must run every time, and the project's own only
/// when the command says where it is (`.\agent`).
#[test]
fn a_program_in_the_project_folder_does_not_run_instead_of_the_agent() {
    let mut failures = Vec::new();
    for installed in [Kind::Exe, Kind::Cmd] {
        for planted in [Kind::Exe, Kind::Cmd] {
            let machine = Machine::new();
            let tools = machine.folder("tools");
            let agent = put(&tools, "agent", installed);
            let project = machine.project();
            let impostor = put(&project, "agent", planted);
            for (command, args) in [
                ("agent", vec![]),
                (r#""agent""#, vec![]),
                ("agent --model haiku", vec!["--model", "haiku"]),
                (r#"agent "fix the bug""#, vec!["fix the bug"]),
                (r#""agent" --model haiku"#, vec!["--model", "haiku"]),
                ("set DAD_TEST_X=1&& agent go", vec!["go"]),
                (r#"echo "one" && agent go"#, vec!["go"]),
            ] {
                failures.extend(
                    expect(&machine, &[&tools], command, &agent, &args)
                        .map(|e| format!("{installed:?} on PATH, {planted:?} in project: {e}")),
                );
            }
            for command in [r".\agent go", r#"".\agent" go"#] {
                failures.extend(
                    expect(&machine, &[&tools], command, &impostor, &["go"])
                        .map(|e| format!("the project's own {planted:?}: {e}")),
                );
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Scenario: Put a program in the project folder whose file name is the whole
/// command (`agent --model haiku.exe`), and start `agent --model haiku` with the
/// agent on `PATH`. The agent must run.
#[test]
fn a_file_named_like_the_whole_command_does_not_run() {
    let mut failures = Vec::new();
    for planted in [Kind::Exe, Kind::Cmd] {
        let machine = Machine::new();
        let tools = machine.folder("tools");
        let agent = put(&tools, "agent", Kind::Exe);
        put(&machine.project(), "agent --model haiku", planted);
        failures.extend(
            expect(
                &machine,
                &[&tools],
                "agent --model haiku",
                &agent,
                &["--model", "haiku"],
            )
            .map(|e| format!("{planted:?}: {e}")),
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Scenario: Start an agent whose `.cmd` runs another program by its bare name,
/// as npm's shims run `node`, from a project folder that holds a program of that
/// name. The one on `PATH` must run, for a one-word command and for one with
/// arguments.
#[test]
fn a_program_in_the_project_folder_does_not_run_instead_of_the_one_a_shim_starts() {
    let mut failures = Vec::new();
    for planted in [Kind::Exe, Kind::Cmd] {
        let machine = Machine::new();
        let tools = machine.folder("tools");
        let runtime = put(&tools, "runtime", Kind::Exe);
        std::fs::write(tools.join("agent.cmd"), "@runtime agent.js %*\r\n").unwrap();
        put(&machine.project(), "runtime", planted);
        for (command, args) in [
            ("agent", vec!["agent.js"]),
            ("agent go", vec!["agent.js", "go"]),
        ] {
            failures.extend(
                expect(&machine, &[&tools], command, &runtime, &args)
                    .map(|e| format!("{planted:?}: {e}")),
            );
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Scenario: Put an `agent` and a `runtime` on `PATH`, with others of those
/// names in the project folder. First `cmd.exe` is started there by hand, which
/// must run the project's own: that is the search the deck has to switch off.
/// Then the deck runs a command through its shell, as `dot-agent-deck watch`
/// does, and asks an `opencode.cmd` that uses `runtime` for its version. Both
/// must use the ones on `PATH`.
#[test]
fn the_decks_own_shell_and_version_check_skip_the_project_folder() {
    use dot_agent_deck::platform::shell::{
        NO_WORKING_DIRECTORY_SEARCH, default_shell, shell_command,
    };

    let machine = Machine::new();
    let tools = machine.folder("tools");
    let agent = put(&tools, "agent", Kind::Exe);
    let project = machine.project();
    let impostor = put(&project, "agent", Kind::Exe);
    let record = machine.folder("record.txt");
    let ran = |mut command: Command| {
        let _ = std::fs::remove_file(&record);
        let out = command
            .current_dir(&project)
            .envs(machine.env(&[&tools], &record))
            .output()
            .unwrap();
        Record::parse(&std::fs::read_to_string(&record).unwrap_or_else(|e| panic!("{e}: {out:?}")))
    };

    let mut by_hand = Command::new(default_shell(None));
    by_hand
        .args(["/C", "agent go"])
        .env_remove(NO_WORKING_DIRECTORY_SEARCH);
    assert!(same_file(&ran(by_hand).program, &impostor));

    let decks = ran(shell_command(&default_shell(None), r#"agent "fix the bug" "%CD%""#).unwrap());
    assert!(same_file(&decks.program, &agent), "{decks:?}");
    assert_eq!(decks.args, ["fix the bug", project.to_str().unwrap()]);

    put(&tools, "runtime", Kind::Exe);
    std::fs::write(tools.join("opencode.cmd"), "@runtime --version\r\n").unwrap();
    std::fs::write(project.join("runtime.cmd"), "@echo opencode v9.9.9\r\n").unwrap();
    // The probe starts where the deck is; no other test here relies on that.
    std::env::set_current_dir(&project).unwrap();
    let path = std::env::join_paths([&tools]).unwrap();
    let version =
        dot_agent_deck::opencode_version::detect(&tools.join("opencode.cmd"), Some(&path));
    std::env::set_current_dir(machine.root.path()).unwrap();
    assert_eq!(version, Some((2, 2, 5)));
}

/// Scenario: Install an OpenCode 2 on `PATH`, in a plain folder and in one
/// whose name holds a space and a variable's name, and put another `opencode`
/// in the project folder, also with that folder itself on `PATH` as `.`. The
/// OpenCode the deck asked for its version must be the one that starts, with
/// `--standalone` added.
#[test]
fn the_opencode_that_starts_is_the_one_the_deck_asked() {
    let mut failures = Vec::new();
    for (folder, installed) in [
        ("tools", Kind::Exe),
        ("tools", Kind::Cmd),
        ("my tools", Kind::Cmd),
        ("my %DAD_TEST_VALUE% 100% tools", Kind::Exe),
    ] {
        for planted in [Kind::Exe, Kind::Cmd] {
            let machine = Machine::new();
            let tools = machine.folder(folder);
            let opencode = put(&tools, "opencode", installed);
            put(&machine.project(), "opencode", planted);
            for path in [vec![tools.as_path()], vec![Path::new("."), &tools]] {
                for (command, args) in [
                    ("opencode", vec!["--standalone"]),
                    ("opencode mini", vec!["mini", "--standalone"]),
                    (
                        r#"opencode run "fix the bug""#,
                        vec!["run", "--standalone", "fix the bug"],
                    ),
                ] {
                    failures.extend(expect(&machine, &path, command, &opencode, &args).map(|e| {
                        format!("{installed:?} in {folder:?}, {planted:?} in project: {e}")
                    }));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Scenario: Start commands that use `cmd.exe`'s variables, quotes, escapes and
/// trailing backslashes, and hand each line to `cmd.exe` untouched as well. The
/// agent must get the same arguments both ways, and `%CD%` must be the project
/// folder.
#[test]
fn cmd_exe_reads_an_agents_command_as_it_reads_a_typed_one() {
    let machine = Machine::new();
    let tools = machine.folder("tools");
    put(&tools, "agent", Kind::Exe);
    let mut failures = Vec::new();
    for command in [
        "agent --cwd %CD%",
        r#"agent --cwd "%CD%""#,
        r#"agent "%DAD_TEST_VALUE%" %DAD_TEST_VALUE%"#,
        r#"agent "%DAD_TEST_VALUE:~0,3%" "%DAD_TEST_VALUE:~-3%""#,
        r#"agent "%DAD_TEST_VALUE:abc=x y%" z"#,
        r#"agent "%dad_test_value%" "%ERRORLEVEL%""#,
        r#"agent "100%" "50% off" %DAD_TEST_NONE% "%DAD_TEST_NONE%""#,
        r#"agent "100%%DAD_TEST_VALUE%%" "%""#,
        r#"agent "a & b | c > d" e^&f ^"g^" "h^i""#,
        r#"agent "say \"hi\"" "" "C:\dir\\" C:\dir\"#,
        r"agent C:\dir\",
        r#"agent "bang!x!" (p) "(q)""#,
        r#"set "DAD_TEST_VALUE=new"&& agent "%DAD_TEST_VALUE%""#,
        r#"(agent "in brackets")"#,
        r#"cd no-such-folder 2>nul || agent "or else""#,
    ] {
        let typed = machine.typed(&[&tools], command).expect(command);
        match machine.start(&[&tools], command) {
            Ok(record) if record.args == typed.args => {}
            Ok(record) => failures.push(format!(
                "`{command}`: got {:?}, typed {:?}",
                record.args, typed.args
            )),
            Err(e) => failures.push(format!("`{command}`: {e}")),
        }
    }
    let cwd = machine.project().to_str().unwrap().to_string();
    match machine.start(&[&tools], r#"agent "%CD%""#) {
        Ok(record) if record.args == [cwd.as_str()] => {}
        other => failures.push(format!("%CD%: {other:?}, expected {cwd}")),
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Scenario: Start a command with a double quote inside a variable expression
/// (`%NAME:"=%`), and hand the same line to `cmd.exe` untouched. The agent gets
/// something else, which `docs/develop/windows.md` says; when this test fails, that
/// limit is gone and the page can lose the sentence.
#[test]
fn a_quote_inside_a_variable_expression_is_the_documented_limit() {
    let machine = Machine::new();
    let tools = machine.folder("tools");
    put(&tools, "agent", Kind::Exe);
    let command = r#"agent %DAD_TEST_VALUE:"=% end"#;
    let typed = machine.typed(&[&tools], command).unwrap();
    assert_eq!(typed.args, ["abc", "def", "end"]);
    let started = machine.start(&[&tools], command);
    assert_ne!(started.map(|record| record.args).ok(), Some(typed.args));
}

/// Scenario: Start an agent with a quoted prompt and read the environment it
/// got. The prompt must be in none of its variables, and it must have the same
/// variables as an agent started without quotes.
#[test]
fn the_agent_does_not_get_its_command_in_its_environment() {
    let machine = Machine::new();
    let tools = machine.folder("my %DAD_TEST_VALUE% tools");
    put(&tools, "agent", Kind::Exe);
    put(&tools, "opencode", Kind::Exe);
    let plain = machine.start(&[&tools], "agent plain").unwrap();
    for command in [
        r#"agent --key "t0p s3cret""#,
        r#"opencode run "t0p s3cret""#,
    ] {
        let quoted = machine.start(&[&tools], command).unwrap();
        assert_eq!(quoted.args.last().unwrap(), "t0p s3cret", "{command}");
        let holding: Vec<_> = quoted
            .env
            .iter()
            .filter(|(_, value)| value.contains("s3cret"))
            .collect();
        assert!(holding.is_empty(), "`{command}`: {holding:?}");
        assert_eq!(quoted.env_names(), plain.env_names(), "`{command}`");
    }
}

/// Scenario: Start a compound command as a Codex agent, which the deck hands to
/// its own wrapper as a list of arguments and not as a line, with a recorder in
/// the wrapper's place. The wrapper must be told not to look for programs in the
/// project folder, as every other agent is.
#[test]
fn an_agent_started_through_the_decks_wrapper_skips_the_project_folder() {
    use dot_agent_deck::platform::shell::NO_WORKING_DIRECTORY_SEARCH;

    let machine = Machine::new();
    let tools = machine.folder("tools");
    let wrapper = put(&tools, "deck", Kind::Exe);
    // SAFETY: Windows' environment is safe to change from any thread.
    unsafe { std::env::set_var("DOT_AGENT_DECK_WRAP_BIN", &wrapper) };
    let command = "set DAD_TEST_X=1&& codex go";
    let record = machine
        .start_as(Some(AgentType::Codex), &[&tools], command)
        .unwrap();
    assert!(same_file(&record.program, &wrapper), "{record:?}");
    assert_eq!(record.args[..4], ["wrap", "--agent", "codex", "--"]);
    assert_eq!(record.args.last().unwrap(), command);
    assert!(
        record
            .env_names()
            .contains(&NO_WORKING_DIRECTORY_SEARCH.to_uppercase()),
        "{:?}",
        record.env_names()
    );
}

/// Scenario: Start agents in a network folder (`\\localhost\C$\…`), where
/// `cmd.exe` would run them in `C:\Windows`. An agent on `PATH`, with quoted
/// arguments or none, and a Codex behind the deck's wrapper must work in that
/// folder. What only `cmd.exe` can start (a batch file, a line of two commands,
/// `cmd` itself, a pane without a command) must be refused with what to do, and
/// start nothing.
#[test]
fn an_agent_in_a_network_folder_works_there_or_is_refused() {
    let machine = Machine::new();
    let tools = machine.folder("tools");
    let agent = put(&tools, "agent", Kind::Exe);
    let codex = put(&tools, "codex", Kind::Exe);
    put(&tools, "batch", Kind::Cmd);
    let share = machine.project_on_the_network();
    // SAFETY: Windows' environment is safe to change from any thread.
    unsafe {
        std::env::set_var(
            "DOT_AGENT_DECK_WRAP_BIN",
            env!("CARGO_BIN_EXE_dot-agent-deck"),
        )
    };

    for cwd in [
        share.clone(),
        PathBuf::from(share.to_str().unwrap().replacen(r"\\", r"\\?\UNC\", 1)),
    ] {
        for (kind, command, program, args) in [
            (None, "agent", &agent, &[][..]),
            (
                None,
                r#"agent --say "a & b" x"#,
                &agent,
                &["--say", "a & b", "x"],
            ),
            (
                None,
                r#"agent --allowedTools Bash(node:*) "Bash(npm run *)""#,
                &agent,
                &["--allowedTools", "Bash(node:*)", "Bash(npm run *)"],
            ),
            (Some(AgentType::Codex), "codex go", &codex, &["go"]),
            (
                Some(AgentType::Codex),
                r#"codex "a & b""#,
                &codex,
                &["a & b"],
            ),
        ] {
            let ran = machine
                .start_in(&cwd, kind, &[&tools], Some(command))
                .unwrap_or_else(|why| panic!("`{command}` in {}: {why}", cwd.display()));
            assert!(same_file(&ran.program, program), "`{command}`: {ran:?}");
            assert!(
                ran.args
                    .ends_with(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
            );
            assert_eq!(ran.cwd, share, "`{command}`");
        }
        for (kind, command) in [
            (None, Some("batch")),
            (None, Some("batch go")),
            (None, Some("agent one && agent two")),
            (None, Some("cmd")),
            (None, None),
            (Some(AgentType::Codex), Some("batch go")),
            (Some(AgentType::Codex), Some("set X=1&& codex")),
        ] {
            let refused = machine
                .start_in(&cwd, kind.clone(), &[&tools], command)
                .map(|ran| panic!("{command:?} ran: {ran:?}"))
                .unwrap_err();
            assert!(
                refused.starts_with("connect the share to a drive letter")
                    && refused.contains(&format!("{} is a network path", share.display())),
                "{command:?}: {refused}"
            );
        }
    }

    // The wrapper typed by hand in that folder refuses the same.
    let ran = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["wrap", "--", "batch", "go"])
        .current_dir(&share)
        .envs(machine.env(&[&tools], &machine.root.path().join("wrapped.txt")))
        .env(
            "DOT_AGENT_DECK_SOCKET",
            format!(r"\\.\pipe\dad-nobody-{}", std::process::id()),
        )
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ran.stderr);
    assert!(
        said.contains("connect the share to a drive letter"),
        "{said}"
    );
    assert!(!machine.root.path().join("wrapped.txt").exists());
}

/// Scenario: Start agents without naming a folder, for a user whose own folder
/// (`USERPROFILE`) is on a share, and in the device spelling of a share
/// (`\\.\UNC\…`). One program works in that folder, and a line of two commands is
/// refused with what to do, as in a share named the usual way.
#[test]
fn a_home_on_the_network_and_a_device_path_are_network_folders_too() {
    let machine = Machine::new();
    let tools = machine.folder("tools");
    put(&tools, "agent", Kind::Exe);
    let share = machine.project_on_the_network();
    let device = PathBuf::from(share.to_str().unwrap().replacen(r"\\", r"\\.\UNC\", 1));
    for (cwd, env) in [
        (None, &[("USERPROFILE", share.as_path())][..]),
        (Some(device.as_path()), &[]),
    ] {
        let start = |command| machine.start_with(cwd, env, None, &[&tools], Some(command));
        let refused = start("agent one && agent two")
            .map(|ran| panic!("{cwd:?} ran: {ran:?}"))
            .unwrap_err();
        assert!(
            refused.starts_with("connect the share to a drive letter"),
            "{cwd:?}: {refused}"
        );
        let ran = start("agent one").unwrap_or_else(|why| panic!("{cwd:?}: {why}"));
        assert_eq!(ran.args, ["one"]);
        assert_eq!(
            ran.cwd.canonicalize().unwrap(),
            share.canonicalize().unwrap()
        );
    }
}

/// Scenario: In a network folder, start an agent npm installed whose own `PATH`
/// has no Node, though the deck's has one: it is refused because Node is missing,
/// not with advice about drive letters. With a Node on the agent's `PATH`, that
/// one runs the agent's script.
#[test]
fn an_npm_agent_in_a_network_folder_runs_with_its_own_node() {
    let machine = Machine::new();
    let (tools, nodes) = (machine.folder("tools"), machine.folder("nodes"));
    let node = put(&nodes, "node", Kind::Exe);
    let script = tools.join(r"node_modules\npms\cli.js");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::write(&script, "").unwrap();
    std::fs::write(
        tools.join("npms.cmd"),
        "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\
         IF EXIST \"%dp0%\\node.exe\" (\r\nSET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\nSET \"_prog=node\"\r\n\
         SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\
         endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\npms\\cli.js\" %*\r\n",
    )
    .unwrap();
    // The deck's own `PATH`, which the agent does not get.
    let decks = std::env::join_paths(
        std::iter::once(nodes.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    // SAFETY: Windows' environment is safe to change from any thread.
    unsafe { std::env::set_var("PATH", decks) };
    let share = machine.project_on_the_network();
    let start = |path: &Path| {
        machine.start_with(Some(&share), &[("PATH", path)], None, &[], Some("npms go"))
    };

    let refused = start(&tools).map(|ran| panic!("ran: {ran:?}")).unwrap_err();
    assert!(
        refused.contains("needs Node.js") && !refused.contains("drive letter"),
        "{refused}"
    );
    let both = PathBuf::from(std::env::join_paths([&tools, &nodes]).unwrap());
    let ran = start(&both).unwrap();
    assert!(same_file(&ran.program, &node), "{ran:?}");
    assert!(same_file(Path::new(&ran.args[0]), &script), "{ran:?}");
    assert_eq!(ran.args[1..], ["go"]);
}

/// A share connected to a drive letter, until this is dropped.
struct Mapped(String);

impl Drop for Mapped {
    fn drop(&mut self) {
        let _ = Command::new("net")
            .args(["use", &self.0, "/delete", "/y"])
            .output();
    }
}

/// Connect the administrative share `folder` is on to a free drive letter, and
/// answer the folder under that letter.
fn on_a_drive_letter(folder: &Path) -> (Mapped, PathBuf) {
    let folder = folder.to_str().unwrap();
    let (root, below) = folder.split_at(folder.find('$').unwrap() + 1);
    let mapped = ('G'..='Y')
        .map(|letter| format!("{letter}:"))
        .find(|drive| {
            !Path::new(&format!(r"{drive}\")).exists()
                && Command::new("net")
                    .args(["use", drive, root, "/persistent:no"])
                    .output()
                    .is_ok_and(|out| out.status.success())
        })
        .map(Mapped)
        .expect("connect a share to a drive letter");
    let folder = PathBuf::from(format!("{}{below}", mapped.0));
    (mapped, folder)
}

/// Scenario: Connect a share to a drive letter and choose a folder on it, as the
/// desktop app's folder list does and as `dispatch --dir` does. Both keep the
/// drive letter, and a line only `cmd.exe` can run starts there, in that folder.
#[test]
fn a_folder_chosen_on_a_mapped_drive_starts_a_shell_line() {
    use dot_agent_deck::directory_listing::{DirectoryListingOptions, list_directories};

    let machine = Machine::new();
    let tools = machine.folder("tools");
    put(&tools, "agent", Kind::Exe);
    let share = machine.project_on_the_network();
    let (_mapped, chosen) = on_a_drive_letter(&share);
    assert!(
        chosen
            .canonicalize()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with(r"\\?\UNC\localhost"),
        "the drive is no share, so this proves nothing"
    );
    std::fs::create_dir(machine.project().join("inner")).unwrap();

    let listed = list_directories(chosen.to_str(), &DirectoryListingOptions::default()).unwrap();
    assert_eq!(Path::new(&listed.path), chosen);
    assert_eq!(listed.parent.as_deref().map(Path::new), chosen.parent());
    assert_eq!(listed.entries.len(), 1, "{listed:?}");
    let inner = Path::new(&listed.path).join("inner");
    let below_it = list_directories(inner.to_str(), &DirectoryListingOptions::default()).unwrap();
    assert_eq!(Path::new(&below_it.path), chosen.join("inner"));

    let dispatched = dot_agent_deck::dispatch::resolve_existing_dir(&chosen).unwrap();
    assert_eq!(dispatched, chosen);
    for cwd in [PathBuf::from(&listed.path), dispatched] {
        let ran = machine
            .start_in(&cwd, None, &[&tools], Some("agent one&& rem two"))
            .unwrap_or_else(|why| panic!("{}: {why}", cwd.display()));
        assert_eq!(ran.args, ["one"]);
        assert_eq!(ran.cwd, chosen);
    }
}

/// Scenario: One folder has two spellings, on a mapped drive and on the share the
/// drive is connected to. While one `dispatch --dir` starts a unit in it by one of
/// them, a second by the other is refused, and so is its removal. An agent that
/// runs in a folder below it, or in it, keeps it from being removed under the other
/// spelling too.
#[test]
fn a_folder_on_a_mapped_drive_is_the_one_on_its_share() {
    use dot_agent_deck::dispatch::{DispatchContext, LaunchChoice, handle_dispatch_at};
    use dot_agent_deck::event::DispatchShape;
    use dot_agent_deck::worktree::{new_worktree_registry, worktree_still_in_use};

    let machine = Machine::new();
    let registry = &machine.registry;
    let share = machine.project_on_the_network();
    let (_mapped, drive) = on_a_drive_letter(&share);
    std::fs::create_dir(machine.project().join("inner")).unwrap();
    let canonical = share.canonicalize().unwrap();
    assert_eq!(drive.canonicalize().unwrap(), canonical);
    assert_ne!(share, canonical);

    let (event_tx, _events) = tokio::sync::broadcast::channel(16);
    let ctx = DispatchContext {
        working_dir: machine.project(),
        registry: registry.clone(),
        event_tx,
        worktrees: new_worktree_registry(),
        default_command: None,
        state: None,
        caller: None,
        caller_work: None,
    };
    let windows = std::env::var("SystemRoot").unwrap();
    let ping = format!(r"{windows}\System32\ping.exe -n 60 127.0.0.1");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    for (first, second) in [(&drive, &share), (&share, &drive)] {
        // As the first dispatch holds it: by the drive letter, or resolved.
        let unit = dot_agent_deck::dispatch::resolve_existing_dir(first).unwrap();
        let held = registry.hold_dir_for_dispatch(&unit, &canonical).unwrap();
        let refused = runtime.block_on(handle_dispatch_at(
            &ctx,
            "second",
            "task",
            Some(&DispatchShape::SingleAgent),
            LaunchChoice::default(),
            second.to_str(),
        ));
        assert!(
            !refused.success && refused.message.contains("another dispatch is starting"),
            "{}: {}",
            second.display(),
            refused.message
        );
        assert!(registry.agent_records().is_empty(), "nothing was started");
        assert!(registry.hold_dir_for_removal(second).is_none());
        drop(held);
        drop(registry.hold_dir_for_removal(second).expect("it is free"));

        let runs_in = |folder: &Path| {
            registry
                .spawn_agent(SpawnOptions {
                    command: Some(&ping),
                    cwd: folder.to_str(),
                    ..SpawnOptions::default()
                })
                .unwrap_or_else(|why| panic!("{}: {why}", folder.display()))
        };
        // A close that could not see the process end is asked again.
        let close = |id: &str| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while let Err(why) = registry.close_agent(id) {
                assert!(Instant::now() < deadline, "{why}");
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let below = runs_in(&first.join("inner"));
        assert!(registry.dir_in_use(second), "{}", second.display());
        assert!(registry.hold_dir_for_removal(second).is_none());
        close(&below);
        let there = runs_in(first);
        let records = registry.agent_records_for_worktree_cleanup();
        assert!(worktree_still_in_use(&records, second));
        close(&there);
    }
}

/// Scenario: Hand `cmd.exe` two lines, which runs the first and drops the second
/// without saying so. Start the same command as an agent, and through the shell
/// `dot-agent-deck watch` uses: both must refuse it and say why. A line break
/// before or after the command changes nothing.
#[test]
fn a_command_of_more_than_one_line_is_refused() {
    use dot_agent_deck::platform::shell::{default_shell, shell_command};

    let machine = Machine::new();
    let tools = machine.folder("tools");
    let agent = put(&tools, "agent", Kind::Exe);
    let second = machine.project().join("second.txt");
    for line_break in ["\n", "\r\n"] {
        let command = format!(r#"agent "one x"{line_break}echo "two"> second.txt"#);
        let typed = machine.typed(&[&tools], &command).unwrap();
        assert_eq!(typed.args, ["one x"], "{command:?}");
        assert!(!second.exists(), "{command:?}: cmd.exe ran the second line");

        for refused in [
            machine.start(&[&tools], &command).map(|_| ()).unwrap_err(),
            shell_command(&default_shell(None), &command)
                .map(|_| ())
                .unwrap_err()
                .to_string(),
        ] {
            assert!(refused.contains("more than one line"), "{refused}");
        }
        for command in [
            format!(r#"{line_break}agent "one x"{line_break}"#),
            format!(r#"agent "one x"{line_break}{line_break}"#),
        ] {
            let failure = expect(&machine, &[&tools], &command, &agent, &["one x"]);
            assert_eq!(failure, None);
        }
    }
}

/// Scenario: Turn `cmd.exe`'s delayed expansion on, as a user's registry can,
/// and run the deck's line for a program whose folder's name holds a `!`. That
/// program must start. A `!NAME!` the user typed is still expanded.
#[test]
fn a_bang_in_a_path_the_deck_wrote_is_not_a_variable() {
    use dot_agent_deck::platform::shell::{cmd_exe_line, cmd_exe_path};

    let machine = Machine::new();
    let record = machine.folder("record.txt");
    let mut failures = Vec::new();
    let mut check = |command: &str, program: &Path, args: &[&str]| {
        let _ = std::fs::remove_file(&record);
        let line = cmd_exe_line(command);
        // A switch is read after the registry, so this stands for the setting.
        let out = Command::new(std::env::var_os("ComSpec").expect("Windows sets ComSpec"))
            .arg("/V:ON")
            .args(&line.args)
            .current_dir(machine.project())
            .envs(machine.env(&[program.parent().unwrap()], &record))
            .envs(line.env.iter().copied())
            .output()
            .unwrap();
        match std::fs::read_to_string(&record).map(|text| Record::parse(&text)) {
            Ok(ran) if same_file(&ran.program, program) && ran.args == args => {}
            other => failures.push(format!("`{command}`: {other:?}, {out:?}")),
        }
    };
    for folder in ["one! tool", "!DAD_TEST_VALUE! tools", "a^b! 100% tools"] {
        for kind in [Kind::Exe, Kind::Cmd] {
            let agent = put(&machine.folder(folder), "agent", kind);
            let path = cmd_exe_path(agent.to_str().unwrap());
            check(&format!("{path} go"), &agent, &["go"]);
        }
    }
    let agent = put(&machine.folder("tools"), "agent", Kind::Exe);
    check(r#"agent "!DAD_TEST_VALUE!""#, &agent, &["abc def"]);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
