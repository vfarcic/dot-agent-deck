//! What the inbox's receivers need of the stream they share between threads
//! ([`super::Duplex`]), the same on a Unix socket and a Windows named pipe
//! (PRD #2828).

use std::io::{self, Read as _, Write as _};
use std::net::Shutdown;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::{Duplex, IpcClient, IpcListener, IpcStream};

/// How long anything that should happen may take.
const WAIT: Duration = Duration::from_secs(20);

/// The daemon's end of a connection, and the receiver's.
struct Pair {
    runtime: tokio::runtime::Runtime,
    daemon: IpcStream,
    receiver: Duplex,
    _dir: tempfile::TempDir,
}

fn connected() -> Pair {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    let dir = tempfile::tempdir().expect("tempdir");
    let endpoint = if cfg!(windows) {
        let name = dir.path().file_name().expect("named").to_string_lossy();
        format!(
            r"\\.\pipe\dot-agent-deck-test-duplex-{}-{name}",
            std::process::id()
        )
        .into()
    } else {
        dir.path().join("duplex.sock")
    };
    let listener = runtime
        .block_on(async { IpcListener::bind(&endpoint) })
        .expect("bind");
    let connecting = std::thread::spawn(move || IpcClient::connect(&endpoint));
    let daemon = runtime.block_on(listener.accept()).expect("accept");
    let receiver = connecting
        .join()
        .unwrap()
        .expect("connect")
        .into_duplex()
        .expect("a stream");
    Pair {
        runtime,
        daemon,
        receiver,
        _dir: dir,
    }
}

impl Pair {
    fn daemon_reads(&mut self, length: usize) -> Vec<u8> {
        let mut read = vec![0; length];
        self.runtime
            .block_on(async { tokio::time::timeout(WAIT, self.daemon.read_exact(&mut read)).await })
            .expect("the daemon got nothing")
            .expect("read");
        read
    }

    fn daemon_writes(&mut self, bytes: &[u8]) {
        self.runtime
            .block_on(async { tokio::time::timeout(WAIT, self.daemon.write_all(bytes)).await })
            .expect("the daemon could not write")
            .expect("write");
    }
}

/// Run `act` on a thread of its own; its answer arrives on the receiver.
fn beside<T: Send + 'static>(act: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
    let (done, answer) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(act());
    });
    answer
}

/// A thread that has asked to read has no sign of waiting in the read; this
/// gives it the time to be there. A test passes whether it is or not.
fn let_it_wait() {
    std::thread::sleep(Duration::from_millis(100));
}

#[test]
fn a_write_goes_through_while_another_thread_waits_in_a_read() {
    let mut pair = connected();
    let mut reading = pair.receiver.try_clone().expect("clone");
    let read = beside(move || {
        let mut answer = [0; 6];
        reading.read_exact(&mut answer).map(|()| answer)
    });
    let_it_wait();
    let mut writing = pair.receiver.try_clone().expect("clone");
    let written = beside(move || writing.write_all(b"question"));
    written
        .recv_timeout(WAIT)
        .expect("the write waits for the read")
        .expect("write");
    assert_eq!(pair.daemon_reads(8), b"question");
    pair.daemon_writes(b"answer");
    let answer = read.recv_timeout(WAIT).expect("the read never ended");
    assert_eq!(&answer.expect("read"), b"answer");
}

#[test]
fn two_clones_that_read_at_once_lose_no_byte_and_both_return() {
    let mut pair = connected();
    let readers: Vec<_> = (0..2)
        .map(|_| {
            let mut reader = pair.receiver.try_clone().expect("clone");
            beside(move || {
                let mut all = Vec::new();
                let mut some = [0; 700];
                loop {
                    match reader.read(&mut some) {
                        Ok(0) => return Ok(all),
                        Ok(n) => all.extend_from_slice(&some[..n]),
                        Err(error) => return Err(error),
                    }
                }
            })
        })
        .collect();
    let_it_wait();
    let sent: Vec<u8> = (0..60_000_u32).map(|i| (i % 251) as u8).collect();
    for part in sent.chunks(1000) {
        pair.daemon_writes(part);
    }
    // The end for both: the daemon's side goes away.
    let Pair {
        runtime,
        daemon,
        receiver,
        _dir,
    } = pair;
    {
        let _entered = runtime.enter();
        drop(daemon);
    }
    let mut got: Vec<u8> = readers
        .into_iter()
        .flat_map(|reader| {
            reader
                .recv_timeout(WAIT)
                .expect("a reader never returned")
                .expect("read")
        })
        .collect();
    // Which clone got which part is not theirs to choose, so only the bytes
    // are compared, not their order.
    let mut sent = sent;
    got.sort_unstable();
    sent.sort_unstable();
    assert_eq!(got.len(), sent.len(), "bytes were lost or read twice");
    assert_eq!(got, sent);
    drop(receiver);
}

#[test]
fn a_read_that_times_out_loses_nothing() {
    const ROUNDS: u32 = 150;
    let mut pair = connected();
    let mut receiver = pair.receiver.try_clone().expect("clone");
    receiver
        .set_read_timeout(Some(Duration::from_millis(10)))
        .expect("set");
    let read = beside(move || {
        let deadline = Instant::now() + WAIT;
        let (mut all, mut timeouts) = (Vec::new(), 0);
        while all.len() < ROUNDS as usize * 4 && Instant::now() < deadline {
            let mut some = [0; 64];
            match receiver.read(&mut some) {
                Ok(0) => break,
                Ok(n) => all.extend_from_slice(&some[..n]),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    timeouts += 1;
                }
                Err(error) => panic!("{error}"),
            }
        }
        (all, timeouts)
    });
    let mut sent = Vec::new();
    for round in 0..ROUNDS {
        // Around the deadline: a little before it, at it and after it.
        std::thread::sleep(Duration::from_millis(u64::from(8 + round % 5)));
        sent.extend_from_slice(&round.to_be_bytes());
        pair.daemon_writes(&round.to_be_bytes());
    }
    let (got, timeouts) = read.recv_timeout(WAIT * 2).expect("the reads never ended");
    assert_eq!(got, sent);
    assert!(timeouts > 0, "no read timed out, so nothing was tested");
}

#[test]
fn closing_one_clone_ends_the_read_another_waits_in() {
    let pair = connected();
    let mut reading = pair.receiver.try_clone().expect("clone");
    let read = beside(move || reading.read(&mut [0; 16]).map(|n| (n, Instant::now())));
    let_it_wait();
    let closed = Instant::now();
    pair.receiver.shutdown(Shutdown::Both).expect("close");
    let (n, ended) = read
        .recv_timeout(WAIT)
        .expect("the read still waits")
        .expect("read");
    assert_eq!(n, 0);
    let took = ended.saturating_duration_since(closed);
    assert!(
        took < Duration::from_secs(1),
        "the read ended {took:?} later"
    );
}

#[test]
fn what_was_written_before_the_last_clone_went_still_arrives() {
    let pair = connected();
    let Pair {
        runtime,
        mut daemon,
        receiver,
        _dir,
    } = pair;
    let mut last = receiver.try_clone().expect("clone");
    drop(receiver);
    last.write_all(b"handed\n").expect("write");
    drop(last);
    let_it_wait();
    let read = runtime.block_on(async {
        tokio::time::timeout(WAIT, async {
            let mut all = Vec::new();
            let mut some = [0; 64];
            // A pipe whose other end is gone reads as ended or as broken.
            while let Ok(n @ 1..) = daemon.read(&mut some).await {
                all.extend_from_slice(&some[..n]);
            }
            all
        })
        .await
    });
    assert_eq!(read.expect("the daemon never saw the end"), b"handed\n");
}
