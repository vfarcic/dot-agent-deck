//! `dot-agent-deck wrap`, which every Codex pane runs through, on native
//! Windows (PRD #164 item 6).
//!
//! On Unix the wrapper puts Codex in a terminal of its own, reports its status
//! to the deck, passes keys and resizes through, and makes sure Codex ends with
//! it. These tests ask the same of the Windows build: the built
//! `dot-agent-deck.exe` runs as the wrapper, on its own (its output redirected)
//! and inside a pane the registry starts in a real ConPTY, around `cmd.exe` and
//! Node scripts standing in for Codex. A named pipe this file serves stands in
//! for the deck's hook endpoint.
//!
//! Fast tier, because `build-windows` runs no other: no daemon, no agent and
//! no credential. Every wait is bounded, so a wrapper that hangs fails its test
//! instead of stalling the job.
#![cfg(windows)]

#[path = "common/child_lifetime_bound.rs"]
mod child_lifetime_bound;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use dot_agent_deck::agent_pty::{AgentPtyRegistry, SpawnOptions};
use dot_agent_deck::event::{AgentEvent, AgentType, EventType, WRAPPER_CHILD_EXIT_METADATA_KEY};
use dot_agent_deck::platform::ipc::IpcListener;
use spec::spec;
use tokio::io::AsyncReadExt as _;

/// The build under test.
const DECK: &str = env!("CARGO_BIN_EXE_dot-agent-deck");

/// `STATUS_CONTROL_C_EXIT`, what a Windows program ended by Ctrl-C exits with,
/// as `ExitStatus::code` gives it: a full 32-bit code, which a Unix exit status
/// could not carry.
const STATUS_CONTROL_C_EXIT: i32 = 0xC000_013A_u32 as i32;

/// How long one wrapper run that should end on its own may take. Generous: a
/// debug build starting Node on a loaded runner is the slow case, and every
/// wait ends as soon as its condition holds.
const RUN_LIMIT: Duration = Duration::from_secs(60);

/// How long a pane may take to show what is waited for.
const SCREEN_LIMIT: Duration = Duration::from_secs(30);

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

/// A pipe name nothing serves, for a run whose events are not the question:
/// the wrapper then reports to no deck, the one a developer runs included.
fn nowhere() -> PathBuf {
    PathBuf::from(format!(r"\\.\pipe\dad-wrap-nobody-{}", unique()))
}

/// Write `text` to `<dir>/<name>` and answer its path.
fn script(dir: &Path, name: &str, text: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

/// A named pipe standing in for the deck's hook endpoint, and every event the
/// wrapper sent it, one connection each.
struct HookEndpoint {
    name: PathBuf,
    received: Arc<Mutex<Vec<String>>>,
}

impl HookEndpoint {
    fn serve() -> Self {
        let name = PathBuf::from(format!(r"\\.\pipe\dad-wrap-events-{}", unique()));
        let received = Arc::new(Mutex::new(Vec::new()));
        let (ready, bound) = mpsc::channel();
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
                    let mut stream = listener.accept().await.expect("accept an event");
                    let sink = sink.clone();
                    tokio::spawn(async move {
                        let mut text = String::new();
                        let _ = stream.read_to_string(&mut text).await;
                        sink.lock().unwrap().push(text);
                    });
                }
            });
        });
        bound.recv().expect("the hook pipe is served");
        Self { name, received }
    }

    /// Every event received so far, in the order the connections ended.
    fn events(&self) -> Vec<AgentEvent> {
        self.received
            .lock()
            .unwrap()
            .iter()
            .flat_map(|text| text.lines().map(str::to_string).collect::<Vec<_>>())
            .filter(|line| !line.trim().is_empty())
            .filter_map(|line| serde_json::from_str(line.trim()).ok())
            .collect()
    }

    /// The events once one is the wrapper's final event, or all of them when
    /// `limit` runs out first.
    fn until_final(&self, limit: Duration) -> Vec<AgentEvent> {
        let deadline = Instant::now() + limit;
        loop {
            let events = self.events();
            if events.iter().any(is_final) || Instant::now() >= deadline {
                return events;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Whether `event` is the wrapper's report of its child's exit.
fn is_final(event: &AgentEvent) -> bool {
    event.metadata.contains_key(WRAPPER_CHILD_EXIT_METADATA_KEY)
}

/// The events as a reader of a failure wants them: type and metadata.
fn shown(events: &[AgentEvent]) -> String {
    format!(
        "{:?}",
        events
            .iter()
            .map(|event| (&event.event_type, &event.metadata))
            .collect::<Vec<_>>()
    )
}

/// What `output` says, for an assertion message.
fn describe(output: &Output) -> String {
    format!(
        "{}; stdout {:?}; stderr {:?}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Everything `reader` yields, from a thread, so a pipe a stray process holds
/// open cannot stall the test.
fn drain(mut reader: impl std::io::Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
    let (sent, received) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = reader.read_to_end(&mut bytes);
        let _ = sent.send(bytes);
    });
    received
}

/// Run `command` with `stdin` as its input and its output collected, and fail
/// the test when it has not ended within `limit`.
fn run_bounded(mut command: Command, stdin: &[u8], limit: Duration) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("start {command:?}: {e}"));
    let mut input = child.stdin.take().unwrap();
    let stdin = stdin.to_vec();
    std::thread::spawn(move || {
        let _ = input.write_all(&stdin);
    });
    let stdout = drain(child.stdout.take().unwrap());
    let stderr = drain(child.stderr.take().unwrap());
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait for the wrapper") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{command:?} did not end within {limit:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let collect = |received: mpsc::Receiver<Vec<u8>>| {
        received
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_default()
    };
    Output {
        status,
        stdout: collect(stdout),
        stderr: collect(stderr),
    }
}

/// The wrapper on its own, as Codex, around `child`, in `dir`: its output
/// redirected, so no console is involved. Its events go to `hook`, or to no
/// deck at all.
fn wrap(dir: &Path, child: &[&str], stdin: &[u8], hook: Option<&HookEndpoint>) -> Output {
    let mut command = Command::new(DECK);
    command
        .args(["wrap", "--agent", "codex", "--"])
        .args(child)
        .current_dir(dir)
        .env("CODEX_HOME", dir.join("codex-home"))
        .env(
            "DOT_AGENT_DECK_SOCKET",
            hook.map_or_else(nowhere, |hook| hook.name.clone()),
        )
        .env_remove("DOT_AGENT_DECK_PANE_ID")
        .env_remove("DOT_AGENT_DECK_AGENT_ID");
    run_bounded(command, stdin, RUN_LIMIT)
}

/// Whether process `pid` is running: not exited, whoever holds a handle to it.
fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    // SAFETY: `OpenProcess` takes no pointer; a null handle is checked below.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        return false;
    }
    // SAFETY: `handle` was opened above with the right to wait on it.
    let waited = unsafe { WaitForSingleObject(handle, 0) };
    // SAFETY: `handle` is a handle this function opened and closes once.
    unsafe { CloseHandle(handle) };
    waited == WAIT_TIMEOUT
}

/// Wait up to `limit` for every pid in `pids` to be gone, and answer the ones
/// still running.
fn still_running_after(pids: &[u32], limit: Duration) -> Vec<u32> {
    let deadline = Instant::now() + limit;
    loop {
        let running: Vec<u32> = pids.iter().copied().filter(|pid| alive(*pid)).collect();
        if running.is_empty() || Instant::now() >= deadline {
            return running;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Ends, when dropped, every process it was given that is still running, so a
/// failed test leaves nothing behind on the runner.
#[derive(Default)]
struct Reaper(Vec<u32>);

impl Drop for Reaper {
    fn drop(&mut self) {
        for pid in self.0.iter().copied().filter(|pid| alive(*pid)) {
            let _ = dot_agent_deck::platform::proc::force_kill_pid(pid);
        }
    }
}

/// A pane the registry started, as the daemon starts one, for a Codex command.
struct Pane {
    registry: Arc<AgentPtyRegistry>,
    id: String,
    pane_id: String,
}

impl Pane {
    /// Start `command` as a Codex agent in `dir`, with `extra` on top of the
    /// environment a pane gets. Its events go to `hook`, or to no deck.
    fn start(
        dir: &Path,
        command: &str,
        hook: Option<&HookEndpoint>,
        extra: &[(&str, &str)],
    ) -> Self {
        child_lifetime_bound::arm();
        let registry = Arc::new(AgentPtyRegistry::new());
        let pane_id = format!("wrap-pane-{}", unique());
        let mut env: Vec<(String, String)> = vec![
            ("DOT_AGENT_DECK_PANE_ID".into(), pane_id.clone()),
            (
                "DOT_AGENT_DECK_SOCKET".into(),
                hook.map_or_else(nowhere, |hook| hook.name.clone())
                    .to_str()
                    .unwrap()
                    .into(),
            ),
            (
                "CODEX_HOME".into(),
                dir.join("codex-home").to_str().unwrap().into(),
            ),
        ];
        env.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let id = registry
            .spawn_agent(SpawnOptions {
                command: Some(command),
                cwd: Some(dir.to_str().unwrap()),
                env,
                agent_type: Some(AgentType::Codex),
                ..SpawnOptions::default()
            })
            .unwrap_or_else(|e| panic!("start `{command}` in a pane: {e}"));
        Self {
            registry,
            id,
            pane_id,
        }
    }

    /// What the pane has shown so far.
    fn screen(&self) -> String {
        String::from_utf8_lossy(&self.registry.snapshot(&self.id).unwrap_or_default()).into_owned()
    }

    /// Wait for the pane to show `text`, or answer what it shows instead.
    fn wait_for(&self, text: &str, limit: Duration) -> Result<(), String> {
        let deadline = Instant::now() + limit;
        loop {
            let screen = self.screen();
            if screen.contains(text) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "the pane never showed {text:?}; it shows {screen:?}"
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Type `bytes` into the pane as a person would.
    fn type_bytes(&self, bytes: &[u8]) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(
                self.registry
                    .write_user_bytes(&self.pane_id, &self.id, bytes),
            )
            .unwrap_or_else(|e| panic!("type {bytes:?}: {e}; the pane shows {:?}", self.screen()));
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        let _ = self.registry.close_agent(&self.id);
    }
}

/// Scenario: Run `dot-agent-deck wrap --agent codex -- cmd /c exit <code>` with
/// its output redirected, for 0, 7 and Windows' Ctrl-C status `0xC000013A`. The
/// wrapper must exit with the child's code each time, the 32-bit status whole
/// rather than cut to 8 bits, and not with a failure of its own.
#[spec("codex/wrap/008")]
#[test]
fn codex_wrap_008_the_wrapper_exits_with_the_childs_whole_exit_code() {
    let dir = scratch();
    for code in [0, 7, STATUS_CONTROL_C_EXIT] {
        let exit = format!("exit {code}");
        let direct = Command::new("cmd").args(["/c", &exit]).status().unwrap();
        assert_eq!(direct.code(), Some(code), "precondition: `cmd /c {exit}`");
        let wrapped = wrap(dir.path(), &["cmd", "/c", &exit], b"", None);
        assert_eq!(
            wrapped.status.code(),
            Some(code),
            "wrap of `cmd /c {exit}`: {}",
            describe(&wrapped)
        );
    }
}

/// Scenario: Serve a named pipe as the deck's hook endpoint and run the wrapper
/// as Codex around `cmd /c exit <code>` for 0, 3 and `0xC000013A`. The pipe must
/// receive, first, the wrapper's fork-time `SessionStart` and, last, `Idle` for
/// 0 or `Error` otherwise, with the child's exit code, all 32 bits, in its
/// `wrapper_child_exit` metadata; every event names Codex.
#[spec("codex/wrap/009")]
#[test]
fn codex_wrap_009_the_wrappers_events_reach_the_decks_pipe() {
    let dir = scratch();
    for (code, ending) in [
        (0, EventType::Idle),
        (3, EventType::Error),
        (STATUS_CONTROL_C_EXIT, EventType::Error),
    ] {
        let endpoint = HookEndpoint::serve();
        let wrapped = wrap(
            dir.path(),
            &["cmd", "/c", &format!("exit {code}")],
            b"",
            Some(&endpoint),
        );
        let events = endpoint.until_final(Duration::from_secs(10));
        let context = format!(
            "exit {code}: events {}; wrapper {}",
            shown(&events),
            describe(&wrapped)
        );
        assert!(
            events
                .first()
                .is_some_and(|e| e.event_type == EventType::SessionStart
                    && e.is_wrapper_fork_session_start()),
            "the first event is the fork-time SessionStart; {context}"
        );
        let last = events.last().expect("events");
        assert_eq!(last.event_type, ending, "{context}");
        assert_eq!(
            last.metadata.get(WRAPPER_CHILD_EXIT_METADATA_KEY),
            Some(&code.to_string()),
            "{context}"
        );
        assert!(
            events.iter().all(|e| e.agent_type == AgentType::Codex),
            "{context}"
        );
    }
}

/// Stands in for a non-interactive Codex: writes to stdout, echoes all of its
/// stdin there once it ends, and then writes to stderr.
const PIPE_CHILD_JS: &str = "process.stdout.write('out-bytes\\n');\n\
     let input = '';\n\
     process.stdin.setEncoding('utf8');\n\
     process.stdin.on('data', (d) => { input += d; });\n\
     process.stdin.on('end', () => {\n\
       process.stdout.write('stdin=' + input + '\\n');\n\
       process.stderr.write('err-bytes\\n');\n\
     });\n";

/// Scenario: Run the wrapper on its own around a Node script, with its stdin,
/// stdout and stderr all redirected, and feed it input that then ends. The
/// script's stdout must come out of the wrapper's stdout and its stderr out of
/// its stderr, each unchanged and neither mixed into the other, the input must
/// reach the script whole, and the wrapper must exit 0.
#[spec("codex/wrap/010")]
#[test]
fn codex_wrap_010_redirected_streams_stay_separate_and_unchanged() {
    let dir = scratch();
    let child = script(dir.path(), "pipe-child.js", PIPE_CHILD_JS);
    let wrapped = wrap(
        dir.path(),
        &["node", child.to_str().unwrap()],
        b"in-bytes",
        None,
    );
    let stdout = String::from_utf8_lossy(&wrapped.stdout);
    let stderr = String::from_utf8_lossy(&wrapped.stderr);
    assert_eq!(
        stdout,
        "out-bytes\nstdin=in-bytes\n",
        "{}",
        describe(&wrapped)
    );
    assert!(stderr.contains("err-bytes\n"), "{}", describe(&wrapped));
    assert!(!stderr.contains("out-bytes"), "{}", describe(&wrapped));
    assert_eq!(wrapped.status.code(), Some(0), "{}", describe(&wrapped));
}

/// Stands in for an interactive Codex: says whether it has a console and its
/// size, says so again whenever the width changes, and echoes each line typed.
/// It reads its keys raw, as Codex does: Node in line mode is told of a
/// resize only through a console-layout WinEvent, which a pseudoconsole on the
/// CI runner does not raise even with no wrapper, while in raw mode it reads
/// the resize from the console's input records. Raw keys arrive one by one,
/// with Enter as `\r`, so a line is gathered until then.
const CONSOLE_CHILD_JS: &str = "const size = () => process.stdout.isTTY ? process.stdout.getWindowSize() : [0, 0];\n\
     if (process.stdin.isTTY) process.stdin.setRawMode(true);\n\
     const [cols, rows] = size();\n\
     console.log(`W4:tty=${process.stdout.isTTY},stdin=${process.stdin.isTTY},size=${cols}x${rows}`);\n\
     let last = cols;\n\
     setInterval(() => {\n\
       const [now] = size();\n\
       if (now !== last) { last = now; console.log(`W4:cols=${now}`); }\n\
     }, 100);\n\
     process.stdin.setEncoding('utf8');\n\
     let typed = '';\n\
     process.stdin.on('data', (d) => {\n\
       typed += d;\n\
       let end;\n\
       while ((end = typed.search(/[\\r\\n]/)) >= 0) {\n\
         const line = typed.slice(0, end);\n\
         typed = typed.slice(end + 1);\n\
         if (line) console.log('W4:got=' + line);\n\
       }\n\
     });\n";

/// Scenario: Start a Codex pane, through the registry as the daemon does, whose
/// command is a Node script reading its keys raw, as Codex does. The script
/// must find a console as its stdin and stdout, of the pane's 80x24 size, and
/// its output must reach the pane; after the pane is resized to 100 columns the
/// script must see 100 columns, and a line typed into the pane must reach it.
#[spec("codex/wrap/011")]
#[test]
fn codex_wrap_011_a_codex_pane_gets_a_console_its_size_and_its_keys() {
    let dir = scratch();
    let child = script(dir.path(), "console-child.js", CONSOLE_CHILD_JS);
    let pane = Pane::start(dir.path(), &format!("node {}", child.display()), None, &[]);
    pane.wait_for("W4:tty=true,stdin=true,size=80x24", SCREEN_LIMIT)
        .unwrap();
    pane.registry
        .resize(&pane.id, 30, 100)
        .expect("resize the pane");
    pane.wait_for("W4:cols=100", SCREEN_LIMIT).unwrap();
    pane.type_bytes(b"typed-w4\r");
    pane.wait_for("W4:got=typed-w4", SCREEN_LIMIT).unwrap();
}

/// Stands in for Codex at work: says when Ctrl-C reaches it, and exits 42 then.
const CTRL_C_CHILD_JS: &str = "process.on('SIGINT', () => {\n\
       console.log('W5:got-ctrl-c');\n\
       setTimeout(() => process.exit(42), 200);\n\
     });\n\
     console.log('W5:ready');\n\
     setInterval(() => {}, 1000);\n";

/// Scenario: In a Codex pane whose script exits 42 when Ctrl-C reaches it,
/// press Ctrl-C (type byte `0x03`) once the script is ready. The script must
/// see the Ctrl-C, and the wrapper must outlive it and report the script's exit
/// with code 42 to the deck, so Ctrl-C reaches Codex rather than ending the
/// wrapper first.
#[spec("codex/wrap/012")]
#[test]
fn codex_wrap_012_ctrl_c_in_a_pane_reaches_codex_and_not_the_wrapper() {
    let dir = scratch();
    let child = script(dir.path(), "ctrl-c-child.js", CTRL_C_CHILD_JS);
    let endpoint = HookEndpoint::serve();
    let pane = Pane::start(
        dir.path(),
        &format!("node {}", child.display()),
        Some(&endpoint),
        &[],
    );
    pane.wait_for("W5:ready", SCREEN_LIMIT).unwrap();
    pane.type_bytes(b"\x03");
    pane.wait_for("W5:got-ctrl-c", SCREEN_LIMIT).unwrap();
    let events = endpoint.until_final(SCREEN_LIMIT);
    let last = events.last().filter(|event| is_final(event));
    assert_eq!(
        last.and_then(|e| e.metadata.get(WRAPPER_CHILD_EXIT_METADATA_KEY))
            .map(String::as_str),
        Some("42"),
        "the wrapper reports the script's own exit; events {}; the pane shows {:?}",
        shown(&events),
        pane.screen()
    );
}

/// Scenario: Start a Codex pane whose command prints a line and exits at once
/// (`cmd /c echo <sentinel>`). After the wrapper reports the exit to the deck
/// as `Idle` with code 0, the pane must show the line: output written just
/// before the exit is not lost when the wrapper's console closes.
#[spec("codex/wrap/013")]
#[test]
fn codex_wrap_013_output_just_before_the_exit_reaches_the_pane() {
    let dir = scratch();
    let sentinel = format!("W6:sentinel-{}", unique());
    let endpoint = HookEndpoint::serve();
    let pane = Pane::start(
        dir.path(),
        &format!("cmd /c echo {sentinel}"),
        Some(&endpoint),
        &[],
    );
    let events = endpoint.until_final(SCREEN_LIMIT);
    let last = events.last().filter(|event| is_final(event));
    assert!(
        last.is_some_and(|e| e.event_type == EventType::Idle
            && e.metadata
                .get(WRAPPER_CHILD_EXIT_METADATA_KEY)
                .map(String::as_str)
                == Some("0")),
        "the wrapper reports the exit as Idle with code 0; events {}; the pane shows {:?}",
        shown(&events),
        pane.screen()
    );
    pane.wait_for(&sentinel, Duration::from_secs(5)).unwrap();
}

/// Stands in for Codex with a tool running: starts a long `ping`, writes its own
/// pid and the `ping`'s to `DAD_TEST_PIDS`, and stays.
const TREE_CHILD_JS: &str = "const { spawn } = require('child_process');\n\
     const tool = spawn('ping', ['-n', '600', '127.0.0.1'], { stdio: 'ignore' });\n\
     require('fs').writeFileSync(process.env.DAD_TEST_PIDS, JSON.stringify([process.pid, tool.pid]));\n\
     console.log('W7:ready');\n\
     setInterval(() => {}, 1000);\n";

/// The pids a [`TREE_CHILD_JS`] or [`STANDALONE_CHILD_JS`] script wrote to
/// `path`, once it has.
fn pids_in(path: &Path, limit: Duration) -> Option<Vec<u32>> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(pids) = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
        {
            return Some(pids);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Scenario: Start a Codex pane whose script starts a long-running `ping`, and
/// close the pane once both run. Within 15 seconds neither the script, nor the
/// `ping`, nor the process the pane started may still be running.
#[spec("codex/wrap/014")]
#[test]
fn codex_wrap_014_closing_a_codex_pane_ends_codex_and_what_it_started() {
    let dir = scratch();
    let child = script(dir.path(), "tree-child.js", TREE_CHILD_JS);
    let pids_file = dir.path().join("pids.json");
    let pane = Pane::start(
        dir.path(),
        &format!("node {}", child.display()),
        None,
        &[("DAD_TEST_PIDS", pids_file.to_str().unwrap())],
    );
    let mut reaper = Reaper::default();
    pane.wait_for("W7:ready", SCREEN_LIMIT).unwrap();
    let mut pids = pids_in(&pids_file, SCREEN_LIMIT).expect("the script wrote its pids");
    pids.extend(pane.registry.child_pid(&pane.id));
    reaper.0.extend(&pids);
    assert!(
        pids.iter().all(|pid| alive(*pid)),
        "precondition: {pids:?} all run"
    );
    pane.registry.close_agent(&pane.id).expect("close the pane");
    let left = still_running_after(&pids, Duration::from_secs(15));
    assert!(
        left.is_empty(),
        "still running after the pane closed: {left:?} of {pids:?}"
    );
}

/// Stands in for Codex started by hand: writes its pid to `DAD_TEST_PIDS`, and
/// stays.
const STANDALONE_CHILD_JS: &str = "require('fs').writeFileSync(process.env.DAD_TEST_PIDS, JSON.stringify([process.pid]));\n\
     setInterval(() => {}, 1000);\n";

/// Scenario: Run the wrapper on its own, outside any pane, around a Node script
/// that stays, and end the wrapper with `TerminateProcess` (what Task Manager's
/// End task does) once the script runs. Within 10 seconds the script must no
/// longer be running: Codex cannot outlive its wrapper.
#[spec("codex/wrap/015")]
#[test]
fn codex_wrap_015_codex_does_not_outlive_a_standalone_wrapper() {
    let dir = scratch();
    let child = script(dir.path(), "standalone-child.js", STANDALONE_CHILD_JS);
    let pids_file = dir.path().join("pids.json");
    let mut wrapper = Command::new(DECK)
        .args(["wrap", "--agent", "codex", "--", "node"])
        .arg(&child)
        .current_dir(dir.path())
        .env("CODEX_HOME", dir.path().join("codex-home"))
        .env("DOT_AGENT_DECK_SOCKET", nowhere())
        .env("DAD_TEST_PIDS", &pids_file)
        .env_remove("DOT_AGENT_DECK_PANE_ID")
        .env_remove("DOT_AGENT_DECK_AGENT_ID")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the wrapper");
    let stderr = drain(wrapper.stderr.take().unwrap());
    let mut reaper = Reaper(vec![wrapper.id()]);
    let Some(pids) = pids_in(&pids_file, SCREEN_LIMIT) else {
        let _ = wrapper.kill();
        let status: Option<ExitStatus> = wrapper.wait().ok();
        panic!(
            "the script never ran; the wrapper ended {status:?} with stderr {:?}",
            String::from_utf8_lossy(
                &stderr
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap_or_default()
            )
        );
    };
    reaper.0.extend(&pids);
    assert!(alive(pids[0]), "precondition: the script runs");
    wrapper.kill().expect("terminate the wrapper");
    let _ = wrapper.wait();
    let left = still_running_after(&pids, Duration::from_secs(10));
    assert!(left.is_empty(), "the script outlived its wrapper: {left:?}");
}

/// npm's three files for `codex` in `dir`, as `npm install -g @openai/codex`
/// writes them: a Unix `sh` script Windows cannot run, a `.cmd` and a `.ps1`.
/// The script writes its arguments and `DAD_TEST_X` to `DAD_TEST_RECORD`, unless
/// it is asked for its app-server or its version, which the deck's hook set-up
/// may do and which it refuses at once.
fn npm_codex(dir: &Path) {
    script(
        dir,
        "codex",
        "#!/bin/sh\nexec node \"$(dirname \"$0\")/codex.js\" \"$@\"\n",
    );
    script(
        dir,
        "codex.cmd",
        "@ECHO off\r\nnode \"%~dp0codex.js\" %*\r\n",
    );
    script(
        dir,
        "codex.ps1",
        "& node \"$PSScriptRoot/codex.js\" $args\n",
    );
    script(
        dir,
        "codex.js",
        "const args = process.argv.slice(2);\n\
         if (args[0] === 'app-server' || args.includes('--version')) process.exit(1);\n\
         require('fs').writeFileSync(process.env.DAD_TEST_RECORD,\n\
           JSON.stringify({ args, x: process.env.DAD_TEST_X ?? null }));\n\
         console.log('codex:running');\n\
         setTimeout(() => {}, 60000);\n",
    );
}

/// Scenario: Put the deck in a folder whose name holds a space, npm's `codex`
/// files on the pane's `PATH`, and start Codex panes with a plain command, one
/// that sets a variable first (`set X=1&& codex go`), and one with a quoted
/// argument holding `&` and `%`. Each time the deck's line must run through the
/// real `cmd.exe`, the wrapper must start npm's `codex.cmd`, and Codex must get
/// exactly the arguments typed (a direct Codex with the deck's embedded-mode
/// pair in front) and the variable set.
#[spec("codex/wrap/016")]
#[test]
fn codex_wrap_016_a_codex_command_runs_through_cmd_as_typed() {
    let dir = scratch();
    let deck = dir.path().join("deck folder").join("dot-agent-deck.exe");
    std::fs::create_dir_all(deck.parent().unwrap()).unwrap();
    if std::fs::hard_link(DECK, &deck).is_err() {
        std::fs::copy(DECK, &deck).expect("copy the built deck");
    }
    // The path the rewrite names: the test seam for this build's own path,
    // which in use is wherever the deck is installed.
    // SAFETY: Windows' environment is safe to change from any thread.
    unsafe { std::env::set_var("DOT_AGENT_DECK_WRAP_BIN", &deck) };
    let tools = dir.path().join("tools");
    npm_codex(&tools);
    let path = std::env::join_paths(std::iter::once(tools.clone()).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap()
    .into_string()
    .unwrap();
    let record = dir.path().join("record.json");
    let mut failures = Vec::new();
    for (command, args, x) in [
        (
            r#"codex --model mini "fix the bug""#,
            vec![
                "-c",
                "shell_environment_policy.set={}",
                "--model",
                "mini",
                "fix the bug",
            ],
            None,
        ),
        ("set DAD_TEST_X=1&& codex go", vec!["go"], Some("1")),
        (
            r#"codex --say "a & b, 100%""#,
            vec!["--say", "a & b, 100%"],
            None,
        ),
    ] {
        let _ = std::fs::remove_file(&record);
        let pane = Pane::start(
            dir.path(),
            command,
            None,
            &[
                ("PATH", &path),
                ("DAD_TEST_RECORD", record.to_str().unwrap()),
            ],
        );
        let ran = pane.wait_for("codex:running", SCREEN_LIMIT);
        let recorded: Option<serde_json::Value> = std::fs::read_to_string(&record)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok());
        let expected = serde_json::json!({ "args": args, "x": x });
        match (ran, recorded) {
            (Ok(()), Some(recorded)) if recorded == expected => {}
            (ran, recorded) => failures.push(format!(
                "`{command}`: Codex recorded {recorded:?}, expected {expected}; {ran:?}"
            )),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
