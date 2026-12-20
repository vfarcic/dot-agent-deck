//! What only Windows can get wrong in how a message reaches an agent (PRD
//! #2828), beside what `tests/inbox_receivers.rs` asks on every platform:
//! Claude Code runs its hooks through Git Bash there, and a pipe's end is told
//! to its readers another way than a Unix socket's. Catalog area
//! `inbox/windows-receivers`.
//!
//! Fast tier, because `build-windows` runs no other: no agent and no
//! credential.
#![cfg(windows)]

#[path = "support/windows_deck.rs"]
mod windows_deck;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use dot_agent_deck::daemon_client::{GatedQuery, StartAgentOptions};
use dot_agent_deck::inbox::{MessageSummary, StateName};
use dot_agent_deck::inbox_hub::{ADAPTER_INTEGRATION, PostOrigin};
use dot_agent_deck::platform::ipc::IpcListener;
use serde_json::{Value, json};
use spec::spec;
use tokio::io::{AsyncBufReadExt as _, BufReader};
use windows_deck::*;

const DECK: &str = env!("CARGO_BIN_EXE_dot-agent-deck");
const GIT_BASH: &str = r"C:\Program Files\Git\bin\bash.exe";
const PANE: &str = "git-bash-pane";

/// Not a test of its own: an agent that runs one hook through Git Bash, as
/// Claude Code on Windows does, with `prompt` from its folder on the hook's
/// stdin. It leaves the hook's `answer`, then in `processes` the pid of every
/// process of its pane, one to a line, and stays.
#[test]
fn stand_in_running_a_hook_through_git_bash() {
    let Some(dir) = stand_in_dir() else {
        return;
    };
    let prompt = written(&dir, "prompt");
    let mut hook = Command::new(GIT_BASH)
        .arg("-c")
        .arg(format!("'{DECK}' hook --agent claude-code"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start Git Bash");
    hook.stdin
        .take()
        .expect("piped")
        .write_all(prompt.as_bytes())
        .expect("write the hook's input");
    let output = hook.wait_with_output().expect("wait for the hook");
    publish(
        &dir,
        "answer",
        &json!({
            "ended": output.status.to_string(),
            "stdout": String::from_utf8_lossy(&output.stdout),
            "stderr": String::from_utf8_lossy(&output.stderr),
        })
        .to_string(),
    );
    let processes: Vec<_> = processes_of_this_job().iter().map(u32::to_string).collect();
    publish(&dir, "processes", &processes.join("\n"));
    std::thread::sleep(Duration::from_secs(120));
}

/// The pids of the processes in the job this process is in, which for an agent
/// is its pane's.
fn processes_of_this_job() -> Vec<u32> {
    use windows_sys::Win32::System::JobObjects::{
        JobObjectBasicProcessIdList, QueryInformationJobObject,
    };
    // Two counts of 32 bits, then the pids, each as wide as a pointer.
    let mut list = [0_usize; 257];
    // SAFETY: a null handle names this process's own job, the buffer is
    // aligned for the structure, and its true size is given.
    let answered = unsafe {
        QueryInformationJobObject(
            std::ptr::null_mut(),
            JobObjectBasicProcessIdList,
            list.as_mut_ptr().cast(),
            std::mem::size_of_val(&list) as u32,
            std::ptr::null_mut(),
        )
    };
    assert_ne!(answered, 0, "{}", std::io::Error::last_os_error());
    let listed = list[0] >> 32;
    list[1..=listed].iter().map(|&pid| pid as u32).collect()
}

/// A pane whose agent has just run the prompt hook for a message.
struct Asked {
    agent: String,
    message: String,
    transcript: PathBuf,
    /// What the hook handed over.
    context: String,
    processes: Vec<u32>,
}

/// Start a pane, post `body` to it, and have its agent submit the deck's notice
/// of it through the prompt hook, run by Git Bash.
fn ask(daemon: &Daemon, body: &str) -> Asked {
    assert!(
        Path::new(GIT_BASH).is_file(),
        "Git for Windows is not installed at {GIT_BASH}; this test needs it"
    );
    let dir = daemon.dir.path().join(body);
    std::fs::create_dir_all(&dir).expect("create the agent's folder");
    let folder = dir.to_str().expect("UTF-8").to_string();
    let agent = daemon.start_agent_with(StartAgentOptions {
        command: Some(stand_in("stand_in_running_a_hook_through_git_bash")),
        cwd: Some(folder.clone()),
        env: vec![
            ("DOT_AGENT_DECK_PANE_ID".into(), PANE.into()),
            (STAND_IN_DIR.into(), folder),
        ],
        ..StartAgentOptions::default()
    });
    let posted = daemon
        .runtime
        .block_on(daemon.client().post_message(
            PANE,
            Some(&agent),
            "a task",
            body,
            None,
            PostOrigin::Seed,
        ))
        .expect("post a message");
    let GatedQuery::Answered(message) = posted else {
        panic!("the daemon has no inbox: {posted:?}");
    };
    let transcript = dir.join("session.jsonl");
    std::fs::write(
        &transcript,
        "{\"type\":\"summary\",\"summary\":\"earlier\"}\n",
    )
    .expect("write the transcript");
    publish(
        &dir,
        "prompt",
        &json!({"session_id": "claude-session", "hook_event_name": "UserPromptSubmit",
            "prompt": format!(
                " dot-agent-deck: message {message} waiting, run: dot-agent-deck inbox fetch"),
            "cwd": dir, "transcript_path": transcript})
        .to_string(),
    );
    let answer: Value = serde_json::from_str(&written(&dir, "answer")).expect("an answer");
    let printed: Value =
        serde_json::from_str(answer["stdout"].as_str().expect("text")).unwrap_or_default();
    let context = printed["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert_eq!(
        context.matches(body).count(),
        1,
        "the hook Git Bash ran did not hand the message over: {answer}"
    );
    let processes = written(&dir, "processes")
        .lines()
        .map(|pid| pid.parse().expect("a pid"))
        .collect();
    Asked {
        agent,
        message,
        transcript,
        context,
        processes,
    }
}

impl Asked {
    fn message(&self, daemon: &Daemon) -> MessageSummary {
        let listed = daemon
            .runtime
            .block_on(daemon.client().list_inbox(Some(PANE)))
            .expect("list the messages");
        let GatedQuery::Answered(messages) = listed else {
            panic!("the daemon has no inbox");
        };
        messages
            .into_iter()
            .find(|message| message.id.to_string() == self.message)
            .expect("the message")
    }

    /// Have the transcript show that Claude Code took what the hook printed.
    fn show_taken(&self) {
        let taken = json!({"type": "attachment", "attachment": {
            "type": "hook_additional_context", "content": [self.context],
            "hookName": "UserPromptSubmit", "hookEvent": "UserPromptSubmit"}});
        let mut transcript = std::fs::OpenOptions::new()
            .append(true)
            .open(&self.transcript)
            .expect("open the transcript");
        writeln!(transcript, "{taken}").expect("append to the transcript");
    }
}

/// The file names of `pids` that still run, with their pids.
fn running(pids: &[u32]) -> Vec<(u32, String)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    // SAFETY: no pointer is passed; the handle is checked below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    assert_ne!(snapshot, INVALID_HANDLE_VALUE);
    // SAFETY: plain old data for which zeroes are valid.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut found = Vec::new();
    // SAFETY: the snapshot is open and the entry says its size.
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) };
    while more != 0 {
        if pids.contains(&entry.th32ProcessID) {
            let name = String::from_utf16_lossy(&entry.szExeFile);
            let name = name.split('\0').next().unwrap_or_default();
            found.push((entry.th32ProcessID, name.to_string()));
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot, &mut entry) };
    }
    // SAFETY: opened above and closed once.
    unsafe { CloseHandle(snapshot) };
    found
}

/// Scenario: An agent submits the deck's notice, and its prompt hook, run through Git Bash as Claude Code runs it on Windows, hands it the message. The hook has long ended when the session's transcript shows that the agent took it, and the message is settled then.
#[spec("inbox/windows-receivers/001")]
#[test]
fn windows_receivers_001_a_hook_run_by_git_bash_settles_the_message() {
    let daemon = Daemon::start(Start::Detached);
    let asked = ask(&daemon, "GIT-BASH-TASK-94d1");
    assert_ne!(asked.message(&daemon).state, StateName::Acknowledged);
    asked.show_taken();
    assert!(
        wait_until(WAIT, || asked.message(&daemon).state
            == StateName::Acknowledged),
        "the transcript shows the message and it never settled: {:?}; still running in the pane: {:?}",
        asked.message(&daemon),
        running(&asked.processes)
    );
    assert_eq!(asked.message(&daemon).deliveries, 1);
}

/// Scenario: A prompt hook run through Git Bash has handed an agent its message and left a process behind that waits for the session's transcript. Closing the pane before the transcript shows anything ends every process of the pane, that one too.
#[spec("inbox/windows-receivers/002")]
#[test]
fn windows_receivers_002_closing_the_pane_ends_what_the_hook_left_running() {
    let daemon = Daemon::start(Start::Detached);
    let asked = ask(&daemon, "GIT-BASH-CLOSED-TASK-0ce8");
    let before = running(&asked.processes);
    assert!(
        before
            .iter()
            .any(|(_, name)| name.eq_ignore_ascii_case("dot-agent-deck.exe")),
        "nothing waits for the transcript once the hook has ended: {before:?}"
    );
    daemon
        .runtime
        .block_on(daemon.client().stop_agent(&asked.agent))
        .expect("close the pane");
    assert!(
        wait_until(WAIT, || running(&asked.processes).is_empty()),
        "still running after the pane closed: {:?}",
        running(&asked.processes)
    );
}

/// Scenario: The message stream OpenCode and Pi use is started against a pipe the test serves, which takes its request and closes. The command ends by itself with exit code 0, its input still open.
#[spec("inbox/windows-receivers/003")]
#[test]
fn windows_receivers_003_the_stream_ends_when_the_daemon_closes_it() {
    let runtime = runtime();
    let dir = test_temp::tempdir().expect("tempdir");
    let pipe = format!(
        r"\\.\pipe\dad-stream-end-{}-{}",
        std::process::id(),
        dir.path().file_name().expect("named").to_string_lossy()
    );
    let listener = runtime
        .block_on(async { IpcListener::bind(Path::new(&pipe)) })
        .expect("serve the pipe");
    let mut command = Command::new(DECK);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("DOT_AGENT_DECK_") {
            command.env_remove(name);
        }
    }
    let mut stream = command
        .args(["inbox", "wait", "--agent", "opencode", "--stream"])
        .args(["--adapter-integration", &ADAPTER_INTEGRATION.to_string()])
        .env("DOT_AGENT_DECK_SOCKET", &pipe)
        .env("DOT_AGENT_DECK_STATE_DIR", dir.path())
        .env("DOT_AGENT_DECK_PANE_ID", "stream-pane")
        .env("DOT_AGENT_DECK_PANE_CAPABILITY", "not-a-real-token")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start `inbox wait --stream`");

    let request = runtime.block_on(async {
        let asked = tokio::time::timeout(WAIT, async {
            let connection = listener.accept().await.expect("accept the stream");
            let mut connection = BufReader::new(connection);
            let mut request = String::new();
            let _ = connection.read_line(&mut request).await;
            request
        });
        asked.await.unwrap_or_default()
    });

    let deadline = Instant::now() + WAIT;
    let ended = loop {
        match stream.try_wait().expect("ask about the stream") {
            Some(status) => break Some(status),
            None if Instant::now() >= deadline => break None,
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    // Its input stays open until here, so it did not end for that.
    let input = stream.stdin.take();
    let _ = stream.kill();
    drop(input);
    let printed = stream.wait_with_output().expect("collect its output");
    assert!(
        request.contains("inbox_wait"),
        "the stream never asked for messages ({ended:?}): {printed:?}"
    );
    let ended = ended.expect("`inbox wait --stream` still runs after its pipe closed");
    assert_eq!(ended.code(), Some(0), "{printed:?}");
}
