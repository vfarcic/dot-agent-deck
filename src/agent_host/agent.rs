//! PRD #2662 M2: one generation of the agent on the host's PTY.
//!
//! A `START` starts generation `n`: the command runs on a PTY of the
//! host's own, in its own process group (portable-pty `setsid`s it), with
//! an environment built from the `START` alone plus the host's endpoints —
//! nothing of the daemon's machine reaches it. Its output becomes `OUT`
//! frames; its exit becomes the generation's `exited` event, pushed only
//! once the output reader has drained (or a short bound passed), so the exit
//! is the last thing the daemon sees of it.

use std::io::{Read, Write};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{CommandBuilder, NativePtySystem, PtySize, PtySystem};

use super::Host;
use crate::agent_link::frame::{Event, HostState, Sequenced, StartSpec};

/// How long the exit waits for the output reader to drain once the child
/// has exited: a grandchild holding the PTY open must not hold the exit.
const DRAIN_AFTER_EXIT: Duration = Duration::from_secs(2);

/// One read of the PTY at most this many bytes, so one `OUT` frame stays
/// small.
const READ_CHUNK: usize = 32 << 10;

/// How many bytes of keystrokes wait for the agent's PTY at most. Past it
/// the host's inbound consumer waits for room, which stops the link's pump
/// reading and so holds the daemon back.
pub const INPUT_BYTES: usize = 1 << 20;

/// How long the inbound consumer waits for room for keystrokes. An agent
/// that has not read its terminal for that long has its further keystrokes
/// dropped, with a warning, until it reads again: a signal or a resize
/// queued behind them is not held up by an agent that never reads.
#[cfg(not(test))]
pub const INPUT_STALL: Duration = Duration::from_secs(5);
/// Shortened for the unit tests, which wait it out.
#[cfg(test)]
pub const INPUT_STALL: Duration = Duration::from_millis(500);

/// The running generation, if any.
#[derive(Default)]
pub struct AgentSlot {
    inner: Mutex<SlotInner>,
}

#[derive(Default)]
struct SlotInner {
    generation: u32,
    started_any: bool,
    running: Option<Running>,
}

struct Running {
    generation: u32,
    pgid: Option<i32>,
    master: Box<dyn portable_pty::MasterPty + Send>,
    input: Input,
    done: Arc<std::sync::atomic::AtomicBool>,
}

/// The running generation's keystroke queue, bounded to [`INPUT_BYTES`]:
/// each chunk holds permits for its bytes until the PTY writer wrote it.
#[derive(Clone)]
pub struct Input {
    tx: std_mpsc::Sender<(Vec<u8>, tokio::sync::OwnedSemaphorePermit)>,
    room: Arc<tokio::sync::Semaphore>,
}

/// What became of one chunk of keystrokes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Queued {
    /// Queued for the PTY.
    Queued,
    /// Dropped: the agent did not read its input for [`INPUT_STALL`].
    Dropped,
    /// The generation is gone.
    Gone,
}

impl Input {
    /// Queue `bytes`, waiting up to [`INPUT_STALL`] for room — not at all
    /// when `stalled` (the agent already failed to make room once and has
    /// not since). Never holds the slot's lock.
    pub async fn send(&self, bytes: Vec<u8>, stalled: bool) -> Queued {
        if bytes.is_empty() {
            return Queued::Queued;
        }
        let need = u32::try_from(bytes.len().min(INPUT_BYTES)).unwrap_or(u32::MAX);
        let permit = match Arc::clone(&self.room).try_acquire_many_owned(need) {
            Ok(permit) => permit,
            Err(tokio::sync::TryAcquireError::Closed) => return Queued::Gone,
            Err(tokio::sync::TryAcquireError::NoPermits) if stalled => return Queued::Dropped,
            Err(tokio::sync::TryAcquireError::NoPermits) => {
                match tokio::time::timeout(
                    INPUT_STALL,
                    Arc::clone(&self.room).acquire_many_owned(need),
                )
                .await
                {
                    Ok(Ok(permit)) => permit,
                    Ok(Err(_)) => return Queued::Gone,
                    Err(_) => return Queued::Dropped,
                }
            }
        };
        match self.tx.send((bytes, permit)) {
            Ok(()) => Queued::Queued,
            Err(_) => Queued::Gone,
        }
    }

    /// How many bytes wait for the PTY.
    pub fn queued_bytes(&self) -> usize {
        INPUT_BYTES.saturating_sub(self.room.available_permits())
    }
}

impl AgentSlot {
    /// The state and latest generation, as `HELLO` reports them.
    pub fn state(&self) -> (HostState, u32) {
        let inner = self.lock();
        let running = inner
            .running
            .as_ref()
            .is_some_and(|r| !r.done.load(std::sync::atomic::Ordering::SeqCst));
        (
            super::host_state(running, inner.started_any),
            inner.generation,
        )
    }

    /// The running generation's process group.
    pub fn pgid(&self) -> Option<i32> {
        self.lock().running.as_ref().and_then(|r| r.pgid)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SlotInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Start `spec`'s generation, ending a still-running older one first.
    /// A start that fails is reported as that generation's exit.
    pub fn start(&self, host: &Arc<Host>, spec: StartSpec) {
        let generation = spec.generation;
        {
            let mut inner = self.lock();
            if generation <= inner.generation && inner.started_any {
                tracing::warn!(
                    generation,
                    latest = inner.generation,
                    "agent host: ignoring a START for a generation already started"
                );
                return;
            }
            if let Some(old) = inner.running.take()
                && let Some(pgid) = old.pgid
            {
                signal_group(pgid, libc::SIGKILL);
            }
            inner.generation = generation;
            inner.started_any = true;
        }
        // `spawn` pushes the generation's `started` itself, before the
        // threads that push its output and its exit begin.
        match spawn(host, &spec) {
            Ok(running) => {
                self.lock().running = Some(running);
            }
            Err(error) => {
                tracing::warn!(generation, error, "agent host: the agent did not start");
                host.push(Sequenced::Event(Event::Exited {
                    generation,
                    code: None,
                    signal: None,
                    error: Some(error),
                }));
            }
        }
    }

    /// `SIGKILL` the running generation's process group, if any.
    pub fn kill_all(&self) {
        if let Some(pgid) = self.pgid() {
            signal_group(pgid, libc::SIGKILL);
        }
    }

    /// The running generation's keystroke queue, if one runs.
    pub fn input(&self) -> Option<Input> {
        self.lock().running.as_ref().map(|r| r.input.clone())
    }

    /// Send `signo` to generation `generation`'s process group, if it is
    /// the running one.
    pub fn signal(&self, generation: u32, signo: i32) {
        let inner = self.lock();
        match inner.running.as_ref() {
            Some(running) if running.generation == generation => {
                if let Some(pgid) = running.pgid {
                    signal_group(pgid, signo);
                }
            }
            _ => tracing::debug!(
                generation,
                signo,
                "agent host: a signal for a generation not running"
            ),
        }
    }

    /// Resize the running generation's PTY.
    pub fn resize(&self, rows: u16, cols: u16) {
        if rows == 0 || cols == 0 {
            return;
        }
        if let Some(running) = self.lock().running.as_ref() {
            let _ = running.master.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            });
        }
    }
}

fn signal_group(pgid: i32, signo: i32) {
    // SAFETY: `killpg(2)` on the agent's own group, which portable-pty's
    // `setsid` made it the leader of; it touches no other process group.
    let rc = unsafe { libc::killpg(pgid, signo) };
    if rc != 0 {
        tracing::debug!(
            pgid,
            signo,
            error = %std::io::Error::last_os_error(),
            "agent host: killpg failed"
        );
    }
}

/// The folder the generation runs in: `START`'s when it names a directory,
/// otherwise the host's work directory.
fn running_cwd(host: &Host, spec: &StartSpec) -> String {
    spec.cwd
        .as_deref()
        .filter(|cwd| std::path::Path::new(cwd).is_dir())
        .map(str::to_string)
        .unwrap_or_else(|| host.options.work.to_string_lossy().into_owned())
}

/// The variables the host sets itself, which win over `START`'s.
fn host_env(host: &Host) -> Vec<(String, String)> {
    let lossy = |p: &std::path::Path| p.to_string_lossy().into_owned();
    vec![
        (
            crate::agent_pty::DOT_AGENT_DECK_SOCKET.to_string(),
            lossy(&host.options.hook_socket),
        ),
        (
            crate::platform::paths::DOT_AGENT_DECK_EXE.to_string(),
            lossy(&host.options.exe),
        ),
        (
            "DOT_AGENT_DECK_ATTACH_SOCKET".to_string(),
            crate::agent_pty::UNREACHABLE_ATTACH_SOCKET.to_string(),
        ),
        ("HOME".to_string(), lossy(&host.options.home)),
    ]
}

/// The agent's argv: the command as a local pane runs it, under `setpriv`
/// when the host runs the agent as another uid.
pub(crate) fn agent_argv(spec: &StartSpec, agent_uid: Option<u32>) -> Vec<String> {
    let shell = crate::platform::shell::default_shell(spec.shell.as_deref());
    let mut argv: Vec<String> = match spec.command.as_deref().map(str::trim) {
        Some(command) if !command.is_empty() => {
            if crate::platform::shell::command_needs_shell_wrap(command) {
                vec![
                    shell,
                    crate::platform::shell::shell_command_flag().to_string(),
                    command.to_string(),
                ]
            } else {
                vec![command.to_string()]
            }
        }
        _ => vec![shell],
    };
    if let Some(uid) = agent_uid {
        let mut wrapped = vec![
            "setpriv".to_string(),
            format!("--reuid={uid}"),
            format!("--regid={uid}"),
            "--init-groups".to_string(),
            "--".to_string(),
        ];
        wrapped.append(&mut argv);
        argv = wrapped;
    }
    argv
}

/// The agent's environment: a clean base, then `START`'s, then the host's.
pub(crate) fn agent_env(
    spec: &StartSpec,
    host_env: &[(String, String)],
    path: Option<String>,
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = Vec::new();
    let mut set = |k: &str, v: &str| {
        env.retain(|(key, _)| key != k);
        env.push((k.to_string(), v.to_string()));
    };
    set(
        "PATH",
        path.as_deref()
            .unwrap_or("/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"),
    );
    set("TERM", "xterm-256color");
    for (k, v) in &spec.env {
        // `SHELL` is the wrap's choice, never exported (as for a local pane).
        if k == "SHELL" {
            continue;
        }
        set(k, v);
    }
    for (k, v) in host_env {
        set(k, v);
    }
    env
}

fn prepare_dirs(host: &Host) -> Result<(), String> {
    for dir in [&host.options.home, &host.options.work] {
        // The host chowns these as root: never through a link.
        if std::fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(format!(
                "{} is a symlink; the agent host does not follow it",
                dir.display()
            ));
        }
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        if let Some(uid) = host.options.agent_uid {
            chown(dir, uid)?;
        }
    }
    Ok(())
}

pub(crate) fn chown(path: &std::path::Path, uid: u32) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt as _;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("{}: has a NUL byte", path.display()))?;
    // SAFETY: `chown(2)` on a NUL-terminated path we own; no memory is
    // shared with the kernel past the call.
    if unsafe { libc::chown(c.as_ptr(), uid, uid) } != 0 {
        return Err(format!(
            "{}: chown to {uid}: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn spawn(host: &Arc<Host>, spec: &StartSpec) -> Result<Running, String> {
    prepare_dirs(host)?;
    super::home::seed(
        &host.options.home,
        &running_cwd(host, spec),
        &host.options.exe,
        host.options.agent_uid,
        spec,
    )
    .map_err(|e| format!("cannot prepare the agent's home: {e}"))?;
    let rows = spec.rows.clamp(1, crate::agent_pty::PTY_RESIZE_DIM_MAX);
    let cols = spec.cols.clamp(1, crate::agent_pty::PTY_RESIZE_DIM_MAX);
    let pair = NativePtySystem::default()
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| format!("cannot open a PTY: {e}"))?;
    let argv = agent_argv(spec, host.options.agent_uid);
    let mut cmd = CommandBuilder::from_argv(argv.iter().map(Into::into).collect());
    cmd.env_clear();
    for (k, v) in agent_env(spec, &host_env(host), std::env::var("PATH").ok()) {
        cmd.env(k, v);
    }
    cmd.cwd(running_cwd(host, spec));
    let mut child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| format!("cannot start {:?}: {e}", argv.first()))?;
    drop(pair.slave);
    let pgid = child.process_id().map(|pid| pid as i32);
    // First in the log for this generation: no output or exit can be pushed
    // ahead of it, since the threads that push those start below.
    host.push(Sequenced::Event(Event::Started {
        generation: spec.generation,
        pid: pgid.map(|p| p as u32),
        cwd: Some(running_cwd(host, spec)),
    }));
    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| format!("cannot read the PTY: {e}"))?;
    let mut writer = pair
        .master
        .take_writer()
        .map_err(|e| format!("cannot write the PTY: {e}"))?;
    let generation = spec.generation;
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let (input_tx, input_rx) = std_mpsc::channel::<(Vec<u8>, tokio::sync::OwnedSemaphorePermit)>();
    let room = Arc::new(tokio::sync::Semaphore::new(INPUT_BYTES));
    let input = Input {
        tx: input_tx,
        room: Arc::clone(&room),
    };
    std::thread::spawn(move || {
        // Each chunk's permits go back once it is written.
        while let Ok((bytes, _permit)) = input_rx.recv() {
            if writer
                .write_all(&bytes)
                .and_then(|()| writer.flush())
                .is_err()
            {
                break;
            }
        }
        // The PTY is gone: a sender waiting for room is told so.
        room.close();
    });

    let (drained_tx, drained_rx) = std_mpsc::channel::<()>();
    let reader_host = Arc::clone(host);
    let reader_done = Arc::clone(&done);
    std::thread::spawn(move || {
        let mut buf = vec![0u8; READ_CHUNK];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if reader_done.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    reader_host.push(Sequenced::Out {
                        generation,
                        bytes: buf[..n].to_vec(),
                    });
                }
            }
        }
        let _ = drained_tx.send(());
    });

    let waiter_host = Arc::clone(host);
    let waiter_done = Arc::clone(&done);
    std::thread::spawn(move || {
        let status = child.wait();
        let _ = drained_rx.recv_timeout(DRAIN_AFTER_EXIT);
        waiter_done.store(true, std::sync::atomic::Ordering::SeqCst);
        let (code, signal, error) = match status {
            // portable-pty keeps the signal's name private and shows it only
            // as `Terminated by <name>`.
            Ok(status) => match status.to_string().strip_prefix("Terminated by ") {
                Some(signal) => (None, Some(signal.to_string()), None),
                None => (Some(status.exit_code()), None, None),
            },
            Err(e) => (None, None, Some(e.to_string())),
        };
        tracing::info!(generation, ?code, ?signal, "agent host: the agent exited");
        waiter_host.push(Sequenced::Event(Event::Exited {
            generation,
            code,
            signal,
            error,
        }));
    });

    Ok(Running {
        generation,
        pgid,
        master: pair.master,
        input,
        done,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(command: Option<&str>) -> StartSpec {
        StartSpec {
            generation: 1,
            agent_type: None,
            command: command.map(str::to_string),
            shell: Some("/bin/sh".into()),
            cwd: None,
            env: vec![
                ("SHELL".into(), "/bin/zsh".into()),
                ("HOME".into(), "/daemon/home".into()),
                ("DOT_AGENT_DECK_PANE_ID".into(), "p1".into()),
            ],
            rows: 24,
            cols: 80,
            role: None,
        }
    }

    /// A multi-word command runs through the shell, a bare one directly, no
    /// command is the shell, and another uid is reached through `setpriv`.
    #[test]
    fn the_argv_is_built_as_a_local_pane_builds_it() {
        assert_eq!(agent_argv(&spec(Some("claude")), None), vec!["claude"]);
        assert_eq!(
            agent_argv(&spec(Some("claude --model haiku")), None),
            vec!["/bin/sh", "-c", "claude --model haiku"]
        );
        assert_eq!(agent_argv(&spec(None), None), vec!["/bin/sh"]);
        assert_eq!(
            agent_argv(&spec(Some("claude")), Some(1000)),
            vec![
                "setpriv",
                "--reuid=1000",
                "--regid=1000",
                "--init-groups",
                "--",
                "claude"
            ]
        );
    }

    /// The host's endpoints win over `START`'s, and `SHELL` is never
    /// exported.
    #[test]
    fn the_host_endpoints_win_and_shell_is_not_exported() {
        let env = agent_env(
            &spec(None),
            &[("HOME".into(), "/deck/home".into())],
            Some("/bin".into()),
        );
        let get = |k: &str| {
            env.iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("HOME"), Some("/deck/home"));
        assert_eq!(get("SHELL"), None);
        assert_eq!(get("PATH"), Some("/bin"));
        assert_eq!(get("TERM"), Some("xterm-256color"));
        assert_eq!(get("DOT_AGENT_DECK_PANE_ID"), Some("p1"));
        assert_eq!(env.iter().filter(|(k, _)| k == "HOME").count(), 1);
    }

    /// A generation that writes and exits at once still reaches the log as
    /// `started`, then its output, then `exited`: nothing of it is pushed
    /// ahead of its start, so the exit stays the last of it.
    #[test]
    fn the_start_is_logged_before_any_output_or_exit() {
        let dir = crate::test_temp::tempdir().expect("a scratch dir");
        let (host, _rx) = Host::new(super::super::HostOptions {
            listen: super::super::Listen::Tcp("127.0.0.1:0".parse().unwrap()),
            state: dir.path().join("state"),
            hook_socket: dir.path().join("run").join("h.sock"),
            home: dir.path().join("home"),
            work: dir.path().join("work"),
            agent_uid: None,
            exe: std::env::current_exe().unwrap(),
            exit_with_parent: false,
            claim_file: None,
        });
        for generation in 1..=10u32 {
            let mut start = spec(Some("printf burst; exit 3"));
            start.generation = generation;
            host.agent.start(&host, start);
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            let kinds = loop {
                let kinds: Vec<&'static str> = host.link.with_out(|log| {
                    log.after(0)
                        .filter(|(_, b)| match b {
                            Sequenced::Out { generation: g, .. } => *g == generation,
                            Sequenced::Event(Event::Started { generation: g, .. })
                            | Sequenced::Event(Event::Exited { generation: g, .. }) => {
                                *g == generation
                            }
                            _ => false,
                        })
                        .map(|(_, b)| match b {
                            Sequenced::Out { .. } => "out",
                            Sequenced::Event(Event::Started { .. }) => "started",
                            _ => "exited",
                        })
                        .collect()
                });
                if kinds.contains(&"exited") {
                    break kinds;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "generation {generation} never exited: {kinds:?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            };
            assert_eq!(
                kinds.first(),
                Some(&"started"),
                "gen {generation}: {kinds:?}"
            );
            assert_eq!(kinds.last(), Some(&"exited"), "gen {generation}: {kinds:?}");
        }
    }
}
