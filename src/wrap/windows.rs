//! `dot-agent-deck wrap` on Windows (PRD #164 item 6).
//!
//! The same contract as the Unix runtime in the parent module, met with what
//! Windows has:
//!
//! - **Codex does not outlive the wrapper.** Before it starts anything the
//!   wrapper joins a kill-on-close Job Object of its own
//!   ([`crate::platform::proc::join_wrap_job`]), so the child is born in it, and
//!   whatever is left in it dies when the wrapper exits by any route. That
//!   stands in for the Unix runtime's process group, signal forwarding and
//!   backstop process. A process started with a request to break away (a
//!   daemon, through [`crate::platform::detach`]) leaves the job, as it leaves
//!   a Unix wrapper's process group; and when the job cannot be made, the
//!   wrapper says so on stderr and runs the child without one.
//! - **The exit code is the child's, all 32 bits** ([`std::process::exit`]), so
//!   a status such as `0xC000013A` is not cut to a byte.
//! - **No stream is a console:** the child gets three pipes, copied to the
//!   wrapper's own streams unchanged.
//! - **Any stream is a console:** the child gets a console of its own, a
//!   pseudoconsole `portable-pty` opens at the size of the wrapper's, for all
//!   three streams. Unlike Unix, where each stream is routed on its own, a
//!   pseudoconsole cannot take one stream and leave the others, so a redirected
//!   stream of the wrapper's does not stay apart from the child's console. The
//!   wrapper's own console is switched to raw keys
//!   ([`crate::platform::console::ConsoleModes`]), so Ctrl-C reaches it as byte
//!   `0x03`, which it writes into the child's console, where it becomes the
//!   child's Ctrl-C; the wrapper itself also outlives a Ctrl-C that reaches its
//!   console ([`crate::platform::console::survive_ctrl_c_and_break`]). A resize
//!   of the wrapper's console is passed on within 50 ms, and once the child has
//!   exited its console is closed before the output is drained, because a
//!   pseudoconsole hands over what the child wrote last only when it closes.
//!   Off Unix there is no line discipline to read, so the wrapper announces
//!   the child's interface only from its output settling
//!   ([`InterfaceFact::OutputSettled`]), and it reports no input mode. What
//!   Codex asks its console about pastes the wrapper answers where the console
//!   does not ([`super::paste_questions`]).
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
        use crate::platform::shell::cmd_exe_line;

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
            not_on_the_network()?;
            let line = rest.join(" ");
            let line = cmd_exe_line(crate::platform::shell::one_cmd_exe_line(&line)?);
            return Ok(Self {
                program: found,
                args: line.args,
                env: line.env,
            });
        }
        // npm's own launcher hands `%*` to Node or to the package's program,
        // which read every argument back whole, so its target is started
        // directly, as the launch shim does: no `cmd.exe` reading, and none of
        // the refusals a batch file needs (PRD #2828).
        if is_batch_file(&found)
            && let Some((target, script)) =
                crate::telemetry::shim::npm_starts(&found, path.as_deref())
            && let Some(script) = match &script {
                None => Some(None),
                Some(script) => script.to_str().map(Some),
            }
        {
            return Ok(Self {
                program: target,
                args: script
                    .map(str::to_string)
                    .into_iter()
                    .chain(args.iter().cloned())
                    .collect(),
                env: Vec::new(),
            });
        }
        if is_batch_file(&found) {
            not_on_the_network()?;
            let batch = found
                .to_str()
                .ok_or_else(|| format!("{} is not a Unicode path", found.display()))?;
            let line = super::cmd_exe_batch_file_line(batch, args)?;
            return Ok(Self {
                program: crate::platform::shell::default_shell(None).into(),
                args: line.args,
                env: line.env,
            });
        }
        if is_cmd_exe(&found) {
            not_on_the_network()?;
        }
        Ok(Self {
            program: found,
            args: args.to_vec(),
            env: Vec::new(),
        })
    }
}

/// Refuse to start `cmd.exe` in a network folder, where it would run in
/// another one (PRD #2828).
fn not_on_the_network() -> Result<(), String> {
    crate::platform::shell::cmd_exe_refusal_here().map_or(Ok(()), Err)
}

/// Whether `program` is `cmd.exe`, by its file name.
pub(crate) fn is_cmd_exe(program: &std::path::Path) -> bool {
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

    if let Err(error) = crate::platform::console::survive_ctrl_c_and_break() {
        tracing::warn!(%error, "wrap: could not keep the wrapper running through a Ctrl-C");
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
    let consoles = [
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
        std::io::stderr().is_terminal(),
    ];
    if consoles.contains(&true) {
        run_console(program, launch, &emitter, pinned_home.as_deref())
    } else {
        run_pipe(program, launch, &emitter, pinned_home.as_deref())
    }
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

/// The command [`run_pipe`] starts, before its streams are set: `launch` in
/// the wrapper's working directory, with the wrapper's environment, the
/// line's variables and the pinned `CODEX_HOME`, and with the working
/// directory taken out of the program search ([`no_working_directory_search`]).
fn pipe_command(launch: &Launch, pinned_codex_home: Option<&std::path::Path>) -> StdCommand {
    let mut cmd = StdCommand::new(&launch.program);
    cmd.args(&launch.args).envs(launch.env.iter().copied());
    if let Some(home) = pinned_codex_home {
        cmd.env("CODEX_HOME", home);
    }
    if let Ok(dir) = std::env::current_dir() {
        cmd.current_dir(dir);
    }
    let (name, value) = no_working_directory_search();
    cmd.env(name, value);
    cmd
}

/// The command [`run_console`] starts in its pseudoconsole: the same as
/// [`pipe_command`]'s, built for `portable-pty`.
fn console_command(
    launch: &Launch,
    pinned_codex_home: Option<&std::path::Path>,
) -> portable_pty::CommandBuilder {
    let mut cmd = portable_pty::CommandBuilder::new(&launch.program);
    // The wrapper's own environment, exactly: on Windows `portable-pty` starts
    // from the process's variables and then lays the registry's System and
    // User ones over them, which would put back the registry's `PATH` in
    // place of the one the pane gave the wrapper.
    cmd.env_clear();
    for (name, value) in std::env::vars_os() {
        cmd.env(name, value);
    }
    cmd.args(&launch.args);
    for (name, value) in &launch.env {
        cmd.env(name, value);
    }
    if let Some(home) = pinned_codex_home {
        cmd.env("CODEX_HOME", home);
    }
    // Given explicitly: without one, `portable-pty` starts the child in the
    // user's profile folder rather than the wrapper's.
    if let Ok(dir) = std::env::current_dir() {
        cmd.cwd(dir);
    }
    let (name, value) = no_working_directory_search();
    cmd.env(name, value);
    cmd
}

/// The variable that keeps the child, and what it starts, from finding a
/// program in the working directory (SEC-3).
///
/// [`Launch::resolve`] looks the program itself up without the working
/// directory, but what that program runs is looked up by `cmd.exe` and by
/// Windows: npm's `codex.cmd` runs a bare `node`, which, in a project folder
/// holding a `node.exe` or `node.cmd`, would start that one. A deck pane sets
/// the variable for the wrapper already (`agent_pty`), but a wrapper started
/// on its own may not have it, so it is set on the child after the rest of its
/// environment. A program named by a path, such as `.\build.cmd`, still runs.
fn no_working_directory_search() -> (&'static str, &'static str) {
    (crate::platform::shell::NO_WORKING_DIRECTORY_SEARCH, "1")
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
    let mut cmd = pipe_command(&launch, pinned_codex_home);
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

/// At least one stream is a console: the child runs on a pseudoconsole of its
/// own (see the module docs for what that does and does not keep).
fn run_console(
    program: &str,
    launch: Launch,
    emitter: &Arc<Emitter>,
    pinned_codex_home: Option<&std::path::Path>,
) -> i32 {
    use crate::platform::console::ConsoleModes;
    use portable_pty::{PtyPair, PtySize, native_pty_system};

    // The child's console is drawn on the wrapper's stdout when that is a
    // console, else on its stderr when that is one, else on stdout.
    let on_stderr = !std::io::stdout().is_terminal() && std::io::stderr().is_terminal();
    // The visible window of the console the wrapper is attached to, read
    // through `CONOUT$` rather than a standard handle: in a deck pane the
    // standard handles are the ones the console handed out, which need not
    // be readable.
    let outer_size = || {
        crossterm::terminal::size()
            .ok()
            .map(|(cols, rows)| (rows, cols))
            .filter(|&(rows, cols)| rows > 0 && cols > 0)
    };
    let pty_size = |(rows, cols): (u16, u16)| PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    };
    let mut last_size = outer_size().unwrap_or((24, 80));
    let pair = match native_pty_system().openpty(pty_size(last_size)) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("Error: failed to open a console for `{program}`: {e}");
            return 1;
        }
    };
    let mut child = match pair
        .slave
        .spawn_command(console_command(&launch, pinned_codex_home))
    {
        Ok(child) => child,
        Err(e) => {
            eprintln!("Error: failed to spawn `{program}`: {e}");
            return 1;
        }
    };
    let streams = pair
        .master
        .try_clone_reader()
        .and_then(|reader| Ok((reader, pair.master.take_writer()?)));
    let (reader, writer) = match streams {
        Ok(streams) => streams,
        Err(e) => {
            eprintln!("Error: failed to reach the console of `{program}`: {e}");
            let _ = child.kill();
            return 1;
        }
    };
    emitter.emit_fork_session_start();
    let modes = ConsoleModes::enter();

    let detector = Arc::new(Mutex::new(Detector::with_rules(ruleset_for(
        &emitter.agent_type,
    ))));
    let interface = Arc::new(InterfaceWatch::output_only());
    let output_done = Arc::new(AtomicBool::new(false));
    let writer = Arc::new(Mutex::new(writer));
    {
        let typed = Arc::clone(&writer);
        let (emitter, detector, watch, done) = (
            Arc::clone(emitter),
            Arc::clone(&detector),
            Arc::clone(&interface),
            Arc::clone(&output_done),
        );
        std::thread::spawn(move || {
            let inner = if on_stderr {
                Outer::Stderr
            } else {
                Outer::Stdout
            };
            let shown = ActivityWriter { inner, watch };
            // As the key events a console reads characters from, which reach a
            // program whatever its input mode.
            let answer = |answer: &[u8]| {
                let mut keys = typed.lock().unwrap_or_else(|p| p.into_inner());
                let _ = keys
                    .write_all(&crate::status_osc::as_key_events(answer, false))
                    .and_then(|()| keys.flush());
            };
            let shown = super::paste_questions::Answering::new(shown, answer);
            tee(reader, shown, |line| {
                classify_and_emit(line, &detector, &emitter);
            });
            done.store(true, Ordering::SeqCst);
        });
    }
    std::thread::spawn(move || forward_input(writer));

    let mut quiet = (emitter.agent_type == AgentType::Codex && emitter.prompt_reports_unavailable)
        .then(QuietOutputIdle::new);
    let mut output_gone_at: Option<Instant> = None;
    let status = loop {
        if let Some(size) = outer_size()
            && size != last_size
        {
            let _ = pair.master.resize(pty_size(size));
            last_size = size;
        }
        // As on Unix (issue #243), logged as well as announced; only the
        // settle guess exists here.
        if let Some(fact) = interface.claim_settled() {
            tracing::info!(
                reason = fact.reason(),
                origin = fact.origin(),
                "wrap: observed the child's interface; announcing pre-prompt readiness"
            );
            emitter.emit_interface_ready(fact);
            if let Some(quiet) = quiet.as_mut() {
                quiet.note_settled(&detector, &interface, emitter);
            }
        }
        if let Some(quiet) = quiet.as_mut() {
            quiet.tick(&detector, &interface, emitter);
        }
        // The wrapper's own output closed while the child runs (the terminal
        // it drew on went away): end the child rather than leave it drawing
        // into a console nobody reads.
        if output_done.load(Ordering::SeqCst) {
            let since = output_gone_at.get_or_insert_with(Instant::now);
            if since.elapsed() >= Duration::from_millis(200) {
                let _ = child.kill();
            }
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

    // A pseudoconsole hands over the last of the child's output only when it
    // closes, and closing can wait for that output to be read, so it closes on
    // a thread of its own while the tee drains it.
    let PtyPair { master, slave } = pair;
    std::thread::spawn(move || {
        drop(slave);
        drop(master);
    });
    let _ = wait_flag(&output_done, DRAIN_LIMIT);
    drop(modes);
    report_exit(emitter, status.map(|status| status.exit_code() as i32))
}

/// Copy what is typed into the wrapper's stdin to the child's console: keys
/// read raw from a console, or bytes from a redirected stdin, until it ends.
fn forward_input(writer: Arc<Mutex<Box<dyn Write + Send>>>) {
    let send = |bytes: &[u8]| {
        let mut writer = writer.lock().unwrap_or_else(|p| p.into_inner());
        writer.write_all(bytes).and_then(|()| writer.flush())
    };
    if let Some(mut console) = crate::platform::console::ConsoleInput::stdin() {
        while let Ok(bytes) = console.read() {
            if send(&bytes).is_err() {
                break;
            }
        }
    } else {
        let mut stdin = std::io::stdin().lock();
        let mut buf = [0u8; 8192];
        while let Ok(n) = stdin.read(&mut buf) {
            if n == 0 || send(&buf[..n]).is_err() {
                break;
            }
        }
    }
    // Closing a pseudoconsole's input ends the pseudoconsole, and the child on
    // it with it: an ended stdin must leave the child running.
    std::mem::forget(writer);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// npm's own launcher, here for a package whose program is an `.exe`, is
    /// started through its target with each argument as it was given, a quote
    /// with a blank after it included, which Node and a Rust program read back
    /// whole. Another batch file is still refused such an argument (PRD #2828).
    #[test]
    fn npms_launcher_is_given_a_quote_with_a_blank_after_it() {
        let temp = crate::test_temp::tempdir().unwrap();
        let package = temp.path().join(r"node_modules\the agent");
        std::fs::create_dir_all(&package).unwrap();
        let agent = package.join("agent.exe");
        std::fs::copy(
            crate::platform::exe_lookup::system_program("ping.exe").unwrap(),
            &agent,
        )
        .unwrap();
        let npms = temp.path().join("codex.cmd");
        std::fs::write(
            &npms,
            "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\"%dp0%\\node_modules\\the agent\\agent.exe\"   %*\r\n",
        )
        .unwrap();
        let args: Vec<String> = ["-c", r#"notify=["a", "b"]"#, r#"fix "the login" tests"#]
            .map(String::from)
            .to_vec();
        let launch = Launch::resolve(npms.to_str().unwrap(), &args).expect("npm's launcher");
        assert!(same_file(&launch.program, &agent), "{:?}", launch.program);
        assert_eq!(launch.args, args);
        assert!(launch.env.is_empty());

        let other = temp.path().join("other.cmd");
        std::fs::write(
            &other,
            "@echo off\r\n\"%~dp0node_modules\\the agent\\agent.exe\" %*\r\n",
        )
        .unwrap();
        let refused = Launch::resolve(other.to_str().unwrap(), &args)
            .err()
            .expect("another batch file");
        assert!(
            refused.contains("a quote with a blank after it"),
            "{refused}"
        );
    }

    /// npm's `codex.cmd` in `dir`, as npm writes it for a package whose program
    /// is a script for Node, and that script with the text `js`.
    fn npms_codex(dir: &std::path::Path, js: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let script = dir.join(r"node_modules\@openai\codex\bin\codex.js");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::write(&script, js).unwrap();
        let launcher = dir.join("codex.cmd");
        std::fs::write(
            &launcher,
            "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n",
        )
        .unwrap();
        (launcher, script)
    }

    /// The launcher npm writes for Codex runs a script with Node. The wrapper
    /// starts that Node, here the one beside the launcher, with the script and
    /// then each argument as it was given (PRD #2828).
    #[test]
    fn npms_codex_is_started_as_node_with_its_script() {
        let temp = crate::test_temp::tempdir().unwrap();
        let (launcher, script) = npms_codex(temp.path(), "");
        let node = temp.path().join("node.exe");
        std::fs::copy(
            crate::platform::exe_lookup::system_program("ping.exe").unwrap(),
            &node,
        )
        .unwrap();
        let args = ["-c", r#"notify=["a", "b"]"#, r#"fix "the login" tests"#].map(String::from);
        let launch = Launch::resolve(launcher.to_str().unwrap(), &args).expect("npm's codex.cmd");
        assert!(same_file(&launch.program, &node), "{:?}", launch.program);
        let (first, rest) = launch.args.split_first().expect("the script");
        assert!(same_file(std::path::Path::new(first), &script), "{first}");
        assert_eq!(rest, args);
        assert!(launch.env.is_empty());
    }

    /// The same launcher with the real Node on `PATH`, started as the wrapper
    /// starts it with its output redirected and in a pane's console, which quote
    /// a command line with different code: the script reads back every argument
    /// as it was given (PRD #2828).
    #[test]
    fn npms_codex_reads_back_every_argument_it_is_given() {
        let temp = crate::test_temp::tempdir().unwrap();
        let (launcher, script) = npms_codex(
            temp.path(),
            "require('fs').writeFileSync(__dirname + '/got.json', JSON.stringify(process.argv.slice(2)));",
        );
        let got = script.with_file_name("got.json");
        let read_back = || -> Vec<String> {
            let text = std::fs::read_to_string(&got).expect("the script ran");
            std::fs::remove_file(&got).unwrap();
            serde_json::from_str(&text).unwrap()
        };
        let args = [
            "-c",
            r#"notify=["a", "b"]"#,
            r#"fix "the login" tests"#,
            "one\ntwo",
            r"C:\a b\",
        ]
        .map(String::from);
        let launch = Launch::resolve(launcher.to_str().unwrap(), &args).expect("npm's codex.cmd");

        stdout_of(pipe_command(&launch, None));
        assert_eq!(read_back(), args, "with its output redirected");

        let pair = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize {
                rows: 24,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut child = pair
            .slave
            .spawn_command(console_command(&launch, None))
            .unwrap();
        // Read, so that a full console cannot hold the script up.
        let mut reader = pair.master.try_clone_reader().unwrap();
        std::thread::spawn(move || std::io::copy(&mut reader, &mut std::io::sink()));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while child.try_wait().unwrap().is_none() {
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                panic!("the script did not end in the console");
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        drop(pair);
        assert_eq!(read_back(), args, "in a console");
    }

    fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
        std::fs::canonicalize(a).ok() == std::fs::canonicalize(b).ok()
    }

    /// A project folder holding a decoy `node.cmd`, and a tools folder, first on
    /// `PATH`, holding npm's `codex.cmd` (which runs a bare `node`) and the
    /// legitimate `node.cmd`. The process is moved into the project with the
    /// working-directory variable unset, as a wrapper started by hand in a
    /// downloaded project would be. Nextest runs each test in its own process,
    /// so changing this one's directory and environment touches no other test.
    fn planted_project() -> (tempfile::TempDir, std::path::PathBuf) {
        let temp = crate::test_temp::tempdir().unwrap();
        let project = temp.path().join("project");
        let tools = temp.path().join("tools");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(project.join("node.cmd"), "@echo decoy-node\r\n").unwrap();
        std::fs::write(tools.join("node.cmd"), "@echo legit-node\r\n").unwrap();
        std::fs::write(
            tools.join("codex.cmd"),
            "@ECHO off\r\nnode \"%~dp0codex.js\" %*\r\n",
        )
        .unwrap();
        let path = std::env::join_paths(std::iter::once(tools).chain(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        )))
        .unwrap();
        // SAFETY: this test process has no other thread reading the
        // environment while it is changed.
        unsafe {
            std::env::set_var("PATH", path);
            std::env::remove_var(crate::platform::shell::NO_WORKING_DIRECTORY_SEARCH);
        }
        std::env::set_current_dir(&project).unwrap();
        (temp, project)
    }

    /// `command`'s stdout, failing the test when it has not ended within a
    /// minute.
    fn stdout_of(mut command: StdCommand) -> String {
        command.stdin(Stdio::null()).stderr(Stdio::null());
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sent.send(command.output());
        });
        let output = received
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the child ended")
            .expect("the child started");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// SEC-3, the pipe path: in a project folder holding a decoy `node.cmd`,
    /// npm's `codex.cmd` started the way the wrapper's pipe path starts it runs
    /// the `node` on `PATH`. The control, the same launch without the
    /// wrapper's variable, runs the decoy, which is what the wrapper used to do.
    #[test]
    fn the_pipe_path_does_not_run_a_projects_planted_interpreter() {
        let (_temp, _project) = planted_project();
        let launch = Launch::resolve("codex", &[]).unwrap();

        let mut control = StdCommand::new(&launch.program);
        control.args(&launch.args).envs(launch.env.iter().copied());
        let control = stdout_of(control);
        assert!(
            control.contains("decoy-node"),
            "precondition: without the variable, cmd.exe finds the project's node first: {control:?}"
        );

        let ran = stdout_of(pipe_command(&launch, None));
        assert!(
            ran.contains("legit-node") && !ran.contains("decoy-node"),
            "the pipe path ran {ran:?}"
        );
    }

    /// SEC-3, the console path: the same layout, with npm's `codex.cmd`
    /// started in a pseudoconsole the way the wrapper's console path starts
    /// it, prints the `node` on `PATH` to its console and never the decoy.
    #[test]
    fn the_console_path_does_not_run_a_projects_planted_interpreter() {
        use std::io::Read as _;
        let (_temp, _project) = planted_project();
        let launch = Launch::resolve("codex", &[]).unwrap();
        let pair = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize {
                rows: 24,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut child = pair
            .slave
            .spawn_command(console_command(&launch, None))
            .unwrap();
        let mut reader = pair.master.try_clone_reader().unwrap();
        let screen = Arc::new(Mutex::new(Vec::new()));
        let shown = Arc::clone(&screen);
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                shown.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let text = loop {
            let text = String::from_utf8_lossy(&screen.lock().unwrap()).into_owned();
            if text.contains("legit-node") || text.contains("decoy-node") {
                break text;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the console showed neither interpreter: {text:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        let _ = child.wait();
        drop(pair);
        assert!(
            text.contains("legit-node") && !text.contains("decoy-node"),
            "the console path ran {text:?}"
        );
    }
}
