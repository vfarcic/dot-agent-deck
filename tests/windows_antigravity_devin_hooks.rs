//! Antigravity's and Devin's hooks on native Windows (PRD #164 item 7).
//!
//! Antigravity's hooks reference (<https://www.antigravity.google/docs/ide/hooks>)
//! says `agy` runs a hook "through sh on macOS and Linux and through cmd.exe
//! on Windows", from the folder holding the global `~/.gemini/config/hooks.json`.
//! [`run_as_agy`] is that rule: `cmd.exe /c "<command>"`, with a payload
//! captured from a real `agy` on stdin, and the built `dot-agent-deck.exe`
//! runs as the hook against a named pipe this test serves, inside a stand-in
//! deck pane (`DOT_AGENT_DECK_PANE_ID` set).
//!
//! Devin also runs hooks on Windows, but its docs do not say which shell runs
//! them, so the deck installs nothing for it there yet and has to say so.
#![cfg(windows)]

#[path = "../src/test_temp.rs"]
mod test_temp;

use std::io::Write as _;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dot_agent_deck::platform::ipc::IpcListener;
use serde_json::Value;
use spec::spec;
use tokio::io::AsyncReadExt as _;

const DECK: &str = env!("CARGO_BIN_EXE_dot-agent-deck");

/// Folder names an installed deck can sit under that `cmd.exe` reads safely
/// once quoted. `%` and `!` are left out: `cmd.exe` expands them even inside
/// double quotes, which no quoting the deck writes can prevent.
const FOLDERS: &[&str] = &["plain", "with space", "(paren) x", "r&d"];

/// A word no other call returned, in this process or another running one.
fn unique() -> String {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{}-{next:05}", std::process::id())
}

/// A temp folder on the volume the built deck is on, so it can be hard-linked.
fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("a temp dir")
}

/// A folder an agent's configuration may be written into from a test: one of
/// the places the deck's test-write containment (`config_write_guard`) allows
/// by default, in this process and in a deck it starts.
fn config_scratch() -> tempfile::TempDir {
    test_temp::tempdir().expect("a temp dir")
}

/// The built deck installed at `<dir>/<folder>/dot-agent-deck.exe`.
fn deck_in(dir: &Path, folder: &str) -> PathBuf {
    let exe = dir.join(folder).join("dot-agent-deck.exe");
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    if !exe.exists() && std::fs::hard_link(DECK, &exe).is_err() {
        std::fs::copy(DECK, &exe).expect("copy the built deck");
    }
    exe
}

/// A named pipe standing in for the daemon's hook endpoint, and every byte
/// hooks sent it.
struct HookEndpoint {
    name: PathBuf,
    received: Arc<Mutex<String>>,
}

impl HookEndpoint {
    fn serve() -> Self {
        let name = PathBuf::from(format!(r"\\.\pipe\dad-agy-hook-{}", unique()));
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

/// The command the deck's Antigravity install writes under `event` into the
/// `hooks.json` in `config_dir`, with `exe` as the installed deck.
fn installed_command(config_dir: &Path, exe: &Path, event: &str) -> String {
    dot_agent_deck::antigravity_hooks_manage::install_to(config_dir, exe.to_str().unwrap())
        .expect("install the Antigravity hooks");
    let written: Value =
        serde_json::from_slice(&std::fs::read(config_dir.join("hooks.json")).unwrap()).unwrap();
    let handler = &written["dot-agent-deck"][event][0];
    handler.get("hooks").map_or(handler, |hooks| &hooks[0])["command"]
        .as_str()
        .unwrap_or_else(|| panic!("a deck command under {event}: {written}"))
        .to_string()
}

/// Run `command` as `agy` runs a hook on Windows: `cmd.exe /c "<command>"`,
/// from the folder holding `hooks.json`, with `stdin` as the payload and `env`
/// on top of this process's.
fn run_as_agy(
    command: &str,
    config_dir: &Path,
    stdin: &str,
    env: &[(&str, &std::ffi::OsStr)],
) -> Output {
    let comspec = std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into());
    let mut cmd = Command::new(comspec);
    cmd.raw_arg(format!("/c \"{command}\""))
        .current_dir(config_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for var in ["DOT_AGENT_DECK_BIN", "DOT_AGENT_DECK_PANE_CAPABILITY"] {
        cmd.env_remove(var);
    }
    cmd.envs(env.iter().copied());
    let mut child = cmd
        .spawn()
        .unwrap_or_else(|e| panic!("start cmd.exe for {command:?}: {e}"));
    // A hook that never started closes its end: the write's failure is not
    // the finding, what reached the pipe is.
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    child.wait_with_output().expect("wait for the hook")
}

/// `agy`'s `SessionStart` payload, captured from a real `agy` 1.5.9, for the
/// conversation `session`.
fn session_start_payload(session: &str) -> String {
    let mut payload: Value =
        serde_json::from_str(include_str!("fixtures/antigravity/session-start.json")).unwrap();
    payload["conversationId"] = Value::String(session.to_string());
    payload.to_string()
}

/// Scenario: Install the deck's Antigravity hooks with the deck in folders
/// whose names hold a space, parentheses and `&`, and run the installed
/// `SessionStart` hook as `agy` does on Windows, through `cmd.exe /c`, with a
/// captured `agy` payload on stdin inside a deck pane. Each time the deck must
/// receive the event, from Antigravity, with the conversation id on stdin.
#[spec("antigravity/windows/002")]
#[test]
fn antigravity_windows_002_an_installed_hook_reports_to_the_deck_as_agy_runs_it() {
    let dir = scratch();
    let endpoint = HookEndpoint::serve();
    let configs = config_scratch();
    let mut failures = Vec::new();
    for folder in FOLDERS {
        let exe = deck_in(dir.path(), folder);
        let config = configs.path().join(format!("config-{}", unique()));
        std::fs::create_dir_all(&config).unwrap();
        let command = installed_command(&config, &exe, "SessionStart");
        let session = format!("agy-session-{}", unique());
        let output = run_as_agy(
            &command,
            &config,
            &session_start_payload(&session),
            &[
                ("DOT_AGENT_DECK_SOCKET", endpoint.name.as_os_str()),
                ("DOT_AGENT_DECK_PANE_ID", "pane-agy".as_ref()),
            ],
        );
        let event = endpoint.event(&session);
        if !event
            .as_ref()
            .is_some_and(|e| e["agent_type"] == "antigravity" && e["session_id"] == session)
        {
            failures.push(format!(
                "{folder:?}: cmd.exe ran {command:?}: {}, and the deck got {event:?}; stdout: {}; stderr: {}",
                output.status,
                String::from_utf8_lossy(&output.stdout).trim(),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The bytes of `path`, or `None` when it does not exist.
fn bytes_of(path: &Path) -> Option<Vec<u8>> {
    std::fs::read(path).ok()
}

/// Puts back the real profile's `agy` hooks file if a run wrote it, so a
/// failing implementation does not leave the machine's own `agy` changed.
struct RealHooksGuard {
    path: Option<PathBuf>,
    before: Option<Vec<u8>>,
}

impl RealHooksGuard {
    fn new() -> Self {
        let path = std::env::var_os("USERPROFILE")
            .map(|profile| PathBuf::from(profile).join(r".gemini\config\hooks.json"));
        let before = path.as_deref().and_then(bytes_of);
        Self { path, before }
    }

    /// Whether the real file is as it was, putting it back if it is not.
    fn untouched(&self) -> bool {
        let Some(path) = &self.path else {
            return true;
        };
        if bytes_of(path) == self.before {
            return true;
        }
        match &self.before {
            Some(bytes) => {
                let _ = std::fs::write(path, bytes);
            }
            None => {
                let _ = std::fs::remove_file(path);
            }
        }
        false
    }
}

/// An installed deck: a copy of the built one at `<dir>\bin\dot-agent-deck.exe`,
/// outside cargo's `target`. `hooks install` refuses to write a cargo build
/// artifact's path into an agent's hook config (PRD #381), and finds an
/// installed deck on `PATH`, so [`hooks_install`] puts this one there.
struct InstalledDeck {
    _dir: tempfile::TempDir,
    exe: PathBuf,
}

impl InstalledDeck {
    fn new() -> Self {
        let dir = config_scratch();
        let exe = dir.path().join("bin").join("dot-agent-deck.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::copy(DECK, &exe).expect("copy the built deck");
        Self { _dir: dir, exe }
    }

    fn folder(&self) -> &Path {
        self.exe.parent().unwrap()
    }
}

/// `dot-agent-deck hooks install --agent <agent>` with `profile` as the
/// user's profile folder (`USERPROFILE`), or with none when `None`, and with
/// `installed`'s folder first on `PATH`. The deck's test-write containment is
/// pointed at `root`, so it can write nowhere else.
fn hooks_install(
    agent: &str,
    profile: Option<&Path>,
    root: &Path,
    installed: &InstalledDeck,
) -> Output {
    let path = std::env::join_paths(std::iter::once(installed.folder().to_path_buf()).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .expect("a PATH");
    let mut cmd = Command::new(DECK);
    cmd.args(["hooks", "install", "--agent", agent])
        .env_remove("HOME")
        .env_remove("DOT_AGENT_DECK_BIN")
        .env("PATH", path)
        .env("DOT_AGENT_DECK_TEST_CONFIG_WRITE", "1")
        .env("DOT_AGENT_DECK_TEST_CONFIG_ROOT", root)
        .stdin(Stdio::null());
    match profile {
        Some(profile) => {
            cmd.env("USERPROFILE", profile)
                .env("APPDATA", profile.join(r"AppData\Roaming"))
                .env("LOCALAPPDATA", profile.join(r"AppData\Local"));
        }
        None => {
            cmd.env_remove("USERPROFILE");
        }
    }
    cmd.output().expect("run hooks install")
}

fn describe(output: &Output) -> String {
    format!(
        "{}; stdout: {}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout).trim(),
        String::from_utf8_lossy(&output.stderr).trim()
    )
}

/// Scenario: Run `dot-agent-deck hooks install --agent antigravity` with the
/// user's profile folder (`USERPROFILE`) set to a scratch folder and an
/// installed deck on `PATH`. It must succeed, write the deck's hook into
/// `.gemini\config\hooks.json` in that folder, where `agy` reads it, with a
/// command `cmd.exe` can run that names the installed deck, and say where it
/// wrote. With no profile folder it must fail naming `USERPROFILE`,
/// not an unset `HOME`.
#[spec("antigravity/windows/003")]
#[test]
fn antigravity_windows_003_hooks_install_writes_where_agy_reads_on_windows() {
    let guard = RealHooksGuard::new();
    let profile = config_scratch();
    let deck = InstalledDeck::new();
    let installed = hooks_install("antigravity", Some(profile.path()), profile.path(), &deck);
    let untouched = guard.untouched();
    assert!(
        untouched,
        "the install wrote the real profile's agy hooks file (since restored), not the \
         USERPROFILE it was given: {}",
        describe(&installed)
    );
    assert!(
        !String::from_utf8_lossy(&installed.stderr).contains("HOME is unset"),
        "{}",
        describe(&installed)
    );
    assert!(installed.status.success(), "{}", describe(&installed));
    let hooks = profile.path().join(r".gemini\config\hooks.json");
    assert!(
        String::from_utf8_lossy(&installed.stdout)
            .contains(&format!("Hooks file: {}", hooks.display())),
        "{}",
        describe(&installed)
    );
    let written: Value = serde_json::from_slice(
        &std::fs::read(&hooks)
            .unwrap_or_else(|e| panic!("{}: {e}; {}", hooks.display(), describe(&installed))),
    )
    .unwrap();
    let command = written["dot-agent-deck"]["SessionStart"][0]["command"]
        .as_str()
        .unwrap_or_else(|| panic!("a deck command: {written}"));
    assert!(
        command.ends_with(" hook --agent antigravity") && !command.starts_with('\''),
        "a command cmd.exe can run: {command}"
    );
    assert!(
        command.contains(deck.exe.to_str().unwrap()),
        "the installed deck on PATH, {}: {command}",
        deck.exe.display()
    );

    let unresolved = hooks_install("antigravity", None, profile.path(), &deck);
    assert!(guard.untouched(), "{}", describe(&unresolved));
    let stderr = String::from_utf8_lossy(&unresolved.stderr);
    assert!(!unresolved.status.success(), "{}", describe(&unresolved));
    assert!(
        stderr.contains("USERPROFILE") && !stderr.contains("HOME is unset"),
        "{}",
        describe(&unresolved)
    );
}

/// Every file under `dir`.
fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in std::fs::read_dir(&next).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found
}

/// Scenario: Run `dot-agent-deck hooks install --agent devin` with the user's
/// profile and app-data folders set to a scratch folder and an installed deck
/// on `PATH`. It must fail, write
/// nothing there, and say that the deck does not install Devin's hooks on
/// Windows yet, rather than blame an unset `HOME`.
#[spec("devin/windows/001")]
#[test]
fn devin_windows_001_hooks_install_names_the_windows_gap_and_writes_nothing() {
    let profile = config_scratch();
    std::fs::create_dir_all(profile.path().join(r"AppData\Roaming")).unwrap();
    std::fs::create_dir_all(profile.path().join(r"AppData\Local")).unwrap();
    let deck = InstalledDeck::new();
    let output = hooks_install("devin", Some(profile.path()), profile.path(), &deck);
    assert_eq!(
        files_under(profile.path()),
        Vec::<PathBuf>::new(),
        "{}",
        describe(&output)
    );
    assert!(!output.status.success(), "{}", describe(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Windows") && !stderr.contains("HOME is unset"),
        "{}",
        describe(&output)
    );
}
