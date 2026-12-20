//! Who is at the other end of a real pipe (PRD #2828), as the daemon asks it
//! before it hands a pane's messages over.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use windows_sys::Win32::Foundation::{ERROR_NO_TOKEN, HANDLE};
use windows_sys::Win32::Security::TOKEN_QUERY;
use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};

use super::{peer_is_same_user, peer_pid};
use crate::platform::ipc::{IpcClient, IpcListener, IpcStream};
use crate::platform::peercred::same_user;

const WAIT: Duration = Duration::from_secs(30);

/// Names the pipe a client process connects to; set only for one.
const PIPE: &str = "DAD_TEST_PEER_PIPE";

/// Not a test of its own: a client that connects, says nothing and stays
/// until its stdin ends.
#[test]
fn stand_in_client() {
    let Some(pipe) = std::env::var_os(PIPE) else {
        return;
    };
    let _connection = IpcClient::connect(Path::new(&pipe)).expect("connect");
    let _ = std::io::stdin().read_line(&mut String::new());
}

/// A client process connected to this one, and this end of the pipe.
async fn a_client() -> (Child, IpcStream) {
    let pipe = PathBuf::from(format!(
        r"\\.\pipe\dot-agent-deck-test-peer-{}",
        std::process::id()
    ));
    let listener = IpcListener::bind(&pipe).expect("bind");
    let module = module_path!().split_once("::").expect("a path").1;
    let client = Command::new(std::env::current_exe().expect("this test"))
        .args(["--exact", &format!("{module}::stand_in_client")])
        .arg("--nocapture")
        .env(PIPE, &pipe)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .expect("start a client");
    let accepted = tokio::time::timeout(WAIT, listener.accept()).await;
    (client, accepted.expect("nobody connected").expect("accept"))
}

/// Whether this thread runs under an identity other than its process's.
fn is_someone_else() -> bool {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo-handle needs no closing; `token` is a stack value.
    let opened = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) };
    let error = std::io::Error::last_os_error();
    opened != 0 || error.raw_os_error() != Some(ERROR_NO_TOKEN as i32)
}

#[tokio::test]
async fn a_client_of_the_same_user_is_known_before_it_says_anything_and_after_it_ended() {
    let (mut client, stream) = a_client().await;
    assert_eq!(peer_pid(&stream).expect("the client's pid"), client.id());
    assert_eq!(peer_is_same_user(&stream), Some(true), "nothing read yet");
    assert!(!is_someone_else(), "the thread still runs as the client");

    client.kill().expect("end the client");
    client.wait().expect("wait for it");
    assert_eq!(peer_is_same_user(&stream), Some(true), "the client ended");
    assert!(!is_someone_else(), "the thread still runs as the client");
}

#[tokio::test]
async fn the_clients_end_is_not_asked_about_a_client() {
    let pipe = PathBuf::from(format!(
        r"\\.\pipe\dot-agent-deck-test-peer-end-{}",
        std::process::id()
    ));
    let listener = IpcListener::bind(&pipe).expect("bind");
    let connecting = tokio::spawn(async move { IpcStream::connect(&pipe).await });
    let _server = listener.accept().await.expect("accept");
    let client = connecting.await.unwrap().expect("connect");
    assert_eq!(peer_is_same_user(&client), None);
}

#[test]
fn another_account_is_refused_and_an_unreadable_one_is_unknown() {
    let own = "S-1-5-21-1-2-3-1001";
    assert_eq!(same_user(own, Ok(own.into())), Some(true));
    assert_eq!(
        same_user(own, Ok("S-1-5-21-1-2-3-1002".into())),
        Some(false)
    );
    assert_eq!(same_user(own, Ok("S-1-5-18".into())), Some(false));
    let unreadable = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    assert_eq!(same_user(own, Err(unreadable)), None);
}

#[tokio::test]
async fn a_childs_program_is_read_from_its_pid() {
    let (mut client, _stream) = a_client().await;
    let program = crate::platform::proc::executable_of(client.id()).expect("its program");
    assert_eq!(
        std::fs::canonicalize(program).expect("a path"),
        std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap()
    );
    client.kill().expect("end the client");
    client.wait().expect("wait for it");
}
