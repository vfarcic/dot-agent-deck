//! What the deck installs for Claude Code's hooks on native Windows, run the
//! way Claude Code runs it there (PRD #164).
//!
//! Claude Code's hooks reference (<https://code.claude.com/docs/en/hooks.md>,
//! "Exec form and shell form"): a handler with `args` is spawned directly, with
//! no shell; one without is a string for Git Bash, or for PowerShell when Git
//! Bash isn't installed. Neither shell reads the `cmd.exe` quoting the deck
//! used to write, so no status reached the deck from a Claude Code with Git for
//! Windows. [`run_as_claude_code`] is that rule, with Node standing in for
//! Claude Code's own spawn, and the built `dot-agent-deck.exe` runs as the hook
//! against a named pipe this test serves.
//!
//! Codex's hooks run here too, the way Codex runs them ([`run_as_codex`],
//! PRD #2829).
#![cfg(windows)]

#[path = "../src/test_temp.rs"]
mod test_temp;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dot_agent_deck::hooks_manage::{ClaudeHookGates, install_to_with_gates};
use dot_agent_deck::platform::ipc::IpcListener;
use serde_json::Value;
use tokio::io::AsyncReadExt as _;

/// Folder names an installed deck can sit under, each holding a character one
/// of the three shells treats specially.
const FOLDERS: &[&str] = &[
    "plain",
    "with space",
    "100%PATH%",
    "bang!x!",
    "cash$HOME",
    "it's",
    "(paren) x",
    "r&d",
];

/// A word no other call returned, in this process or another running one.
fn unique() -> String {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{}-{next:05}", std::process::id())
}

/// The shell a handler without `args` is handed to.
#[derive(Clone, Copy, Debug)]
enum Shell {
    GitBash,
    WindowsPowerShell,
    PowerShell7,
}

/// `candidates`' first existing file. A missing one fails on CI, where the
/// runner image has all of them, and skips the test elsewhere.
fn required(what: &str, candidates: &[PathBuf]) -> Option<PathBuf> {
    if let Some(found) = candidates.iter().find(|path| path.is_file()) {
        return Some(found.clone());
    }
    assert!(
        std::env::var_os("CI").is_none(),
        "{what} is not at any of {candidates:?}"
    );
    eprintln!("SKIP: {what} is not at any of {candidates:?}");
    None
}

fn env_dir(name: &str, fallback: &str) -> PathBuf {
    std::env::var_os(name).map_or_else(|| PathBuf::from(fallback), PathBuf::from)
}

impl Shell {
    const ALL: [Shell; 3] = [Shell::GitBash, Shell::WindowsPowerShell, Shell::PowerShell7];

    /// The shell by its full path: a bare `bash` can be WSL's
    /// `System32\bash.exe`, which is another machine's shell.
    fn program(self) -> Option<PathBuf> {
        let program_files = env_dir("ProgramFiles", r"C:\Program Files");
        match self {
            Shell::GitBash => required("Git Bash", &[program_files.join(r"Git\bin\bash.exe")]),
            Shell::WindowsPowerShell => required(
                "Windows PowerShell",
                &[env_dir("SystemRoot", r"C:\Windows")
                    .join(r"System32\WindowsPowerShell\v1.0\powershell.exe")],
            ),
            Shell::PowerShell7 => required(
                "PowerShell 7",
                &[program_files.join(r"PowerShell\7\pwsh.exe")],
            ),
        }
    }

    fn command(self, line: &str) -> Option<Command> {
        let mut command = Command::new(self.program()?);
        match self {
            Shell::GitBash => command.args(["-c", line]),
            Shell::WindowsPowerShell | Shell::PowerShell7 => {
                command.args(["-NoProfile", "-NonInteractive", "-Command", line])
            }
        };
        Some(command)
    }
}

/// Spawns `HANDLER.command` with `HANDLER.args` and no shell.
const EXEC_FORM_JS: &str = "const h = JSON.parse(process.env.HANDLER); \
     const r = require('child_process').spawnSync(h.command, h.args, { stdio: 'inherit' }); \
     if (r.error) { console.error(String(r.error)); process.exit(127); } \
     process.exit(r.status ?? 126);";

/// Run `handler` as Claude Code would with `shell` as its hook shell, `stdin`
/// as the hook JSON and `env` on top of this process's. `None` when a program
/// this needs is missing off CI.
fn run_as_claude_code(
    handler: &Value,
    shell: Shell,
    stdin: &str,
    env: &[(&str, &std::ffi::OsStr)],
) -> Option<Output> {
    let line = handler["command"].as_str().expect("a command handler");
    let mut command = if handler.get("args").is_some() {
        let mut node = Command::new("node");
        node.args(["-e", EXEC_FORM_JS])
            .env("HANDLER", handler.to_string());
        node
    } else {
        shell.command(line)?
    };
    for var in ["DOT_AGENT_DECK_BIN", "DOT_AGENT_DECK_PANE_CAPABILITY"] {
        command.env_remove(var);
    }
    command.envs(env.iter().copied());
    Some(run_hook(command, stdin))
}

/// Run `command` with `stdin` as the hook JSON.
fn run_hook(mut command: Command, stdin: &str) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("start {command:?}: {e}"));
    // A hook that never started closes its end: the write's failure is not
    // the finding, what reached the pipe is.
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    child.wait_with_output().expect("wait for the hook")
}

/// A named pipe standing in for the daemon's hook endpoint, and every byte
/// hooks sent it.
struct HookEndpoint {
    name: PathBuf,
    received: Arc<Mutex<String>>,
}

impl HookEndpoint {
    fn serve() -> Self {
        let name = PathBuf::from(format!(r"\\.\pipe\dad-hook-command-{}", unique()));
        let received = Arc::new(Mutex::new(String::new()));
        let (ready, bound) = std::sync::mpsc::channel();
        let (endpoint, sink) = (name.clone(), received.clone());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            runtime.block_on(async move {
                let listener = IpcListener::bind(&endpoint).expect("serve the hook pipe");
                ready.send(()).unwrap();
                loop {
                    let mut stream = listener.accept().await.expect("accept a hook");
                    let mut text = String::new();
                    let _ = stream.read_to_string(&mut text).await;
                    sink.lock().unwrap().push_str(&text);
                }
            });
        });
        bound.recv().expect("the hook pipe is served");
        Self { name, received }
    }

    /// The event carrying `session`, waited for a little past the hook's exit.
    fn event(&self, session: &str) -> Option<Value> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let found = self
                .received
                .lock()
                .unwrap()
                .lines()
                .filter(|line| line.contains(session))
                .find_map(|line| serde_json::from_str(line).ok());
            if found.is_some() || Instant::now() >= deadline {
                return found;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// The built deck installed at `<dir>/<folder>/dot-agent-deck.exe`.
fn deck_in(dir: &Path, folder: &str) -> PathBuf {
    let exe = dir.join(folder).join("dot-agent-deck.exe");
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    let built = env!("CARGO_BIN_EXE_dot-agent-deck");
    if !exe.exists() && std::fs::hard_link(built, &exe).is_err() {
        std::fs::copy(built, &exe).expect("copy the built deck");
    }
    exe
}

/// The handlers the deck installs under `event` for a Claude Code of version
/// `claude`, with `exe` as the installed deck.
fn installed_handlers(exe: &Path, event: &str, claude: (u64, u64, u64)) -> Vec<Value> {
    let dir = test_temp::tempdir().expect("a temp dir");
    let settings = dir.path().join("settings.json");
    install_to_with_gates(
        &settings,
        exe.to_str().unwrap(),
        ClaudeHookGates::for_version(Some(claude)),
    )
    .expect("install the hooks");
    let written: Value = serde_json::from_slice(&std::fs::read(settings).unwrap()).unwrap();
    written["hooks"][event][0]["hooks"]
        .as_array()
        .expect("a deck rule")
        .clone()
}

/// Run the `PreToolUse` hook `handler` in `shell` and answer whether the deck
/// got its event, or else what happened. `None` when the shell is missing off
/// CI.
fn report(endpoint: &HookEndpoint, handler: &Value, shell: Shell) -> Option<Result<(), String>> {
    let session = format!("session-{}", unique());
    let stdin = serde_json::json!({
        "session_id": session,
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": "echo it's \"quoted\""},
    });
    let output = run_as_claude_code(
        handler,
        shell,
        &stdin.to_string(),
        &[
            ("DOT_AGENT_DECK_SOCKET", endpoint.name.as_os_str()),
            ("DOT_AGENT_DECK_PANE_ID", "pane-1".as_ref()),
        ],
    )?;
    let event = endpoint.event(&session);
    if event
        .as_ref()
        .is_some_and(|e| e["agent_type"] == "claude_code")
    {
        return Some(Ok(()));
    }
    Some(Err(format!(
        "{shell:?} ran {handler}: {}, and the deck got {event:?}; stdout: {}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout).trim(),
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

/// A temp folder on the volume the built deck is on, so it can be hard-linked.
fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("a temp dir")
}

/// A Claude Code new enough for every hook the deck installs.
const CLAUDE: (u64, u64, u64) = (2, 1, 348);
/// One from before hooks could name their `args`, which gets a command string.
const OLD_CLAUDE: (u64, u64, u64) = (2, 1, 138);

/// Scenario: Install the deck's Claude Code hooks with the deck in folders
/// whose names hold a space, `%`, `!`, `$`, `'`, parentheses and `&`, and run
/// the installed `PreToolUse` hook as Claude Code does on a Windows with Git
/// Bash, and on one with only PowerShell. Each time the deck must receive the
/// event, from Claude Code, with the session id that was on stdin.
#[test]
fn an_installed_hook_reports_to_the_deck_whichever_shell_claude_code_uses() {
    let dir = scratch();
    let endpoint = HookEndpoint::serve();
    let mut failures = Vec::new();
    for folder in FOLDERS {
        let exe = deck_in(dir.path(), folder);
        let handlers = installed_handlers(&exe, "PreToolUse", CLAUDE);
        for shell in Shell::ALL {
            if let Some(Err(failure)) = report(&endpoint, &handlers[0], shell) {
                failures.push(format!("{folder:?}: {failure}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Scenario: Run the command string the deck writes for an older Claude Code,
/// which is what it wrote for every one before this was fixed. Git Bash must
/// fail on a plain path and PowerShell on a path with a space, and the one
/// combination that does work must reach the deck, so the failures above can
/// only come from the command.
#[test]
fn a_command_string_does_not_survive_claude_codes_windows_shells() {
    let dir = scratch();
    let endpoint = HookEndpoint::serve();
    for (folder, shell, works) in [
        ("plain", Shell::GitBash, false),
        ("plain", Shell::WindowsPowerShell, true),
        ("plain", Shell::PowerShell7, true),
        ("with space", Shell::WindowsPowerShell, false),
        ("with space", Shell::PowerShell7, false),
    ] {
        let exe = deck_in(dir.path(), folder);
        let handlers = installed_handlers(&exe, "PreToolUse", OLD_CLAUDE);
        assert!(handlers[0].get("args").is_none(), "{}", handlers[0]);
        let Some(result) = report(&endpoint, &handlers[0], shell) else {
            continue;
        };
        eprintln!("{folder:?}: {result:?}");
        assert_eq!(result.is_ok(), works, "{folder:?}: {result:?}");
    }
}

/// Scenario: Run the installed status hook and the installed inbox waiter with
/// `DOT_AGENT_DECK_BIN` naming another program by its full path. That program
/// must run instead, with the hook's own arguments and stdin, and its exit
/// code must reach Claude Code (the waiter's 2 is what wakes the session). A
/// relative value must be ignored.
#[test]
fn an_installed_hook_runs_the_program_dot_agent_deck_bin_names() {
    let dir = scratch();
    let endpoint = HookEndpoint::serve();
    let exe = deck_in(dir.path(), "with space");
    let other = dir.path().join("other build");
    std::fs::create_dir_all(&other).unwrap();
    let recorder = other.join("recorder.cmd");
    std::fs::write(
        &recorder,
        "@echo off\r\n\
         >\"%DAD_RECORD%\" echo [%*]\r\n\
         \"%SystemRoot%\\System32\\findstr.exe\" \"^\" >>\"%DAD_RECORD%\"\r\n\
         exit /b 2\r\n",
    )
    .unwrap();

    let handlers = installed_handlers(&exe, "SessionStart", CLAUDE);
    assert_eq!(
        handlers.len(),
        2,
        "a status hook and a waiter: {handlers:?}"
    );
    for (handler, args) in handlers.iter().zip([
        "[hook --agent claude-code]",
        "[inbox wait --agent claude-code]",
    ]) {
        let record = dir.path().join("record.txt");
        let _ = std::fs::remove_file(&record);
        let Some(output) = run_as_claude_code(
            handler,
            Shell::GitBash,
            r#"{"session_id":"s-1"}"#,
            &[
                ("DOT_AGENT_DECK_BIN", recorder.as_os_str()),
                ("DAD_RECORD", record.as_os_str()),
            ],
        ) else {
            return;
        };
        let recorded = std::fs::read_to_string(&record).unwrap_or_default();
        assert_eq!(
            recorded.lines().map(str::trim).collect::<Vec<_>>(),
            [args, r#"{"session_id":"s-1"}"#],
            "{handler} with DOT_AGENT_DECK_BIN set; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.status.code(), Some(2), "{handler}");
    }

    let session = format!("session-{}", unique());
    run_as_claude_code(
        &handlers[0],
        Shell::GitBash,
        &format!(
            r#"{{"session_id":"{session}","hook_event_name":"PreToolUse","tool_name":"Read"}}"#
        ),
        &[
            ("DOT_AGENT_DECK_BIN", "recorder.cmd".as_ref()),
            ("DOT_AGENT_DECK_SOCKET", endpoint.name.as_os_str()),
            ("DOT_AGENT_DECK_PANE_ID", "pane-1".as_ref()),
        ],
    );
    assert!(
        endpoint.event(&session).is_some(),
        "a relative DOT_AGENT_DECK_BIN is ignored and the installed deck runs"
    );
}

/// The shells Codex runs a hook in on Windows, in the order it looks for them.
#[derive(Clone, Copy, Debug)]
enum CodexShell {
    PowerShell(Shell),
    Cmd,
}

const CODEX_SHELLS: [CodexShell; 3] = [
    CodexShell::PowerShell(Shell::PowerShell7),
    CodexShell::PowerShell(Shell::WindowsPowerShell),
    CodexShell::Cmd,
];

/// Run the hook command `line` as Codex does on Windows with `shell`:
/// `build_command` in `codex-rs/hooks/src/engine/command_runner.rs`, read at
/// 0.179.0. PowerShell gets the line as one argument, followed by the lines that
/// pass its exit code on; `cmd.exe` gets it unescaped in a pair of quotes.
/// `None` when the shell is missing off CI.
fn run_as_codex(
    line: &str,
    shell: CodexShell,
    stdin: &str,
    env: &[(&str, &std::ffi::OsStr)],
) -> Option<Output> {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = match shell {
        CodexShell::PowerShell(shell) => {
            let mut command = Command::new(shell.program()?);
            command.args([
                "-NoProfile",
                "-Command",
                &format!(
                    "{line}\nif ($?) {{ exit 0 }}\nif ($LASTEXITCODE) {{ exit $LASTEXITCODE }}\nexit 1"
                ),
            ]);
            command
        }
        CodexShell::Cmd => {
            let mut command =
                Command::new(std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into()));
            command.arg("/C").raw_arg(format!("\"{line}\""));
            command
        }
    };
    command.creation_flags(CREATE_NO_WINDOW);
    for var in ["DOT_AGENT_DECK_BIN", "DOT_AGENT_DECK_PANE_CAPABILITY"] {
        command.env_remove(var);
    }
    command.envs(env.iter().copied());
    Some(run_hook(command, stdin))
}

/// Run `line` as Codex's `PreToolUse` hook in `shell` and answer whether it
/// ended well and the deck got its event, or else what happened. `None` when
/// the shell is missing off CI.
fn codex_report(
    endpoint: &HookEndpoint,
    line: &str,
    shell: CodexShell,
) -> Option<Result<(), String>> {
    let session = format!("session-{}", unique());
    let stdin = serde_json::json!({
        "session_id": session,
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": "echo it's \"quoted\""},
    });
    let output = run_as_codex(
        line,
        shell,
        &stdin.to_string(),
        &[
            ("DOT_AGENT_DECK_SOCKET", endpoint.name.as_os_str()),
            ("DOT_AGENT_DECK_PANE_ID", "pane-1".as_ref()),
        ],
    )?;
    let event = endpoint.event(&session);
    if output.status.success() && event.as_ref().is_some_and(|e| e["agent_type"] == "codex") {
        return Some(Ok(()));
    }
    Some(Err(format!(
        "{shell:?} ran {line}: {}, and the deck got {event:?}; stdout: {}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout).trim(),
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

/// The commands under `PreToolUse` in the `hooks.json` of `home`.
fn codex_commands(home: &Path) -> Vec<String> {
    let written: Value =
        serde_json::from_slice(&std::fs::read(home.join("hooks.json")).unwrap()).unwrap();
    written["hooks"]["PreToolUse"]
        .as_array()
        .expect("PreToolUse rules")
        .iter()
        .flat_map(|rule| rule["hooks"].as_array().expect("handlers"))
        .map(|handler| handler["command"].as_str().expect("a command").to_string())
        .collect()
}

/// Scenario: Install the deck's Codex hooks with the deck in folders whose
/// names hold a space, as the installer's default folder does, `'`, parentheses
/// and `&`, over a `hooks.json` an earlier deck wrote for the same folder. Run
/// the one `PreToolUse` command that is there then, as Codex does, in both
/// PowerShells and in `cmd.exe`: each time the deck must receive the event.
#[test]
fn an_installed_codex_hook_reports_to_the_deck_in_each_shell_codex_uses() {
    let dir = scratch();
    let homes = test_temp::tempdir().expect("a temp dir");
    let endpoint = HookEndpoint::serve();
    let mut failures = Vec::new();
    for (n, folder) in ["plain", "DOT Deck", "it's", "(paren) x", "r&d"]
        .into_iter()
        .enumerate()
    {
        let exe = deck_in(dir.path(), folder);
        let home = homes.path().join(format!("codex-{n}"));
        std::fs::create_dir_all(&home).unwrap();
        let earlier = format!("\"{}\" hook --agent codex", exe.display());
        std::fs::write(
            home.join("hooks.json"),
            serde_json::json!({"hooks": {"PreToolUse": [
                {"hooks": [{"type": "command", "command": earlier}]}
            ]}})
            .to_string(),
        )
        .unwrap();
        dot_agent_deck::codex_hooks_manage::install_to(&home, exe.to_str().unwrap())
            .expect("install the Codex hooks");
        let commands = codex_commands(&home);
        assert_eq!(commands.len(), 1, "{folder:?}: {commands:?}");
        for shell in CODEX_SHELLS {
            if let Some(Err(failure)) = codex_report(&endpoint, &commands[0], shell) {
                failures.push(format!("{folder:?}: {failure}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Scenario: Run the command the deck used to write for Codex, with the deck's
/// path in double quotes, as Codex runs it. Both PowerShells must refuse it and
/// `cmd.exe` must run it, so that the test above can only pass through the new
/// spelling.
#[test]
fn a_double_quoted_codex_hook_does_not_run_in_powershell() {
    let dir = scratch();
    let endpoint = HookEndpoint::serve();
    let exe = deck_in(dir.path(), "DOT Deck");
    let line = format!("\"{}\" hook --agent codex", exe.display());
    for shell in CODEX_SHELLS {
        let Some(result) = codex_report(&endpoint, &line, shell) else {
            continue;
        };
        assert_eq!(
            result.is_ok(),
            matches!(shell, CodexShell::Cmd),
            "{shell:?}: {result:?}"
        );
    }
}

/// Scenario: Put the deck in folders whose names hold a space, `'`, `%`,
/// parentheses, `&` and a comma, and run it by the name the deck gives agents
/// on Windows, with a report's path in double quotes behind it, in Git Bash, in
/// both PowerShells and in `cmd.exe` as Node starts it. Each time the deck must
/// run and be given that one path: it answers that the file is not there.
#[test]
fn the_deck_command_an_agent_is_given_runs_in_every_windows_shell() {
    use std::os::windows::process::CommandExt as _;
    let dir = scratch();
    let mut failures = Vec::new();
    for folder in [
        "plain",
        "DOT Deck",
        "it's",
        "50%",
        "(paren) x",
        "r&d",
        "a,b",
    ] {
        let exe = deck_in(dir.path(), folder);
        let word =
            dot_agent_deck::platform::paths::windows_agent_command_word(exe.to_str().unwrap())
                .expect("a word for a drive path");
        let missing = format!(".dot-agent-deck/report-{}.md", unique());
        let line = format!("{word} work-done --task-id m-1 --task-file \"{missing}\"");
        let cmd = {
            let mut cmd =
                Command::new(std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into()));
            cmd.args(["/d", "/s", "/c"]).raw_arg(format!("\"{line}\""));
            Some(cmd)
        };
        let shells = Shell::ALL
            .iter()
            .map(|shell| (format!("{shell:?}"), shell.command(&line)))
            .chain([("Cmd".to_string(), cmd)]);
        for (shell, command) in shells {
            let Some(mut command) = command else { continue };
            command
                .current_dir(dir.path())
                .env("DOT_AGENT_DECK_PANE_ID", "pane-1")
                .env(
                    "DOT_AGENT_DECK_SOCKET",
                    r"\\.\pipe\dot-agent-deck-test-absent",
                );
            let output = run_hook(command, "");
            let said = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            if !(said.contains("failed to read task file") && said.contains(&missing)) {
                failures.push(format!("{folder:?} in {shell}: {line}: {said}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
