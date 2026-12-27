//! PRD #2662 M5b: the repository an agent works on, cloned on its host before
//! the agent starts ([`crate::agent_link::frame::StartSpec::checkout`]).
//!
//! A clone can take minutes, so it never holds up the frames the link
//! delivers, the signal that stops it among them. [`start`] marks the
//! generation as being prepared in the agent's slot
//! ([`super::agent::AgentSlot`]), which is what a signal, a newer `START`,
//! keystrokes and a resize meet meanwhile, and does the work on a task of its
//! own: git, in a child with the agent's rights and environment
//! ([`super::repo`]), its lines shown in the pane; then the agent, in the
//! clone.
//!
//! A clone that fails is the generation's exit, with git's reason. One that
//! is already there (a restart) is kept as the agent left it.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _};
use tokio::sync::watch;

use super::Host;
use super::repo::{Job, Request, Said};
use crate::agent_link::frame::{
    Checkout, Event, MAX_FRAME_BYTES, RepositoryAsk, RepositoryReply, Sequenced, StartSpec,
};

/// How long one clone may take.
pub const CHECKOUT_LIMIT: Duration = Duration::from_secs(30 * 60);

/// The most of the git child's stderr kept for its error.
const STDERR_KEPT: u64 = 16 << 10;

/// The process group of the git child running now, 0 when there is none: how
/// a host that is ending stops it ([`super::agent::AgentSlot::kill_all`]).
pub type HelperGroup = Arc<AtomicI32>;

/// The folder of `checkout` under the host's work directory; `None` when its
/// name is not one plain folder name.
fn folder(host: &Host, checkout: &Checkout) -> Option<PathBuf> {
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
                    "cloning the repository took longer than {} minutes",
                    CHECKOUT_LIMIT.as_secs() / 60
                )))
            }
        };
        // Spawning forks and may block: off the executor.
        let _ = tokio::task::spawn_blocking(move || host.agent.prepared(&host, spec, made)).await;
    });
}

/// Resolve once the preparation is told to stop.
async fn told(mut stopped: watch::Receiver<bool>) {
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
    let request = Request {
        work: host.options.work.clone(),
        job: Job::CheckOut(checkout.clone()),
    };
    let (child, stdout) = Helper::spawn(host, &spec.env, &request, helper)?;
    let mut lines = tokio::io::BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        match serde_json::from_str(&line) {
            Ok(Said::Line(line)) => say(&line),
            Ok(Said::Branches(report)) => host.push(Sequenced::Event(Event::Branches {
                generation: spec.generation,
                report,
            })),
            Err(_) => {}
        }
    }
    child.finish().await
}

/// PRD #2662 M9f: answer `ask` about a repository in the git child, which
/// checks nothing out ([`super::repo_read`]).
pub(super) async fn read_repository(host: &Arc<Host>, ask: RepositoryAsk) -> RepositoryReply {
    let read = async {
        let dirs = Arc::clone(host);
        tokio::task::spawn_blocking(move || super::agent::prepare_dirs(&dirs))
            .await
            .map_err(|e| e.to_string())??;
        let request = Request {
            work: host.options.work.clone(),
            job: Job::Read(ask.question),
        };
        let (child, stdout) = Helper::spawn(host, &ask.env, &request, &HelperGroup::default())?;
        // Room for the frame around the answer.
        let most = MAX_FRAME_BYTES as u64 - 1024;
        let mut said = Vec::new();
        let mut stdout = stdout.take(most + 1);
        let _ = stdout.read_to_end(&mut said).await;
        if said.len() as u64 > most {
            return Err("the repository's answer is too large".to_string());
        }
        child.finish().await?;
        serde_json::from_slice(&said).map_err(|e| format!("git answered oddly: {e}"))
    };
    let answer = tokio::time::timeout(CHECKOUT_LIMIT, read)
        .await
        .unwrap_or_else(|_| Err("reading the repository took too long".to_string()));
    let (contents, error) = match answer {
        Ok(contents) => (Some(contents), None),
        Err(why) => (None, Some(why)),
    };
    RepositoryReply {
        req: ask.req,
        contents,
        error,
    }
}

/// The git child ([`super::repo`]), leading a process group of its own. It
/// is reaped only once its output is at its end, so its group is still its
/// own whenever it is signalled; dropped before that, its group is killed.
struct Helper {
    child: tokio::process::Child,
    stderr: tokio::task::JoinHandle<String>,
    group: HelperGroup,
}

impl Helper {
    /// Run `request` with the agent's rights and, of the environment, `env`,
    /// and hand back its stdout.
    fn spawn(
        host: &Host,
        env: &[(String, String)],
        request: &Request,
        group: &HelperGroup,
    ) -> Result<(Self, tokio::process::ChildStdout), String> {
        let exe = std::env::current_exe().unwrap_or_else(|_| host.options.exe.clone());
        let argv = vec![
            exe.to_string_lossy().into_owned(),
            "agent-host-git".to_string(),
            serde_json::to_string(request).map_err(|e| e.to_string())?,
        ];
        let mut command = tokio::process::Command::from(super::agent::as_agent(host, env, argv)?);
        command
            .current_dir("/")
            .stdin(std::process::Stdio::null())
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
    async fn finish(mut self) -> Result<(), String> {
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
