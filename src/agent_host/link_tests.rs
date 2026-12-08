//! The agent host served in-process on a Unix socket and driven over a real
//! link: the pieces the e2e tier's `substrate/host/*` tests drive through
//! the binary, checked here without one.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use super::{HostOptions, LISTEN_ADDR_FILE, Listen};
use crate::agent_link::frame::{
    Attach, Event, Frame, HostState, LINK_VERSION, LinkError, MIN_LINK_VERSION, Sequenced,
    StartSpec,
};
use crate::agent_link::log::Bound;
use crate::agent_link::session::{self, Inbound, LinkEnd, PumpOptions};
use crate::agent_link::transport::{DirectTransport, LinkTransport, open_link};

struct Served {
    _dir: tempfile::TempDir,
    socket: std::path::PathBuf,
    hook_socket: std::path::PathBuf,
}

async fn serve_host() -> Served {
    let dir = crate::test_temp::tempdir().expect("a scratch dir");
    let socket = dir.path().join("l.sock");
    let hook_socket = dir.path().join("run").join("h.sock");
    let options = HostOptions {
        listen: Listen::Unix(socket.clone()),
        state: dir.path().join("state"),
        hook_socket: hook_socket.clone(),
        home: dir.path().join("home"),
        work: dir.path().join("work"),
        agent_uid: None,
        exe: std::env::current_exe().unwrap(),
        exit_with_parent: false,
    };
    let state = options.state.clone();
    tokio::spawn(super::serve(options));
    for _ in 0..200 {
        if state.join(LISTEN_ADDR_FILE).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        std::fs::read_to_string(state.join(LISTEN_ADDR_FILE)).unwrap(),
        format!("unix:{}", socket.display())
    );
    Served {
        _dir: dir,
        socket,
        hook_socket,
    }
}

async fn attach(
    socket: &std::path::Path,
    key: &str,
    out_acked: u64,
) -> (
    tokio_tungstenite::WebSocketStream<Box<dyn crate::agent_link::transport::LinkIo>>,
    Frame,
) {
    let io = DirectTransport::Unix(socket.to_path_buf())
        .dial()
        .await
        .expect("dials");
    let mut ws = open_link(io).await.expect("upgrades");
    session::send(
        &mut ws,
        &Frame::Attach(Attach {
            link: LINK_VERSION,
            min_link: MIN_LINK_VERSION,
            daemon_version: "test".into(),
            session_key: key.into(),
            out_acked,
        }),
    )
    .await
    .unwrap();
    let reply = session::recv(&mut ws).await.expect("a reply");
    (ws, reply)
}

fn start(generation: u32, command: &str) -> Sequenced {
    Sequenced::Start(StartSpec {
        generation,
        agent_type: None,
        command: Some(command.into()),
        shell: Some("/bin/sh".into()),
        cwd: None,
        env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "p-test".into())],
        rows: 24,
        cols: 80,
        role: None,
    })
}

/// Read until `pred` holds over the output seen so far.
async fn output_until(
    rx: &mut mpsc::Receiver<Inbound>,
    seen: &mut String,
    events: &mut Vec<Event>,
    pred: impl Fn(&str, &[Event]) -> bool,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !pred(seen, events) {
        let next = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out; output so far: {seen:?}, events {events:?}"))
            .expect("pump alive");
        match next {
            Inbound::Seq(Sequenced::Out { bytes, .. }) => {
                seen.push_str(&String::from_utf8_lossy(&bytes))
            }
            Inbound::Seq(Sequenced::Event(event)) => events.push(event),
            _ => {}
        }
    }
}

/// `/readyz` answers before anything attached, and other paths do not.
#[tokio::test]
async fn readyz_answers_at_once() {
    let served = serve_host().await;
    let mut stream = tokio::net::UnixStream::connect(&served.socket)
        .await
        .unwrap();
    stream
        .write_all(b"GET /readyz HTTP/1.1\r\nHost: agent\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(reply.ends_with("ok"), "{reply}");
}

/// The host boots empty; the first attach claims it and the START starts
/// the agent, whose output, environment and exit arrive over the link; a
/// later attach with the same key resumes without restarting it, a stranger's
/// key is refused, keystrokes reach the agent, a SIGNAL ends it, and a hook
/// connection inside the host arrives as one hook event with the daemon's
/// reply written back to it.
#[tokio::test]
async fn the_first_attach_starts_and_a_second_resumes() {
    let served = serve_host().await;
    let key = "c".repeat(64);
    let (ws, hello) = attach(&served.socket, &key, 0).await;
    let Frame::Hello(hello) = hello else {
        panic!("hello: {hello:?}")
    };
    assert_eq!(hello.state, HostState::Empty);
    assert_eq!(hello.generation, 0);

    let end = Arc::new(LinkEnd::new(Bound::DAEMON));
    let (tx, mut rx) = session::deliver_queue();
    end.push(start(
        1,
        "printf 'pane=%s home=%s\\n' \"$DOT_AGENT_DECK_PANE_ID\" \"$HOME\"; while read l; do echo \"got:$l\"; done",
    ))
    .unwrap();
    let pump_end = Arc::clone(&end);
    let pump_tx = tx.clone();
    let first = tokio::spawn(async move {
        session::pump(
            ws,
            &pump_end,
            hello.in_applied,
            &pump_tx,
            PumpOptions { ping_every: None },
        )
        .await
    });
    let (mut seen, mut events) = (String::new(), Vec::new());
    output_until(&mut rx, &mut seen, &mut events, |s, _| {
        s.contains("pane=p-test")
    })
    .await;
    assert!(seen.contains("home="), "{seen}");
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::Started {
                generation: 1,
                pid: Some(_),
                ..
            }
        )),
        "{events:?}"
    );

    // A stranger's key is refused; the live connection is untouched.
    let (_ws, refused) = attach(&served.socket, &"d".repeat(64), 0).await;
    assert!(
        matches!(&refused, Frame::Error(LinkError { code, .. }) if code == LinkError::UNAUTHORIZED),
        "{refused:?}"
    );

    // The same key replaces the connection and finds the agent running.
    let (ws, hello) = attach(&served.socket, &key, end.applied()).await;
    let Frame::Hello(hello) = hello else {
        panic!("hello: {hello:?}")
    };
    assert_eq!(hello.state, HostState::Running, "not restarted");
    assert_eq!(hello.generation, 1);
    first.abort();
    let pump_end = Arc::clone(&end);
    let second = tokio::spawn(async move {
        session::pump(
            ws,
            &pump_end,
            hello.in_applied,
            &tx,
            PumpOptions { ping_every: None },
        )
        .await
    });
    end.push(Sequenced::In(b"hello\r".to_vec())).unwrap();
    output_until(&mut rx, &mut seen, &mut events, |s, _| {
        s.contains("got:hello")
    })
    .await;

    // A hook connection inside the host becomes one hook event, and the
    // daemon's reply reaches the connection.
    let hook_socket = served.hook_socket.clone();
    let hook = tokio::spawn(async move {
        let mut stream = tokio::net::UnixStream::connect(hook_socket).await.unwrap();
        stream.write_all(b"{\"event\":\"x\"}\n").await.unwrap();
        stream.shutdown().await.unwrap();
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).await.unwrap();
        reply
    });
    output_until(&mut rx, &mut seen, &mut events, |_, e| {
        e.iter().any(|e| matches!(e, Event::Hook { .. }))
    })
    .await;
    let (conn, bytes) = events
        .iter()
        .find_map(|e| match e {
            Event::Hook { conn, .. } => Some((*conn, e.hook_bytes().unwrap())),
            _ => None,
        })
        .unwrap();
    assert_eq!(bytes, b"{\"event\":\"x\"}\n");
    end.control(Frame::HookReply {
        conn,
        fin: true,
        bytes: b"ack\n".to_vec(),
    });
    assert_eq!(hook.await.unwrap(), b"ack\n");

    end.push(Sequenced::Signal {
        generation: 1,
        signo: libc::SIGTERM,
    })
    .unwrap();
    output_until(&mut rx, &mut seen, &mut events, |_, e| {
        e.iter()
            .any(|e| matches!(e, Event::Exited { generation: 1, .. }))
    })
    .await;
    second.abort();
}

/// A hook connection longer than one link frame carries is refused whole,
/// so it never sits unsendable in the host's log, and the next, ordinary
/// hook still arrives.
#[tokio::test]
async fn an_oversized_hook_is_refused_and_the_next_one_arrives() {
    let served = serve_host().await;
    let (ws, hello) = attach(&served.socket, &"e".repeat(64), 0).await;
    let Frame::Hello(hello) = hello else {
        panic!("hello: {hello:?}")
    };
    let end = Arc::new(LinkEnd::new(Bound::DAEMON));
    let (tx, mut rx) = session::deliver_queue();
    let pump_end = Arc::clone(&end);
    let pump = tokio::spawn(async move {
        session::pump(
            ws,
            &pump_end,
            hello.in_applied,
            &tx,
            PumpOptions { ping_every: None },
        )
        .await
    });

    let hook_socket = served.hook_socket.clone();
    let mut big = tokio::net::UnixStream::connect(&hook_socket).await.unwrap();
    let payload = vec![b'x'; crate::agent_link::frame::MAX_HOOK_BYTES + 1];
    // The host may close before every byte is written.
    let _ = big.write_all(&payload).await;
    let _ = big.shutdown().await;
    let mut rest = Vec::new();
    let _ = big.read_to_end(&mut rest).await;

    let small = tokio::spawn(async move {
        let mut stream = tokio::net::UnixStream::connect(hook_socket).await.unwrap();
        stream.write_all(b"{\"small\":1}\n").await.unwrap();
        stream.shutdown().await.unwrap();
        let mut reply = Vec::new();
        let _ = stream.read_to_end(&mut reply).await;
    });
    let (mut seen, mut events) = (String::new(), Vec::new());
    output_until(&mut rx, &mut seen, &mut events, |_, e| {
        e.iter().any(|e| matches!(e, Event::Hook { .. }))
    })
    .await;
    let hooks: Vec<Vec<u8>> = events.iter().filter_map(Event::hook_bytes).collect();
    assert_eq!(
        hooks,
        vec![b"{\"small\":1}\n".to_vec()],
        "only the small hook"
    );
    let conn = events
        .iter()
        .find_map(|e| match e {
            Event::Hook { conn, .. } => Some(*conn),
            _ => None,
        })
        .unwrap();
    end.control(Frame::HookReply {
        conn,
        fin: true,
        bytes: Vec::new(),
    });
    small.await.unwrap();
    pump.abort();
}
