//! PRD #2662 M5b: the agent's work, on its way back to the deck.
//!
//! The daemon asks for it ([`Frame::Work`]): after a turn, before it stops
//! the agent, and when a person wants it now. The git child
//! ([`super::repo::give_back`]) reads the project as the agent's user and
//! writes what the deck does not have; this module carries that over a
//! logical connection ([`ConnKind::BundleOut`]), sending no faster than the
//! daemon acknowledges. One return runs at a time: a later ask ends the one
//! before it, which the daemon has given up on, and begins once that one's git
//! is gone and its connection closed.
//!
//! [`Frame::Work`]: crate::agent_link::frame::Frame::Work

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::AsyncReadExt as _;
use tokio::sync::watch;

use super::Host;
use super::checkout::{Helper, HelperGroup, folder, told};
use super::repo::Request;
use crate::agent_link::frame::{CONN_CHUNK, ConnKind, Returned, Sequenced, StartSpec, WorkAsk};
use crate::agent_link::log::HOST_CONN_BYTES;

/// The longest a return waits for the daemon to take what was sent: past
/// it, the daemon has given the return up.
const ROOM_LIMIT: Duration = Duration::from_secs(300);

/// The bytes of connections waiting in the log a return adds to: half of
/// what the agent's own connections may take, so a return never keeps one of
/// its commands waiting.
const WAITING: usize = HOST_CONN_BYTES / 2;

/// The agent's project, and the return running now.
#[derive(Default)]
pub struct Returns {
    inner: Mutex<Inner>,
    /// The running return's git child, for a host that ends.
    helper: HelperGroup,
}

#[derive(Default)]
struct Inner {
    /// The newest start whose project was checked out.
    project: Option<Arc<StartSpec>>,
    running: Option<Running>,
}

/// The newest return asked for.
struct Running {
    /// Its connection's number.
    conn: u32,
    stop: watch::Sender<bool>,
    /// Ends once the return has, and every one before it.
    task: tokio::task::JoinHandle<()>,
}

impl Returns {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `spec`'s project is checked out.
    pub(super) fn checked_out(&self, spec: &StartSpec) {
        self.lock().project = Some(Arc::new(spec.clone()));
    }

    /// The daemon closed `conn`: whether it was the running return's, which
    /// then ends.
    pub(super) fn closed(&self, conn: u32) -> bool {
        match &self.lock().running {
            Some(running) if running.conn == conn => {
                let _ = running.stop.send(true);
                true
            }
            _ => false,
        }
    }

    /// The host is ending: so does the running return's git.
    pub(super) fn kill(&self) {
        let group = self.helper.load(Ordering::SeqCst);
        if group > 0 {
            super::agent::signal_group(group, libc::SIGKILL);
        }
    }
}

/// Answer `ask`, in the background.
pub(super) fn answer(host: &Arc<Host>, ask: WorkAsk) {
    let conn = host.next_conn();
    let (stop, stopped) = watch::channel(false);
    let mut inner = host.returns.lock();
    let before = inner.running.take();
    if let Some(before) = &before {
        let _ = before.stop.send(true);
    }
    let project = inner.project.clone();
    let task = tokio::spawn({
        let host = Arc::clone(host);
        async move {
            if let Some(before) = before {
                let _ = before.task.await;
            }
            // Given up before it began: the daemon never heard of `conn`.
            if *stopped.borrow() {
                return;
            }
            tokio::select! {
                biased;
                () = told(stopped) => host.push(Sequenced::ConnClose { conn }),
                () = give(&host, conn, project, ask) => {}
            }
        }
    });
    inner.running = Some(Running { conn, stop, task });
}

/// Open `conn`, send the work over it and end it.
async fn give(host: &Arc<Host>, conn: u32, project: Option<Arc<StartSpec>>, ask: WorkAsk) {
    host.push(Sequenced::ConnOpen {
        conn,
        kind: ConnKind::BundleOut,
        generation: project.as_ref().map_or(0, |spec| spec.generation),
    });
    let req = ask.req;
    let mut sent = false;
    let given = match project {
        Some(spec) => send(host, conn, &spec, ask, &mut sent).await,
        None => Err("the agent's project is not checked out".to_string()),
    };
    if let Err(why) = given {
        tracing::warn!(why, "agent host: the agent's work was not sent back");
        if sent {
            // Too late to say why in the answer's one line.
            return host.push(Sequenced::ConnClose { conn });
        }
        let refused = Returned {
            req,
            error: Some(why),
            ..Returned::default()
        };
        let mut line = serde_json::to_vec(&refused).expect("an answer serializes");
        line.push(b'\n');
        host.push(Sequenced::ConnData { conn, bytes: line });
    }
    host.push(Sequenced::ConnEof { conn });
}

/// Run the git child and send what it writes; `sent` once anything was.
async fn send(
    host: &Arc<Host>,
    conn: u32,
    spec: &StartSpec,
    ask: WorkAsk,
    sent: &mut bool,
) -> Result<(), String> {
    let checkout = spec.checkout.as_ref().ok_or("the agent has no project")?;
    folder(host, checkout).ok_or("the project has no folder")?;
    let request = Request::Return {
        work: host.options.work.clone(),
        name: checkout.name.clone(),
        ask,
    };
    let stdin = std::process::Stdio::null();
    let (child, mut from) = Helper::spawn(host, spec, &request, stdin, &host.returns.helper)?;
    let mut chunk = vec![0u8; CONN_CHUNK];
    loop {
        let n = from
            .read(&mut chunk)
            .await
            .map_err(|e| format!("git's answer could not be read: {e}"))?;
        if n == 0 {
            return child.finish().await;
        }
        let by = tokio::time::Instant::now() + ROOM_LIMIT;
        if !host.link.wait_conn_room(WAITING, by, || false).await {
            return Err("the deck stopped taking the agent's work".into());
        }
        *sent = true;
        host.push(Sequenced::ConnData {
            conn,
            bytes: chunk[..n].to_vec(),
        });
    }
}
