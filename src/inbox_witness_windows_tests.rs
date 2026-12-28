//! How a hook leaves its witness behind on Windows (PRD #2828), where one
//! direction of a pipe cannot be closed and a child is given every handle it
//! may inherit.

use std::ffi::OsString;
use std::os::windows::io::AsRawHandle as _;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt as _;
use windows_sys::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation};

use super::*;
use crate::inbox_oneshot::DeferredReport;
use crate::platform::ipc::{IpcClient, IpcListener};
use crate::platform::proc::spawn_detached;

const WAIT: Duration = Duration::from_secs(30);

#[test]
fn the_witness_reports_the_batch_and_lets_the_connection_go_while_it_watches_on() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pipe = PathBuf::from(format!(
        r"\\.\pipe\dot-agent-deck-test-witness-{}",
        std::process::id()
    ));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let listener = runtime
        .block_on(async { IpcListener::bind(&pipe) })
        .expect("bind");
    let connecting = std::thread::spawn(move || IpcClient::connect(&pipe));
    let mut daemon = runtime.block_on(listener.accept()).expect("accept");
    let connection = connecting
        .join()
        .unwrap()
        .expect("connect")
        .into_duplex()
        .expect("a stream");

    // A turn no transcript ever settles: the witness watches on for it.
    let plan = Plan {
        transcript: TranscriptMark {
            path: dir.path().join("session.jsonl"),
            offset: 0,
        },
        within_ms: 100,
        batch: Some(DeferredReport {
            not_handed: vec![InboxAttemptRef {
                id: "m-abcdefgh-0123456789abcdef".into(),
                a: 1,
                e: 1,
            }],
            ..DeferredReport::default()
        }),
        cut: false,
        degraded: None,
        native: Vec::new(),
        turn: Some(PromptTurn {
            nonce: "nonce".into(),
            session_id: "session".into(),
            cwd: None,
            prompt_len: 6,
            prompt_sha256: "0".repeat(64),
        }),
        sender: claude_hooks(),
    };
    let watching = std::thread::spawn(move || witness(Some(connection), plan));

    let (line, ended) = runtime.block_on(async {
        let mut line = Vec::new();
        let mut some = [0; 512];
        let read = tokio::time::timeout(WAIT, async {
            while !line.ends_with(b"\n") {
                match daemon.read(&mut some).await {
                    Ok(n @ 1..) => line.extend_from_slice(&some[..n]),
                    other => panic!("the report never came whole: {other:?}"),
                }
            }
        });
        read.await.expect("the witness never reported");
        // Ended, or broken, as a pipe whose other end is gone can read.
        let ended = tokio::time::timeout(Duration::from_secs(2), daemon.read(&mut some)).await;
        (line, ended.map(|read| matches!(read, Ok(0) | Err(_))))
    });
    let line = String::from_utf8(line).expect("text");
    assert!(line.contains("m-abcdefgh-0123456789abcdef"), "{line}");
    assert_eq!(ended, Ok(true), "the witness keeps the connection open");
    assert!(
        !watching.is_finished(),
        "the witness has ended, so this shows nothing about one that watches on"
    );
}

/// Not a test of its own: a child [`started`] starts. It writes its last
/// argument to the folder the one before it names, and stays until a file
/// `stop` is there.
#[test]
fn stand_in_child() {
    let mut args = std::env::args_os().rev();
    let (Some(last), Some(dir)) = (args.next(), args.next()) else {
        return;
    };
    let Some(dir) = dir
        .to_str()
        .and_then(|dir| dir.strip_prefix(FOLDER))
        .map(PathBuf::from)
    else {
        return;
    };
    let partial = dir.join("argument.partial");
    std::fs::write(&partial, last.to_str().expect("UTF-8")).expect("write");
    std::fs::rename(partial, dir.join("argument")).expect("publish");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !dir.join("stop").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What the argument that names the child's folder starts with.
const FOLDER: &str = "dad-test-folder=";

/// Start [`stand_in_child`] with `argument` last, and answer what it received
/// as that once it runs.
fn started(dir: &std::path::Path, argument: &str) -> String {
    let module = module_path!().split_once("::").expect("a path").1;
    let args: Vec<OsString> = vec![
        "--exact".into(),
        format!("{module}::stand_in_child").into(),
        "--nocapture".into(),
        format!("{FOLDER}{}", dir.display()).into(),
        argument.into(),
    ];
    let this = std::env::current_exe().expect("this test");
    spawn_detached(&this, &args, None, None).expect("start the child");
    let received = dir.join("argument");
    let deadline = Instant::now() + WAIT;
    while !received.exists() {
        assert!(Instant::now() < deadline, "the child never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::fs::read_to_string(received).expect("read it")
}

#[test]
fn a_detached_process_gets_an_argument_with_quotes_and_backslashes_unchanged() {
    for argument in [
        r#"{"path":"C:\\Users\\a b\\s.jsonl","said":"\"yes\""}"#,
        r#"ends in a backslash \"#,
        r#"two before a quote \\" and after"#,
        "",
        "two  blanks and a tab\t",
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let received = started(dir.path(), argument);
        std::fs::write(dir.path().join("stop"), "").expect("let it end");
        assert_eq!(received, argument);
    }
}

#[test]
fn a_detached_process_does_not_hold_a_handle_it_was_not_given() {
    let (mut reader, writer) = std::io::pipe().expect("a pipe");
    // As a hook's stdout is: one this process lets its children inherit.
    // SAFETY: an open handle of this process's own.
    let set = unsafe {
        SetHandleInformation(
            writer.as_raw_handle() as HANDLE,
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    };
    assert_ne!(set, 0, "{}", std::io::Error::last_os_error());
    let dir = tempfile::tempdir().expect("tempdir");
    started(dir.path(), "any");
    drop(writer);
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tell.send(reader.read(&mut [0; 1]));
    });
    // The child runs on, so only a copy of the handle in it could keep the
    // pipe open.
    let ended = told.recv_timeout(Duration::from_secs(5));
    std::fs::write(dir.path().join("stop"), "").expect("let it end");
    assert!(
        matches!(ended, Ok(Ok(0))),
        "the child holds the pipe's other end: {ended:?}"
    );
}
