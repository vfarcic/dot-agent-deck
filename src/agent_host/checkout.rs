//! PRD #2662 M5b: the project an agent works on, made on its host before the
//! agent starts ([`crate::agent_link::frame::StartSpec::checkout`]).
//!
//! A checkout can take minutes, so it never holds up the frames the link
//! delivers: the bundle it waits for arrives on the same link, and so does
//! the signal that stops it. [`start`] marks the generation as being
//! prepared in the agent's slot ([`super::agent::AgentSlot`]), which is what
//! a signal, a newer `START`, keystrokes and a resize meet meanwhile, and
//! does the work on a task of its own:
//!
//! 1. the bundle of commits the remote does not have, when there is one,
//!    asked for over a logical connection
//!    ([`crate::agent_link::frame::ConnKind::BundleIn`]) and kept in a file
//!    with no name in the host's state directory ([`Bundles`]);
//! 2. git, in a child with the agent's rights and environment
//!    ([`super::repo`]), its lines shown in the pane;
//! 3. the agent, in the checkout.
//!
//! A checkout that fails is the generation's exit, with git's reason. One
//! that is already there (a restart) is kept as the agent left it.

use std::collections::HashMap;
use std::io::{Seek as _, Write as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _};
use tokio::sync::{mpsc, watch};

use super::Host;
use super::repo::Request;
use crate::agent_link::frame::{Checkout, ConnKind, Sequenced, StartSpec};

/// How long one checkout may take, its bundle included.
pub const CHECKOUT_LIMIT: Duration = Duration::from_secs(30 * 60);

/// How many pieces of a bundle wait for its file, and for how long a piece
/// waits for room: past it, the disk has stalled and the checkout fails.
const PIECES: usize = 8;
const WRITE_LIMIT: Duration = Duration::from_secs(60);

/// The most of the git child's stderr kept for its error.
const STDERR_KEPT: u64 = 16 << 10;

/// The process group of the git child running now, 0 when there is none: how
/// a host that is ending stops it ([`super::agent::AgentSlot::kill_all`]).
pub type HelperGroup = Arc<AtomicI32>;

/// The folder of `checkout` under the host's work directory; `None` when its
/// name is not one plain folder name.
pub(super) fn folder(host: &Host, checkout: &Checkout) -> Option<PathBuf> {
    let name = std::path::Path::new(&checkout.name);
    let mut parts = name.components();
    let plain = matches!(parts.next(), Some(std::path::Component::Normal(_)))
        && parts.next().is_none()
        && !checkout.name.starts_with('.');
    plain.then(|| host.options.work.join(name))
}

/// The folder an agent given `checkout` starts in: the folder inside the
/// project it names while that is there, else the project's own, and the
/// work directory when neither is a folder under it.
pub(super) fn cwd(host: &Host, checkout: &Checkout) -> PathBuf {
    let work = &host.options.work;
    let under = |path: &PathBuf| {
        path.is_dir()
            && matches!(
                (path.canonicalize(), work.canonicalize()),
                (Ok(path), Ok(work)) if path.starts_with(&work)
            )
    };
    folder(host, checkout)
        .and_then(|top| {
            let inside = checkout.subdir.as_ref().map(|s| top.join(s));
            inside.into_iter().chain([top]).find(under)
        })
        .unwrap_or_else(|| work.clone())
}

/// One bundle arriving from the daemon. Its file is [`receive`]'s alone.
struct Arriving {
    /// How many of the bytes the `START` announced are still to come.
    left: u64,
    to: mpsc::Sender<Piece>,
}

/// What [`Bundles::deliver`] hands [`receive`].
enum Piece {
    Bytes(Vec<u8>),
    /// The bundle is all here, or why it will not be.
    End(Result<(), String>),
}

/// The bundles arriving now, by their logical connection's number.
#[derive(Default)]
pub struct Bundles {
    open: Mutex<HashMap<u32, Arriving>>,
}

impl Bundles {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u32, Arriving>> {
        self.open.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Take the daemon's frame when it is for a bundle; any other is handed
    /// back. Waits while the file is [`PIECES`] behind, before the frame is
    /// acknowledged, so the daemon sends no faster than the host keeps them.
    pub(super) async fn deliver(&self, body: Sequenced) -> Option<Sequenced> {
        let (Sequenced::ConnData { conn, .. }
        | Sequenced::ConnEof { conn }
        | Sequenced::ConnClose { conn }) = &body
        else {
            return Some(body);
        };
        let conn = *conn;
        let (to, piece) = {
            let mut open = self.lock();
            let Some(arriving) = open.get_mut(&conn) else {
                return Some(body);
            };
            let piece = match body {
                Sequenced::ConnData { bytes, .. } if bytes.len() as u64 > arriving.left => {
                    Piece::End(Err("the deck sent more of the project than it said".into()))
                }
                Sequenced::ConnData { bytes, .. } => {
                    arriving.left -= bytes.len() as u64;
                    Piece::Bytes(bytes)
                }
                Sequenced::ConnEof { .. } if arriving.left == 0 => Piece::End(Ok(())),
                _ => Piece::End(Err(
                    "the deck stopped sending the project's commits before the end".into(),
                )),
            };
            let to = arriving.to.clone();
            if matches!(piece, Piece::End(_)) {
                open.remove(&conn);
            }
            (to, piece)
        };
        if let Err(mpsc::error::SendTimeoutError::Timeout(_)) =
            to.send_timeout(piece, WRITE_LIMIT).await
        {
            // Its receiver finds nobody left to hear from.
            self.lock().remove(&conn);
        }
        None
    }
}

/// Start `spec`, which names a checkout: it is made first, in the
/// background, and the agent starts in it.
pub(super) fn start(host: &Arc<Host>, spec: StartSpec) {
    let (stop, stopped) = watch::channel(false);
    let helper = HelperGroup::default();
    if !host
        .agent
        .begin_preparing(host, spec.generation, stop, Arc::clone(&helper))
    {
        return;
    }
    let host = Arc::clone(host);
    tokio::spawn(async move {
        let made = tokio::select! {
            biased;
            () = told(stopped) => Err("stopped".to_string()),
            made = tokio::time::timeout(CHECKOUT_LIMIT, make(&host, &spec, &helper)) => {
                made.unwrap_or_else(|_| Err(format!(
                    "checking out the project took longer than {} minutes",
                    CHECKOUT_LIMIT.as_secs() / 60
                )))
            }
        };
        if made.is_ok() {
            host.returns.checked_out(&spec);
        }
        // Spawning forks and may block: off the executor.
        let _ = tokio::task::spawn_blocking(move || host.agent.prepared(&host, spec, made)).await;
    });
}

/// Resolve once the preparation is told to stop.
pub(super) async fn told(mut stopped: watch::Receiver<bool>) {
    if stopped.wait_for(|stop| *stop).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Make `spec`'s checkout, unless it is there.
async fn make(host: &Arc<Host>, spec: &StartSpec, helper: &HelperGroup) -> Result<(), String> {
    let Some(checkout) = &spec.checkout else {
        return Ok(());
    };
    let at = folder(host, checkout)
        .ok_or_else(|| format!("{:?} is not a folder name", checkout.name))?;
    let dirs = Arc::clone(host);
    tokio::task::spawn_blocking(move || super::agent::prepare_dirs(&dirs))
        .await
        .map_err(|e| e.to_string())??;
    if std::fs::symlink_metadata(&at).is_ok() {
        return Ok(());
    }
    let say = |line: &str| {
        let line: String = line.chars().filter(|c| !c.is_control()).collect();
        host.push(Sequenced::Out {
            generation: spec.generation,
            bytes: format!("[dot-agent-deck] {line}\r\n").into_bytes(),
        });
    };
    let stdin = match checkout.bundle {
        Some(bytes) => {
            say("receiving the project's commits that its remote does not have");
            std::process::Stdio::from(receive(host, spec.generation, bytes).await?)
        }
        None => std::process::Stdio::null(),
    };
    let request = Request::Checkout {
        work: host.options.work.clone(),
        checkout: checkout.clone(),
    };
    let (child, stdout) = Helper::spawn(host, spec, &request, stdin, helper)?;
    let mut lines = tokio::io::BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        say(&line);
    }
    child.finish().await
}

/// Ask the daemon for the bundle of `generation`'s checkout, `bytes` long,
/// and wait for all of it.
async fn receive(host: &Arc<Host>, generation: u32, bytes: u64) -> Result<std::fs::File, String> {
    let mut file = tempfile::tempfile_in(&host.options.state)
        .map_err(|e| format!("the project's commits cannot be kept on the agent's host: {e}"))?;
    /// Ends the connection however the wait for it ends.
    struct Open<'a>(&'a Host, u32);
    impl Drop for Open<'_> {
        fn drop(&mut self) {
            self.0.bundles.lock().remove(&self.1);
            self.0.push(Sequenced::ConnClose { conn: self.1 });
        }
    }
    let conn = host.next_conn();
    let (to, mut pieces) = mpsc::channel(PIECES);
    host.bundles
        .lock()
        .insert(conn, Arriving { left: bytes, to });
    let _open = Open(host, conn);
    host.push(Sequenced::ConnOpen {
        conn,
        kind: ConnKind::BundleIn,
        generation,
    });
    loop {
        match pieces.recv().await {
            Some(Piece::Bytes(bytes)) => {
                file = tokio::task::spawn_blocking(move || file.write_all(&bytes).map(|()| file))
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| {
                        format!("the project's commits could not be kept on the agent's host: {e}")
                    })?;
            }
            Some(Piece::End(ended)) => {
                ended?;
                break;
            }
            None => return Err("the project's commits were not received".into()),
        }
    }
    file.rewind()
        .map_err(|e| format!("the project's commits could not be read back: {e}"))?;
    Ok(file)
}

/// The git child ([`super::repo`]), leading a process group of its own. It
/// is reaped only once its output is at its end, so its group is still its
/// own whenever it is signalled; dropped before that, its group is killed.
pub(super) struct Helper {
    child: tokio::process::Child,
    stderr: tokio::task::JoinHandle<String>,
    group: HelperGroup,
}

impl Helper {
    /// Run `request` as the agent `spec` starts, with that agent's own
    /// environment, and hand back its stdout.
    pub(super) fn spawn(
        host: &Host,
        spec: &StartSpec,
        request: &Request,
        stdin: std::process::Stdio,
        group: &HelperGroup,
    ) -> Result<(Self, tokio::process::ChildStdout), String> {
        let exe = std::env::current_exe().unwrap_or_else(|_| host.options.exe.clone());
        let argv = vec![
            exe.to_string_lossy().into_owned(),
            "agent-host-git".to_string(),
            serde_json::to_string(request).map_err(|e| e.to_string())?,
        ];
        let mut command = tokio::process::Command::from(super::agent::as_agent(host, spec, argv)?);
        command
            .current_dir("/")
            .stdin(stdin)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|e| format!("cannot run git on the agent's host: {e}"))?;
        let pid = child.id().and_then(|pid| i32::try_from(pid).ok());
        group.store(pid.unwrap_or(0), Ordering::SeqCst);
        let stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");
        let stderr = tokio::spawn(async move {
            let mut kept = Vec::new();
            let _ = (&mut stderr).take(STDERR_KEPT).read_to_end(&mut kept).await;
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            String::from_utf8_lossy(&kept).trim().to_string()
        });
        Ok((
            Self {
                child,
                stderr,
                group: Arc::clone(group),
            },
            stdout,
        ))
    }

    /// Wait for it to end, its stdout already read to its end: why it
    /// failed, when it did.
    pub(super) async fn finish(mut self) -> Result<(), String> {
        let why = (&mut self.stderr).await.unwrap_or_default();
        self.group.store(0, Ordering::SeqCst);
        let status = self
            .child
            .wait()
            .await
            .map_err(|e| format!("git could not be waited for: {e}"))?;
        if status.success() {
            return Ok(());
        }
        let why: String = why.chars().filter(|c| !c.is_control()).take(1000).collect();
        Err(if why.is_empty() {
            format!("git ended with {status}")
        } else {
            why
        })
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.group.store(0, Ordering::SeqCst);
        // `id()` is `None` once the child was reaped.
        if let Some(pid) = self.child.id().and_then(|pid| i32::try_from(pid).ok()) {
            super::agent::signal_group(pid, libc::SIGKILL);
        }
        self.stderr.abort();
    }
}
