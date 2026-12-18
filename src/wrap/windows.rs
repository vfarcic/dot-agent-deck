//! `dot-agent-deck wrap` on Windows (PRD #164 item 6).
//!
//! The same contract as the Unix runtime in the parent module, met with what
//! Windows has:
//!
//! - **Codex cannot outlive the wrapper.** Before it starts anything the wrapper
//!   joins a kill-on-close Job Object of its own
//!   ([`crate::platform::proc::join_wrap_job`]), so the child is born in it, and
//!   whatever is left in it dies when the wrapper exits by any route. That
//!   stands in for the Unix runtime's process group, signal forwarding and
//!   backstop process.
//! - **The exit code is the child's, all 32 bits** ([`std::process::exit`]), so
//!   a status such as `0xC000013A` is not cut to a byte.
//! - **No stream is a console:** the child gets three pipes, copied to the
//!   wrapper's own streams unchanged.
//! - **How the child is started** ([`Launch`]): a program name is looked up the
//!   way `cmd.exe` would, through `PATHEXT`, so npm's `codex.cmd` starts rather
//!   than the `sh` script beside it; a batch file and a `cmd /C <line>` run
//!   through `cmd.exe` with the line as typed
//!   ([`crate::platform::shell::cmd_exe_line`]).

use std::io::IsTerminal as _;

use super::*;

/// The `cmd /C` line, batch file or program the wrapper starts, ready for
/// either way of starting it.
struct Launch {
    program: std::path::PathBuf,
    args: Vec<String>,
    /// Variables the line reads, from [`crate::platform::shell::cmd_exe_line`].
    env: Vec<(&'static str, &'static str)>,
}

impl Launch {
    /// How to start `program` with `args`, or why it cannot be started.
    fn resolve(program: &str, args: &[String]) -> Result<Self, String> {
        use crate::platform::exe_lookup::{LookupStyle, is_batch_file, windows_command_program};
        use crate::platform::shell::{cmd_exe_batch_arg, cmd_exe_line, cmd_exe_path};

        let path = std::env::var_os("PATH");
        let cwd = std::env::current_dir().ok();
        let found = windows_command_program(
            program,
            path.as_deref(),
            cwd.as_deref(),
            &LookupStyle::host(),
        )?;
        // `cmd /C <line>`, which is how the deck hands the wrapper a command only
        // `cmd.exe` can run: the line goes to `cmd.exe` as it was typed.
        if is_cmd_exe(&found)
            && let [switch, rest @ ..] = args
            && switch.eq_ignore_ascii_case("/c")
            && !rest.is_empty()
        {
            let line = rest.join(" ");
            let line = cmd_exe_line(crate::platform::shell::one_cmd_exe_line(&line)?);
            return Ok(Self {
                program: found,
                args: line.args,
                env: line.env,
            });
        }
        if is_batch_file(&found) {
            let mut line = cmd_exe_path(
                found
                    .to_str()
                    .ok_or_else(|| format!("{} is not a Unicode path", found.display()))?,
            );
            for arg in args {
                line.push(' ');
                line.push_str(&cmd_exe_batch_arg(arg)?);
            }
            let line = cmd_exe_line(&line);
            return Ok(Self {
                program: crate::platform::shell::default_shell(None).into(),
                args: line.args,
                env: line.env,
            });
        }
        Ok(Self {
            program: found,
            args: args.to_vec(),
            env: Vec::new(),
        })
    }
}

/// Whether `program` is `cmd.exe`, by its file name.
fn is_cmd_exe(program: &std::path::Path) -> bool {
    program
        .file_stem()
        .is_some_and(|stem| stem.eq_ignore_ascii_case("cmd"))
}

/// The Windows entry point behind [`super::run_wrap`]. It never returns: the
/// wrapper exits with the child's exit code, which on Windows is 32 bits wide
/// and so does not fit an [`ExitCode`].
pub(super) fn run_wrap(agent_override: Option<&str>, command: &[String]) -> ExitCode {
    let code = run(agent_override, command);
    let _ = std::io::stdout().flush();
    std::process::exit(code)
}

fn run(agent_override: Option<&str>, command: &[String]) -> i32 {
    let Some((program, args)) = command.split_first() else {
        eprintln!(
            "Error: `wrap` requires a command after `--`, e.g. `dot-agent-deck wrap -- codex`."
        );
        return 1;
    };

    // Before any child exists, so every one is born in the job. The handle is
    // never closed by this process: closing it would kill everything in the
    // job, this wrapper included, before it could report the child's exit.
    // Windows closes it when the wrapper exits, which is the point.
    match crate::platform::proc::join_wrap_job() {
        Ok(job) => std::mem::forget(job),
        Err(error) => tracing::warn!(
            %error,
            "wrap: could not put the wrapper in a kill-on-close job; the agent may outlive it"
        ),
    }

    let (emitter, pinned_home) = start_session(agent_override, program, args);
    let args = launch_args(program, args);
    let launch = match Launch::resolve(program, &args) {
        Ok(launch) => launch,
        Err(why) => {
            eprintln!("Error: failed to spawn `{program}`: {why}");
            return 1;
        }
    };
    run_pipe(program, launch, &emitter, pinned_home.as_deref())
}

/// The wrapper's own stdout or stderr, as the tee writes to it: every write is
/// flushed at once, so the child's output passes through as it comes.
enum Outer {
    Stdout,
    Stderr,
}

impl Write for Outer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Stdout => {
                let mut out = std::io::stdout().lock();
                let written = out.write(buf)?;
                out.flush()?;
                Ok(written)
            }
            Self::Stderr => std::io::stderr().lock().write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Stdout => std::io::stdout().flush(),
            Self::Stderr => std::io::stderr().flush(),
        }
    }
}

/// How long the wrapper waits, once the child has exited, for the output still
/// on its way to reach the wrapper's streams. A process the child started can
/// hold the child's output open after the child is gone; past this the wrapper
/// reports the exit anyway, and the job ends that process.
const DRAIN_LIMIT: Duration = Duration::from_secs(2);

/// Wait up to `limit` for every thread in `threads` to finish.
fn join_within(threads: Vec<std::thread::JoinHandle<()>>, limit: Duration) {
    let deadline = Instant::now() + limit;
    for thread in threads {
        while !thread.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        if thread.is_finished() {
            let _ = thread.join();
        }
    }
}

/// The final event's [`crate::event::WRAPPER_CHILD_EXIT_METADATA_KEY`]: the
/// child's exit code as a signed decimal, or `unknown` when the wait failed.
fn child_exit_metadata(code: Option<i32>) -> HashMap<String, String> {
    HashMap::from([(
        crate::event::WRAPPER_CHILD_EXIT_METADATA_KEY.to_string(),
        code.map_or_else(|| "unknown".to_string(), |code| code.to_string()),
    )])
}

/// Report the child's exit to the deck, as the Unix runtime does: `Idle` for 0,
/// `Error` otherwise, and answer the code the wrapper exits with.
fn report_exit(emitter: &Emitter, code: Option<i32>) -> i32 {
    emitter.close_classified();
    emitter.emit_with_metadata(
        if code == Some(0) {
            EventType::Idle
        } else {
            EventType::Error
        },
        child_exit_metadata(code),
    );
    code.unwrap_or(1)
}

/// No stream is a console: the child gets a pipe for each, its stdout and
/// stderr copied to the wrapper's unchanged and kept apart, and the wrapper's
/// stdin copied to it and then closed.
fn run_pipe(
    program: &str,
    launch: Launch,
    emitter: &Arc<Emitter>,
    pinned_codex_home: Option<&std::path::Path>,
) -> i32 {
    let mut cmd = StdCommand::new(&launch.program);
    cmd.args(&launch.args).envs(launch.env.iter().copied());
    if let Some(home) = pinned_codex_home {
        cmd.env("CODEX_HOME", home);
    }
    if let Ok(dir) = std::env::current_dir() {
        cmd.current_dir(dir);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            eprintln!("Error: failed to spawn `{program}`: {e}");
            return 1;
        }
    };
    emitter.emit_fork_session_start();

    let child_stdout = child.stdout.take().expect("piped child stdout");
    let child_stderr = child.stderr.take().expect("piped child stderr");
    let child_stdin = child.stdin.take().expect("piped child stdin");
    let detector = Arc::new(Mutex::new(Detector::with_rules(ruleset_for(
        &emitter.agent_type,
    ))));
    // As on Unix (issue #1493): a Codex whose prompt hook is not running has its
    // output's quiet noticed here.
    let mut quiet = (emitter.agent_type == AgentType::Codex && emitter.prompt_reports_unavailable)
        .then(|| {
            (
                QuietOutputIdle::new(),
                Arc::new(InterfaceWatch::output_only()),
            )
        });
    let watch = quiet.as_ref().map(|(_, watch)| watch);
    let tees = vec![
        spawn_pipe_tee(child_stdout, Outer::Stdout, emitter, &detector, watch),
        spawn_pipe_tee(child_stderr, Outer::Stderr, emitter, &detector, watch),
    ];
    // The wrapper's stdin, copied to the child's until it ends; then the
    // child's is closed, so a child reading to the end finishes.
    std::thread::spawn(move || {
        let mut child_stdin = child_stdin;
        let mut stdin = std::io::stdin().lock();
        let mut buf = [0u8; 8192];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if child_stdin.write_all(&buf[..n]).is_err() || child_stdin.flush().is_err() {
                        break;
                    }
                }
            }
        }
    });

    let status = loop {
        if let Some((quiet, watch)) = quiet.as_mut() {
            quiet.tick(&detector, watch, emitter);
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(e) => {
                eprintln!("Error: failed to wait on wrapped `{program}`: {e}");
                let _ = child.kill();
                break None;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    join_within(tees, DRAIN_LIMIT);
    report_exit(emitter, status.and_then(|status| status.code()))
}
