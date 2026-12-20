//! The agent host served in-process on a Unix socket and driven over a real
//! link: the pieces the e2e tier's `substrate/host/*` tests drive through
//! the binary, checked here without one.

use std::sync::Arc;
use std::time::Duration;

use spec::spec;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use super::{HostOptions, LISTEN_ADDR_FILE, Listen};
use crate::agent_link::frame::{
    Attach, Event, Frame, HostState, LINK_VERSION, LinkError, ListStamp, NetAllow, Sequenced,
    StartSpec,
};
use crate::agent_link::log::Bound;
use crate::agent_link::session::{self, Inbound, LinkEnd, PumpOptions};
use crate::agent_link::transport::{DirectTransport, LinkTransport, open_link};

struct Served {
    _dir: tempfile::TempDir,
    socket: std::path::PathBuf,
    hook_socket: std::path::PathBuf,
    state: std::path::PathBuf,
}

async fn serve_host() -> Served {
    serve_host_with(|_| None).await
}

/// A host whose claim file `claim` writes into its scratch dir, if any.
async fn serve_host_with(
    claim: impl FnOnce(&std::path::Path) -> Option<std::path::PathBuf>,
) -> Served {
    let dir = crate::test_temp::tempdir().expect("a scratch dir");
    let claim_file = claim(dir.path());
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
        claim_file,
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
        state,
    }
}

async fn attach(
    socket: &std::path::Path,
    key: &str,
    out_acked: u64,
) -> (
    crate::agent_link::transport::LinkSocket<Box<dyn crate::agent_link::transport::LinkIo>>,
    Frame,
) {
    attach_as(socket, key, out_acked, false).await
}

/// [`attach`], as a daemon process that `adopt`s the host when set
/// (PRD #2662 M9a).
async fn attach_as(
    socket: &std::path::Path,
    key: &str,
    out_acked: u64,
    adopt: bool,
) -> (
    crate::agent_link::transport::LinkSocket<Box<dyn crate::agent_link::transport::LinkIo>>,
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
            daemon_version: "test".into(),
            session_key: key.into(),
            out_acked,
            adopt,
        }),
    )
    .await
    .unwrap();
    let reply = session::recv(&mut ws).await.expect("a reply");
    (ws, reply)
}

fn start(generation: u32, command: &str) -> Sequenced {
    Sequenced::Start(Box::new(StartSpec {
        generation,
        agent_type: None,
        command: Some(command.into()),
        shell: Some("/bin/sh".into()),
        cwd: None,
        env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "p-test".into())],
        rows: 24,
        cols: 80,
        role: None,
        allow: Vec::new(),
        allow_revision: 0,
        checkout: None,
    }))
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
/// key is refused, keystrokes reach the agent, and a SIGNAL ends it.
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

/// The next logical connection frame for anyone, skipping output and
/// events.
async fn next_conn_frame(rx: &mut mpsc::Receiver<Inbound>) -> Sequenced {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let next = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("a connection frame in time")
            .expect("pump alive");
        if let Inbound::Seq(body) = next
            && body.is_conn()
        {
            return body;
        }
    }
}

/// PRD #2662 M3: while a daemon is attached and the agent runs, a
/// connection to the host's hook socket and one to its agent attach socket
/// each arrive as a logical connection: opened for the running generation,
/// their bytes in order, their half-close; and the daemon's bytes and
/// half-close reach the agent's connection.
#[tokio::test]
async fn a_hook_and_an_attach_connection_are_carried_whole() {
    use crate::agent_link::frame::ConnKind;
    let served = serve_host().await;
    let (ws, hello) = attach(&served.socket, &"f".repeat(64), 0).await;
    let Frame::Hello(hello) = hello else {
        panic!("hello: {hello:?}")
    };
    let end = Arc::new(LinkEnd::new(Bound::DAEMON));
    let (tx, mut rx) = session::deliver_queue();
    // The connections below come from inside the generation, as an agent's
    // do (audit M1): through relays it runs.
    let attach_socket = served.hook_socket.with_file_name(super::ATTACH_SOCKET_NAME);
    let hook_relay = served.hook_socket.with_file_name("relay-hook.sock");
    let attach_relay = served.hook_socket.with_file_name("relay-attach.sock");
    end.push(start(
        1,
        &format!(
            "{}echo ready; exec cat",
            super::test_support::relays(&[
                (&hook_relay, &served.hook_socket),
                (&attach_relay, &attach_socket),
            ])
        ),
    ))
    .unwrap();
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
    let (mut seen, mut events) = (String::new(), Vec::new());
    output_until(&mut rx, &mut seen, &mut events, |s, _| s.contains("ready")).await;

    for (socket, kind) in [
        (hook_relay, ConnKind::Hook),
        (attach_relay, ConnKind::Attach),
    ] {
        let agent = tokio::spawn(async move {
            let mut stream = super::test_support::connect(&socket).await;
            stream.write_all(b"request\n").await.unwrap();
            stream.shutdown().await.unwrap();
            let mut reply = Vec::new();
            stream.read_to_end(&mut reply).await.unwrap();
            reply
        });
        let Sequenced::ConnOpen {
            conn,
            kind: opened,
            generation,
        } = next_conn_frame(&mut rx).await
        else {
            panic!("no CONN_OPEN first");
        };
        assert_eq!((opened, generation), (kind, 1));
        let mut bytes = Vec::new();
        loop {
            match next_conn_frame(&mut rx).await {
                Sequenced::ConnData { conn: c, bytes: b } if c == conn => bytes.extend(b),
                Sequenced::ConnEof { conn: c } if c == conn => break,
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(bytes, b"request\n");
        end.push(Sequenced::ConnData {
            conn,
            bytes: b"answer\n".to_vec(),
        })
        .unwrap();
        end.push(Sequenced::ConnEof { conn }).unwrap();
        assert_eq!(agent.await.unwrap(), b"answer\n", "{kind:?}");
        assert_eq!(
            next_conn_frame(&mut rx).await,
            Sequenced::ConnClose { conn },
            "the host says the connection is over"
        );
    }
    pump.abort();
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
        stream.read_to_end(&mut reply).await.unwrap();
        reply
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
        bytes: b"ack\n".to_vec(),
    });
    assert_eq!(small.await.unwrap(), b"ack\n", "the daemon's reply");
    pump.abort();
}

fn refused_as_unauthorized(reply: &Frame) -> bool {
    matches!(reply, Frame::Error(LinkError { code, .. }) if code == LinkError::UNAUTHORIZED)
}

/// A host created with a claim (an actor's name, ending in the commitment to
/// the provisioning daemon's session key) admits only that key's first
/// attach: another client that reaches it first is refused and claims
/// nothing, the daemon's attach then claims it, and a host whose claim
/// cannot be read admits nobody.
#[tokio::test]
async fn only_the_claimed_key_can_claim_a_fresh_host() {
    let key = crate::agent_link::random_hex(32).unwrap();
    let name = format!("dabcd2345-p1-{}", crate::agent_link::claim_commitment(&key));
    let served = serve_host_with(|dir| {
        let file = dir.join("name");
        std::fs::write(&file, &name).unwrap();
        Some(file)
    })
    .await;
    let stranger = "f".repeat(64);
    let (_ws, refused) = attach(&served.socket, &stranger, 0).await;
    assert!(refused_as_unauthorized(&refused), "{refused:?}");
    let (_daemon, hello) = attach(&served.socket, &key, 0).await;
    assert!(matches!(hello, Frame::Hello(_)), "{hello:?}");
    let (_ws, refused) = attach(&served.socket, &stranger, 0).await;
    assert!(refused_as_unauthorized(&refused), "{refused:?}");

    let unreadable = serve_host_with(|dir| Some(dir.join("missing"))).await;
    let (_ws, refused) = attach(&unreadable.socket, &key, 0).await;
    assert!(refused_as_unauthorized(&refused), "{refused:?}");
}

/// Connections that never send their `ATTACH` cannot pile up: past
/// [`super::server::PRE_AUTH_CONNECTIONS`] the oldest are closed, a
/// readiness probe still gets its answer, and the attached link, which holds
/// no pre-attach slot, keeps working.
#[tokio::test]
async fn idle_connections_are_bounded_and_the_attached_link_survives_them() {
    let served = serve_host().await;
    let (ws, hello) = attach(&served.socket, &"a".repeat(64), 0).await;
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

    let extra = 8;
    let mut idle = Vec::new();
    for _ in 0..super::server::PRE_AUTH_CONNECTIONS + extra {
        idle.push(
            tokio::net::UnixStream::connect(&served.socket)
                .await
                .unwrap(),
        );
        // In order, so the oldest are the ones evicted.
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    // The oldest were closed.
    for stream in idle.iter_mut().take(extra) {
        let mut buf = [0u8; 16];
        let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
            .await
            .expect("an evicted connection is closed");
        assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
    }
    let mut probe = tokio::net::UnixStream::connect(&served.socket)
        .await
        .unwrap();
    probe
        .write_all(b"GET /readyz HTTP/1.1\r\nHost: agent\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut reply = String::new();
    tokio::time::timeout(Duration::from_secs(5), probe.read_to_string(&mut reply))
        .await
        .expect("the probe is answered")
        .unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");

    end.push(start(1, "echo still-attached")).unwrap();
    let (mut seen, mut events) = (String::new(), Vec::new());
    output_until(&mut rx, &mut seen, &mut events, |s, _| {
        s.contains("still-attached")
    })
    .await;
    pump.abort();
}

/// The admission bound itself: past its cap a new slot evicts the oldest
/// held one, and a slot given back frees its place.
#[tokio::test]
async fn the_admission_bound_evicts_the_oldest() {
    let admission = Arc::new(super::server::Admission::new(2));
    let first = admission.admit();
    let second = admission.admit();
    assert_eq!(admission.held(), 2);
    let third = admission.admit();
    assert_eq!(admission.held(), 2);
    tokio::time::timeout(Duration::from_secs(1), first.evicted())
        .await
        .expect("the oldest was evicted");
    drop(second);
    assert_eq!(admission.held(), 1);
    let _fourth = admission.admit();
    assert_eq!(admission.held(), 2);
    drop(first);
    assert_eq!(admission.held(), 2, "an evicted slot is no longer counted");
    drop(third);
    assert_eq!(admission.held(), 1);
}

/// One `IN` frame larger than the host's room for keystrokes is split and
/// queued as room frees, never dropped: the bytes waiting for the agent stay
/// within [`super::agent::INPUT_BYTES`] while it is not reading (and fill
/// it), every byte arrives in order once it reads, and every byte is counted
/// done with, once.
#[tokio::test]
async fn a_frame_larger_than_the_room_is_bounded_and_delivered_whole() {
    let dir = crate::test_temp::tempdir().expect("a scratch dir");
    let (host, _rx) = super::Host::new(HostOptions {
        listen: Listen::Tcp("127.0.0.1:0".parse().unwrap()),
        state: dir.path().join("state"),
        hook_socket: dir.path().join("run").join("h.sock"),
        home: dir.path().join("home"),
        work: dir.path().join("work"),
        agent_uid: None,
        exe: std::env::current_exe().unwrap(),
        exit_with_parent: false,
        claim_file: None,
    });
    let big: Vec<u8> = (0..3 * super::agent::INPUT_BYTES + 777)
        .map(|i| b'a' + (i % 26) as u8)
        .collect();
    let out = dir.path().join("typed");
    let ready = dir.path().join("ready");
    let Sequenced::Start(spec) = start(
        1,
        &format!(
            "stty raw -echo; touch '{}'; sleep 2; head -c {} > '{}'; exec sleep 600",
            ready.display(),
            big.len(),
            out.display()
        ),
    ) else {
        unreachable!()
    };
    let starting = Arc::clone(&host);
    tokio::task::spawn_blocking(move || starting.agent.start(&starting, *spec))
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !ready.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the agent never got ready"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let input = host.agent.input().expect("a running generation");
    let (inbound_tx, inbound_rx) = mpsc::channel(4);
    let consumer = tokio::spawn(Arc::clone(&host).run_inbound(inbound_rx));
    inbound_tx
        .send(Inbound::Seq(Sequenced::In(big.clone())))
        .await
        .unwrap();
    let mut most = 0;
    loop {
        most = most.max(input.queued_bytes());
        if std::fs::metadata(&out).is_ok_and(|m| m.len() == big.len() as u64) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the paste never arrived whole"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        most <= super::agent::INPUT_BYTES as u64,
        "{most} bytes queued for the agent"
    );
    assert!(
        most > (super::agent::INPUT_BYTES - super::agent::INPUT_PIECE) as u64,
        "the room filled while the agent was not reading: {most}"
    );
    assert_eq!(std::fs::read(&out).unwrap(), big);
    while host.link.input_done() < big.len() as u64 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "not every byte was counted"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(host.link.input_done(), big.len() as u64);
    assert_eq!(input.queued_bytes(), 0);
    host.agent.kill_all();
    consumer.abort();
}

/// Keystrokes for no generation, and keystrokes still queued when their
/// generation is replaced, are counted done with, so a daemon waiting on
/// the count is not held by a generation that is gone.
#[tokio::test]
async fn keystrokes_a_generation_never_read_are_counted_when_it_ends() {
    let dir = crate::test_temp::tempdir().expect("a scratch dir");
    let (host, _rx) = super::Host::new(HostOptions {
        listen: Listen::Tcp("127.0.0.1:0".parse().unwrap()),
        state: dir.path().join("state"),
        hook_socket: dir.path().join("run").join("h.sock"),
        home: dir.path().join("home"),
        work: dir.path().join("work"),
        agent_uid: None,
        exe: std::env::current_exe().unwrap(),
        exit_with_parent: false,
        claim_file: None,
    });
    let (inbound_tx, inbound_rx) = mpsc::channel(4);
    let consumer = tokio::spawn(Arc::clone(&host).run_inbound(inbound_rx));
    inbound_tx
        .send(Inbound::Seq(Sequenced::In(vec![b'x'; 100])))
        .await
        .unwrap();
    inbound_tx
        .send(Inbound::Seq(start(1, "stty raw -echo; exec sleep 600")))
        .await
        .unwrap();
    // Within the room, as a daemon's window keeps it: more would hold the
    // consumer, and the start behind it, until the agent reads.
    let queued = super::agent::INPUT_BYTES / 2;
    let total = 100 + queued as u64;
    inbound_tx
        .send(Inbound::Seq(Sequenced::In(vec![b'y'; queued])))
        .await
        .unwrap();
    inbound_tx
        .send(Inbound::Seq(start(2, "exec sleep 600")))
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while host.link.input_done() < total {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{} of {total} counted",
            host.link.input_done()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(host.link.input_done(), total);
    host.agent.kill_all();
    consumer.abort();
}

/// A connection that upgraded to the link but has not sent its `ATTACH` is
/// still one of the bounded connections: evicted by newer ones, it is
/// closed at once, not left to [`super::ATTACH_WAIT`].
#[tokio::test]
async fn an_upgraded_link_evicted_before_its_attach_is_closed() {
    let served = serve_host().await;
    let io = DirectTransport::Unix(served.socket.clone())
        .dial()
        .await
        .expect("dials");
    let mut upgraded = open_link(io).await.expect("upgrades");
    // Let the upgrade reach the link before the newer connections arrive.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut newer = Vec::new();
    for _ in 0..super::server::PRE_AUTH_CONNECTIONS {
        newer.push(
            tokio::net::UnixStream::connect(&served.socket)
                .await
                .unwrap(),
        );
    }
    let ended = tokio::time::timeout(Duration::from_secs(3), session::recv(&mut upgraded))
        .await
        .expect("the evicted link is closed well before its ATTACH wait");
    assert!(ended.is_err(), "{ended:?}");
}

/// A refusal to a peer that does not read it ends within
/// [`super::server::REFUSE_WAIT`], and at once when the connection is
/// evicted meanwhile.
#[tokio::test]
async fn a_refusal_to_a_peer_that_does_not_read_is_bounded() {
    use tokio_tungstenite::tungstenite::protocol::Role;
    // A buffer smaller than the refusal, never read: every write blocks.
    let (ours, _theirs) = tokio::io::duplex(8);
    let mut ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
        crate::agent_link::transport::Metered::new(ours),
        Role::Server,
        None,
    )
    .await;
    let admission = Arc::new(super::server::Admission::new(1));
    let slot = admission.admit();
    let started = tokio::time::Instant::now();
    let refusing = async {
        super::refuse(&mut ws, Some(&slot), LinkError::PROTOCOL, "no").await;
    };
    let evict = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        admission.admit()
    };
    let ((), _newer) = tokio::join!(refusing, evict);
    assert!(
        started.elapsed() < super::server::REFUSE_WAIT,
        "an eviction ends the refusal: {:?}",
        started.elapsed()
    );

    let (ours, _theirs) = tokio::io::duplex(8);
    let mut ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
        crate::agent_link::transport::Metered::new(ours),
        Role::Server,
        None,
    )
    .await;
    let started = tokio::time::Instant::now();
    super::refuse(&mut ws, None, LinkError::PROTOCOL, "no").await;
    let took = started.elapsed();
    assert!(
        took >= super::server::REFUSE_WAIT && took < super::server::REFUSE_WAIT * 2,
        "{took:?}"
    );
}

/// A connection whose `101` cannot be flushed, because its peer sent the
/// upgrade and never reads, is still evicted: the HTTP connection and the
/// task waiting for its upgrade both end, instead of escaping the bound
/// between the slot moving to the upgrade and the upgrade completing.
#[tokio::test]
async fn an_upgrade_whose_answer_is_never_read_is_still_evicted() {
    let dir = crate::test_temp::tempdir().expect("a scratch dir");
    let (host, _inbound) = super::Host::new(HostOptions {
        listen: Listen::Unix(dir.path().join("l.sock")),
        state: dir.path().join("state"),
        hook_socket: dir.path().join("h.sock"),
        home: dir.path().join("home"),
        work: dir.path().join("work"),
        agent_uid: None,
        exe: std::env::current_exe().unwrap(),
        exit_with_parent: false,
        claim_file: None,
    });
    // Smaller than the `101`, and never read: hyper cannot flush it.
    let (mut client, server) = tokio::io::duplex(16);
    let served = tokio::spawn(super::server::serve_conn(Arc::clone(&host), server));
    client
        .write_all(
            b"GET /v1/link HTTP/1.1\r\nHost: agent\r\nConnection: Upgrade\r\n\
              Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
              Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        )
        .await
        .unwrap();
    // Let the request reach the upgrade, which takes the slot.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!served.is_finished(), "the upgrade is pending, not done");
    let newer: Vec<_> = (0..super::server::PRE_AUTH_CONNECTIONS)
        .map(|_| host.admission.admit())
        .collect();
    tokio::time::timeout(Duration::from_secs(2), served)
        .await
        .expect("the evicted connection ends while its upgrade is pending")
        .unwrap();
    // The upgrade's task held the host; it ended too.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while Arc::strong_count(&host) > 1 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the task waiting for the upgrade ended"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(host.admission.held(), newer.len());
    drop(client);
}

/// Generations replaced one after another while idle, nothing queued for
/// them, each let go of everything they held, their PTY writer threads
/// included: none waits on its own keystroke queue for the life of the host.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_generations_replaced_in_turn_release_their_writers() {
    let dir = crate::test_temp::tempdir().expect("a scratch dir");
    let (host, _inbound) = super::Host::new(HostOptions {
        listen: Listen::Unix(dir.path().join("l.sock")),
        state: dir.path().join("state"),
        hook_socket: dir.path().join("h.sock"),
        home: dir.path().join("home"),
        work: dir.path().join("work"),
        agent_uid: None,
        exe: std::env::current_exe().unwrap(),
        exit_with_parent: false,
        claim_file: None,
    });
    let mut released = Vec::new();
    for generation in 1..=4 {
        let Sequenced::Start(spec) = start(generation, "exec cat") else {
            unreachable!()
        };
        host.agent.start(&host, *spec);
        let input = host.agent.input().expect("the generation runs");
        released.push(input.released());
    }
    // The last one is the slot's own until another replaces it.
    let last = released.pop();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !released.iter().all(|r| r()) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "released: {:?}",
            released.iter().map(|r| r()).collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(last.is_some_and(|r| !r()));
    host.agent.kill_all();
}

/// PRD #2662 M4: the host answers `PROCS` with its own pid, the running
/// generation's group and a table holding the agent, so the daemon's sleep
/// check can scope to the host's descendants. Linux only: the table is
/// read from `/proc`, which macOS does not have (the agent host runs in
/// Linux containers), so there it is empty.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn procs_is_answered_with_the_hosts_pid_and_the_agents_group() {
    use futures_util::StreamExt as _;
    use tokio_tungstenite::tungstenite::Message;
    let served = serve_host().await;
    let (mut ws, hello) = attach(&served.socket, &"e".repeat(64), 0).await;
    assert!(matches!(hello, Frame::Hello(_)), "{hello:?}");
    session::send(&mut ws, &Frame::Seq(1, start(1, "echo up; exec cat")))
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut asked = false;
    loop {
        let message = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("a PROCS_REPLY in time")
            .expect("the link is up")
            .expect("reads");
        let Message::Binary(bytes) = message else {
            continue;
        };
        match Frame::decode(&bytes).expect("a frame") {
            Some(Frame::Seq(_, Sequenced::Out { .. })) if !asked => {
                session::send(&mut ws, &Frame::Procs { req: 5 })
                    .await
                    .unwrap();
                asked = true;
            }
            Some(Frame::ProcsReply(reply)) => {
                assert_eq!(reply.req, 5);
                assert_eq!(reply.host_pid, Some(std::process::id()));
                let pgid = reply.agent_pgid.expect("the generation runs");
                assert!(
                    reply
                        .procs
                        .iter()
                        .any(|p| i64::from(p.pid) == i64::from(pgid)),
                    "the agent's leader is in the table"
                );
                break;
            }
            _ => {}
        }
    }
}

/// Scenario: the daemon tells a running agent's host the list its agent may reach now, which names `new.example.com` and no longer names `old.example.com` (PRD #2662 M5a, review R15-1). The host's list is the one it was told, not both added up: a refused lookup of `old.example.com` is counted, and one of `new.example.com` is not. A start that comes after a list newer than its own leaves that list, and so does a list from before the start. (Audit A15-1.)
#[spec::spec("substrate/net/002")]
#[tokio::test]
async fn net_002_the_host_counts_against_the_list_it_was_last_told() {
    let dir = crate::test_temp::tempdir().unwrap();
    let (host, inbound_rx) = super::Host::new(HostOptions {
        listen: Listen::Unix(dir.path().join("l.sock")),
        state: dir.path().join("state"),
        hook_socket: dir.path().join("h.sock"),
        home: dir.path().to_path_buf(),
        work: dir.path().to_path_buf(),
        agent_uid: None,
        exe: std::env::current_exe().unwrap(),
        exit_with_parent: false,
        claim_file: None,
    });
    let list = |name: &str, generation, revision| NetAllow {
        hosts: vec![name.into()],
        stamp: ListStamp {
            generation,
            revision,
        },
    };
    host.net.set_allow(list("old.example.com", 1, 1));
    host.inbound
        .send(Inbound::Control(Frame::NetAllow(list(
            "new.example.com",
            1,
            2,
        ))))
        .await
        .unwrap();
    let consumer = tokio::spawn(Arc::clone(&host).run_inbound(inbound_rx));
    for _ in 0..200 {
        if host.net.allow_list() != ["old.example.com"] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(host.net.allow_list(), ["new.example.com"]);
    assert!(host.net.refused("old.example.com", 10));
    assert!(!host.net.refused("new.example.com", 10));

    // Generation 2's list at revision 4 overtakes its start, which has the
    // list at revision 3; then a list from generation 1 arrives late, and
    // one that is newer.
    let Sequenced::Start(mut spec) = start(2, "true") else {
        unreachable!("a start")
    };
    spec.allow = vec!["start.example.com".into()];
    spec.allow_revision = 3;
    let expected = [
        (
            Inbound::Control(Frame::NetAllow(list("newer.example.com", 2, 4))),
            "newer.example.com",
        ),
        (Inbound::Seq(Sequenced::Start(spec)), "newer.example.com"),
        (
            Inbound::Control(Frame::NetAllow(list("late.example.com", 1, 2))),
            "newer.example.com",
        ),
        (
            Inbound::Control(Frame::NetAllow(list("last.example.com", 2, 5))),
            "last.example.com",
        ),
    ];
    consumer.abort();
    let _ = consumer.await;
    for (item, name) in expected {
        let (tx, rx) = mpsc::channel(1);
        tx.send(item).await.unwrap();
        drop(tx);
        Arc::clone(&host).run_inbound(rx).await;
        assert_eq!(host.net.allow_list(), [name]);
    }
}

/// A transport to a host that cannot be reached until `open`.
#[derive(Debug)]
struct Gated {
    inner: DirectTransport,
    open: std::sync::atomic::AtomicBool,
}

impl LinkTransport for Gated {
    fn dial(
        &self,
    ) -> crate::agent_link::transport::BoxFuture<
        '_,
        std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>,
    > {
        Box::pin(async move {
            while !self.open.load(std::sync::atomic::Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            self.inner.dial().await
        })
    }

    fn describe(&self) -> String {
        "gated".into()
    }
}

/// Scenario: while an agent's link is down, a person allows `mine.example.com` for it, so its host is to be told the list, and its pane is then restarted signing in at `new.example.com` in place of `old.example.com`. Once the link is up, the host gets the restarted agent's start and then the older list that was waiting. It keeps the restarted agent's list: a refused lookup of `old.example.com` is counted. A host allowed after that still reaches it. (Audit A15-1.)
#[spec::spec("substrate/net/002")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn net_002_a_list_from_before_a_restart_never_replaces_the_restarts() {
    use crate::agent_link::remote_pty::test_policy::{Recorder, signing_in_at};
    use crate::agent_link::remote_pty::{NetworkPolicy, RemoteLaunch, RemoteStart};
    let dir = crate::test_temp::tempdir().unwrap();
    let socket = dir.path().join("l.sock");
    let (host, inbound) = super::Host::new(HostOptions {
        listen: Listen::Unix(socket.clone()),
        state: dir.path().join("state"),
        hook_socket: dir.path().join("h.sock"),
        home: dir.path().join("home"),
        work: dir.path().join("work"),
        agent_uid: None,
        exe: std::env::current_exe().unwrap(),
        exit_with_parent: false,
        claim_file: None,
    });
    std::fs::create_dir_all(dir.path().join("state")).unwrap();
    tokio::spawn(Arc::clone(&host).run_inbound(inbound));
    tokio::spawn(super::server::serve_http(Arc::clone(&host)));

    let gate = Arc::new(Gated {
        inner: DirectTransport::Unix(socket),
        open: std::sync::atomic::AtomicBool::new(false),
    });
    let recorder = Arc::new(Recorder::new(&[], &["old.example.com"], None));
    let launch = RemoteLaunch::new(
        Arc::clone(&gate) as Arc<dyn LinkTransport>,
        false,
        None,
        Box::new(|| {}),
    )
    .with_network(
        vec!["old.example.com".into()],
        Some(Arc::clone(&recorder) as Arc<dyn NetworkPolicy>),
    );
    let start = || RemoteStart {
        agent_type: None,
        command: Some("exec cat".into()),
        shell: Some("/bin/sh".into()),
        cwd: None,
        env: Vec::new(),
        rows: 24,
        cols: 80,
        role: None,
        receipt_spool: None,
    };
    let mut first = launch.start(start()).expect("the first generation starts");
    let allowed = launch.allow_host("mine.example.com", &|| None).unwrap();
    assert_eq!(allowed.outcome().await, Some(Ok(())));

    let hold = launch.hold().expect("a live session can be held");
    launch
        .begin_restart(None, Some(signing_in_at(&["new.example.com"])), &|| None)
        .await
        .expect("the restart's network is written")
        .keep();
    crate::platform::proc::force_kill_child_and_wait(&mut first.child, &first.process_group);
    drop(first);
    let mut second = launch.start(start()).expect("the next generation starts");
    drop(hold);

    gate.open.store(true, std::sync::atomic::Ordering::SeqCst);
    // Answered in order with the other control frames, so once it is, the
    // host has taken the list that waited for the link.
    let mut answered = false;
    for _ in 0..200 {
        if launch.procs().await.is_some() {
            answered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(answered, "the host answers");
    assert_eq!(
        host.net.allow_list(),
        ["mine.example.com", "new.example.com"],
        "the restarted agent's list"
    );
    assert!(host.net.refused("old.example.com", 10), "counted");

    let allowed = launch.allow_host("later.example.com", &|| None).unwrap();
    assert_eq!(allowed.outcome().await, Some(Ok(())));
    for _ in 0..200 {
        if host.net.allow_list().len() == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(host.net.allow_list(), launch.allow_list());
    crate::platform::proc::force_kill_child_and_wait(&mut second.child, &second.process_group);
}

type RawLink =
    crate::agent_link::transport::LinkSocket<Box<dyn crate::agent_link::transport::LinkIo>>;

/// PRD #2662 M9a: read `link` as a daemon that never acknowledges anything,
/// until `until` holds for a frame; what it read, that frame last.
async fn read_raw_until(link: &mut RawLink, until: impl Fn(&Frame) -> bool) -> Vec<Frame> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut read = Vec::new();
    loop {
        let frame = tokio::time::timeout_at(deadline, session::recv(link))
            .await
            .unwrap_or_else(|_| panic!("timed out; read so far: {read:?}"))
            .expect("the link is up");
        let done = until(&frame);
        read.push(frame);
        if done {
            return read;
        }
    }
}

/// The output in `frames`, as text.
fn output_of(frames: &[Frame]) -> String {
    frames
        .iter()
        .filter_map(|f| match f {
            Frame::Seq(_, Sequenced::Out { bytes, .. }) => Some(String::from_utf8_lossy(bytes)),
            _ => None,
        })
        .collect()
}

/// PRD #2662 M9a: a daemon process adopting `served`'s host with `key`: its
/// end of the link, continued from the host's greeting as the daemon's
/// adopting session continues it, the queue of what it delivers, and the
/// greeting.
async fn adopt(
    served: &Served,
    key: &str,
) -> (
    Arc<LinkEnd>,
    mpsc::Receiver<Inbound>,
    crate::agent_link::frame::Hello,
    tokio::task::JoinHandle<session::PumpEnd>,
) {
    let (ws, hello) = attach_as(&served.socket, key, 0, true).await;
    let Frame::Hello(hello) = hello else {
        panic!("hello: {hello:?}")
    };
    let end = Arc::new(LinkEnd::new(Bound::DAEMON));
    end.adopt_peer(hello.in_applied, hello.input.unwrap_or_default());
    let (tx, rx) = session::deliver_queue();
    let pump_end = Arc::clone(&end);
    let in_applied = hello.in_applied;
    let pump = tokio::spawn(async move {
        session::pump(
            ws,
            &pump_end,
            in_applied,
            &tx,
            PumpOptions { ping_every: None },
        )
        .await
    });
    (end, rx, hello, pump)
}

/// Scenario: An agent runs a deck command over the host's attach socket. The old daemon receives the whole command and carries it out, but neither answers it nor acknowledges any of its frames, and then goes. A new daemon process adopts the host: the command's caller ends without an answer, and the new daemon is never handed the command, so it took effect once, by the old daemon.
#[spec("substrate/restart/008")]
#[tokio::test]
async fn restart_008_a_command_the_old_daemon_ran_is_not_run_again_and_its_caller_ends() {
    let served = serve_host().await;
    let key = "f".repeat(64);
    let (mut old, hello) = attach(&served.socket, &key, 0).await;
    assert!(matches!(hello, Frame::Hello(_)), "{hello:?}");
    let attach_socket = served.hook_socket.with_file_name(super::ATTACH_SOCKET_NAME);
    let attach_relay = served.hook_socket.with_file_name("relay-attach.sock");
    let command = format!(
        "{}echo ready; exec cat",
        super::test_support::relays(&[(&attach_relay, &attach_socket)])
    );
    session::send(&mut old, &Frame::Seq(1, start(1, &command)))
        .await
        .unwrap();
    let mut read = Vec::new();
    // Until the agent is ready.
    loop {
        read.extend(
            read_raw_until(&mut old, |f| {
                matches!(f, Frame::Seq(_, Sequenced::Out { .. }))
            })
            .await,
        );
        if output_of(&read).contains("ready") {
            break;
        }
    }
    let caller = tokio::spawn(async move {
        let mut stream = super::test_support::connect(&attach_relay).await;
        stream.write_all(b"make-it-so\n").await.unwrap();
        stream.shutdown().await.unwrap();
        let mut reply = Vec::new();
        let _ = stream.read_to_end(&mut reply).await;
        reply
    });
    // The old daemon reads the command whole and carries it out once.
    let mut effects = 0;
    let frames = read_raw_until(&mut old, |f| {
        matches!(f, Frame::Seq(_, Sequenced::ConnEof { .. }))
    })
    .await;
    let conn = frames
        .iter()
        .find_map(|f| match f {
            Frame::Seq(_, Sequenced::ConnOpen { conn, .. }) => Some(*conn),
            _ => None,
        })
        .expect("the command's connection was opened");
    let request: Vec<u8> = frames
        .iter()
        .filter_map(|f| match f {
            Frame::Seq(_, Sequenced::ConnData { conn: c, bytes }) if *c == conn => {
                Some(bytes.clone())
            }
            _ => None,
        })
        .flatten()
        .collect();
    if request == b"make-it-so\n" {
        effects += 1;
    }
    assert_eq!(effects, 1, "the old daemon carried the command out");
    // It goes without answering or acknowledging anything.
    drop(old);

    let (end, mut rx, _hello, pump) = adopt(&served, &key).await;
    let reply = tokio::time::timeout(Duration::from_secs(20), caller)
        .await
        .expect("the command's caller ends")
        .unwrap();
    assert!(reply.is_empty(), "nobody answered it: {reply:?}");
    // Whatever the host replays comes before what follows this keystroke.
    end.push(Sequenced::In(b"after\n".to_vec())).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut seen = String::new();
    while !seen.contains("after") {
        let next = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out; output so far: {seen:?}"))
            .expect("pump alive");
        match next {
            Inbound::Seq(Sequenced::Out { bytes, .. }) => {
                seen.push_str(&String::from_utf8_lossy(&bytes))
            }
            Inbound::Seq(body) if body.is_conn() => {
                // Handed again, the command would take effect a second time.
                panic!("the new daemon was handed the old daemon's command: {body:?}");
            }
            _ => {}
        }
    }
    assert_eq!(
        effects, 1,
        "the command took effect once, by the old daemon"
    );
    pump.abort();
}

/// Scenario: The host admits keystrokes from the old daemon and holds them before writing them to the agent's terminal; the old daemon goes. A new daemon process adopts the host, whose greeting counts the held bytes as admitted and not done, and types more. Once the hold is lifted, the agent receives the held line and then the new one, each once, and the new daemon's count of keystrokes the host is done with goes on from the host's.
#[spec("substrate/restart/009")]
#[tokio::test]
async fn restart_009_keystrokes_held_before_the_terminal_arrive_once_after_adoption() {
    let served = serve_host().await;
    let key = "e".repeat(64);
    let (mut old, _hello) = attach(&served.socket, &key, 0).await;
    session::send(
        &mut old,
        &Frame::Seq(1, start(1, "stty -echo; echo ready; exec cat")),
    )
    .await
    .unwrap();
    let mut read = Vec::new();
    while !output_of(&read).contains("ready") {
        read.extend(
            read_raw_until(&mut old, |f| {
                matches!(f, Frame::Seq(_, Sequenced::Out { .. }))
            })
            .await,
        );
    }
    let hold = served.state.join(super::E2E_HOLD_INPUT_WRITE_FILE);
    std::fs::write(&hold, "hold").unwrap();
    session::send(&mut old, &Frame::Seq(2, Sequenced::In(b"one\n".to_vec())))
        .await
        .unwrap();
    // Admitted: the host acknowledges it, and writes nothing.
    read_raw_until(&mut old, |f| matches!(f, Frame::Ack(n) if *n >= 2)).await;
    drop(old);

    let (end, mut rx, hello, pump) = adopt(&served, &key).await;
    assert_eq!(hello.in_applied, 2);
    assert_eq!(
        hello.input,
        Some(crate::agent_link::frame::HostInput {
            admitted: 4,
            done: 0,
            discarded: 0,
        }),
        "the held bytes are admitted and not done"
    );
    end.push(Sequenced::In(b"two\n".to_vec())).unwrap();
    std::fs::remove_file(&hold).unwrap();
    end.push(Sequenced::In(b"three\n".to_vec())).unwrap();
    let (mut seen, mut events) = (String::new(), Vec::new());
    output_until(&mut rx, &mut seen, &mut events, |s, _| s.contains("three")).await;
    let after_ready = &seen[seen.find("ready").map_or(0, |at| at + 5)..];
    for line in ["one", "two", "three"] {
        assert_eq!(after_ready.matches(line).count(), 1, "{line}: {seen:?}");
    }
    assert!(
        after_ready.find("one") < after_ready.find("two"),
        "in order: {seen:?}"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while end.peer_input_done() < 4 + 4 + 6 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "done: {}",
            end.peer_input_done()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    pump.abort();
}

/// Scenario: The daemon goes, and while none is attached the agent's hooks report three statuses to the host; each hook returns at once. A new daemon process adopts the host and receives the three reports, in order.
#[spec("substrate/restart/010")]
#[tokio::test]
async fn restart_010_status_reported_while_the_deck_was_down_reaches_the_next_daemon() {
    let served = serve_host().await;
    let key = "d".repeat(64);
    let (mut old, _hello) = attach(&served.socket, &key, 0).await;
    let hook_relay = served.hook_socket.with_file_name("relay-hook.sock");
    let command = format!(
        "{}echo ready; exec cat",
        super::test_support::relays(&[(&hook_relay, &served.hook_socket)])
    );
    session::send(&mut old, &Frame::Seq(1, start(1, &command)))
        .await
        .unwrap();
    let mut read = Vec::new();
    while !output_of(&read).contains("ready") {
        read.extend(
            read_raw_until(&mut old, |f| {
                matches!(f, Frame::Seq(_, Sequenced::Out { .. }))
            })
            .await,
        );
    }
    drop(old);
    // Until the host has seen the daemon go.
    tokio::time::sleep(Duration::from_millis(200)).await;
    for n in 0..3 {
        let relay = hook_relay.clone();
        tokio::time::timeout(Duration::from_secs(5), async move {
            let mut stream = super::test_support::connect(&relay).await;
            stream
                .write_all(format!("{{\"probe\":\"status-{n}\"}}\n").as_bytes())
                .await
                .unwrap();
            stream.shutdown().await.unwrap();
            let mut reply = Vec::new();
            let _ = stream.read_to_end(&mut reply).await;
        })
        .await
        .expect("a hook returns while no daemon is attached");
    }
    let (_end, mut rx, _hello, pump) = adopt(&served, &key).await;
    let (mut seen, mut events) = (String::new(), Vec::new());
    let reports = |events: &[Event]| -> Vec<String> {
        events
            .iter()
            .filter_map(Event::hook_bytes)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .filter(|b| b.contains("status-"))
            .collect()
    };
    output_until(&mut rx, &mut seen, &mut events, |_, e| {
        reports(e).len() >= 3
    })
    .await;
    let reports = reports(&events);
    for (n, report) in reports.iter().enumerate() {
        assert!(report.contains(&format!("status-{n}")), "{reports:?}");
    }
    pump.abort();
}

/// Scenario: With no daemon attached, the agent reports more statuses than the host keeps. Every report is taken at once; the newest reports up to the host's limit are kept, in order, and one gap names the oldest ones that gave way, so the next daemon is told what it missed instead of waiting for it.
#[spec("substrate/restart/010")]
#[test]
fn restart_010_past_the_hosts_limit_the_oldest_reports_give_way_to_a_gap() {
    use crate::agent_link::log::{HOST_LOG_HOOKS, OutLog};
    let mut log = OutLog::new(Bound::HOST);
    let over = 10;
    let mut seqs = Vec::new();
    for n in 0..HOST_LOG_HOOKS + over {
        let report = format!("{{\"probe\":\"status-{n}\"}}\n");
        let seq = log
            .push(Sequenced::Event(Event::hook_of(
                n as u32,
                report.as_bytes(),
                Some(1),
            )))
            .expect("a report is always taken");
        seqs.push(seq);
    }
    let kept: Vec<_> = log.after(0).map(|(_, body)| body.clone()).collect();
    let reports: Vec<String> = kept
        .iter()
        .filter_map(|body| match body {
            Sequenced::Event(event) => event.hook_bytes(),
            _ => None,
        })
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .collect();
    assert_eq!(reports.len(), HOST_LOG_HOOKS);
    assert!(
        reports[0].contains(&format!("status-{over}\"")),
        "{}",
        reports[0]
    );
    assert!(
        reports[HOST_LOG_HOOKS - 1].contains(&format!("status-{}\"", HOST_LOG_HOOKS + over - 1)),
        "the newest is kept"
    );
    let gaps: Vec<(u64, u64)> = kept
        .iter()
        .filter_map(|body| match body {
            Sequenced::Event(Event::Gap { lost_from, lost_to }) => Some((*lost_from, *lost_to)),
            _ => None,
        })
        .collect();
    assert_eq!(gaps.len(), 1, "{gaps:?}");
    let (from, to) = gaps[0];
    assert!(
        from <= seqs[0] && to >= seqs[over - 1],
        "the gap {from}..={to} names the reports that gave way, {}..={}",
        seqs[0],
        seqs[over - 1]
    );
}

/// Scenario: The old daemon types far more than the host can take while the host holds keystrokes before the terminal, so the host's reader of that connection waits with one more frame in hand; the old daemon stays connected. A new daemon process adopts the host, and once the hold is lifted it types a line. The old connection's frame in hand never takes effect after the new greeting, so the new daemon's line reaches the agent instead of being taken for one the host already applied.
#[spec("substrate/restart/021")]
#[tokio::test]
async fn restart_021_a_frame_the_old_connection_holds_does_not_take_effect_after_adoption() {
    let served = serve_host().await;
    let key = "d".repeat(64);
    let (mut old, _hello) = attach(&served.socket, &key, 0).await;
    // `-icanon`, as an agent reads its keys: a macOS terminal in line mode
    // drops a line past 1024 bytes, its newline too, and all that follows.
    let agent = "stty -echo -icanon; echo ready; exec grep --line-buffered after";
    session::send(&mut old, &Frame::Seq(1, start(1, agent)))
        .await
        .unwrap();
    let mut read = Vec::new();
    while !output_of(&read).contains("ready") {
        read.extend(
            read_raw_until(&mut old, |f| {
                matches!(f, Frame::Seq(_, Sequenced::Out { .. }))
            })
            .await,
        );
    }
    let hold = served.state.join(super::E2E_HOLD_INPUT_WRITE_FILE);
    std::fs::write(&hold, "hold").unwrap();
    // Past the host's room for keystrokes and its queue of applied frames:
    // the reader ends up waiting with a frame in hand. The old daemon stays
    // connected, sending, for the whole test.
    let mut line = vec![b'x'; 32 * 1024];
    line.push(b'\n');
    let flood = tokio::spawn(async move {
        let mut seq = 2;
        loop {
            if session::send(&mut old, &Frame::Seq(seq, Sequenced::In(line.clone())))
                .await
                .is_err()
            {
                return;
            }
            seq += 1;
        }
    });
    tokio::time::sleep(Duration::from_secs(2)).await;

    let (end, mut rx, hello, pump) = adopt(&served, &key).await;
    std::fs::remove_file(&hold).unwrap();
    end.push(Sequenced::In(b"after\n".to_vec())).unwrap();
    let (mut seen, mut events) = (String::new(), Vec::new());
    output_until(&mut rx, &mut seen, &mut events, |s, _| s.contains("after")).await;
    assert!(
        hello.in_applied > 2,
        "the host applied the old daemon's frames"
    );
    flood.abort();
    pump.abort();
}
