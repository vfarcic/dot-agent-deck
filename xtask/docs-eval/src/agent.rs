//! Running the model: an isolated HOME holding only a login, and one
//! `claude -p` per question with read-only tools confined to the built site.
//!
//! The isolated HOME is what keeps the developer's own Claude Code setup out
//! of the eval: their hooks (the deck's among them), plugins, MCP servers,
//! `CLAUDE.md` and memory are not in it. `--safe-mode` turns off what the
//! HOME does not cover: a `CLAUDE.md`, skills, plugins, hooks or MCP servers
//! found in a directory above the site (admin-managed policy still applies).
//! `--restricted` keeps the file tools inside the working directory, which is
//! the site, and `--tools` leaves only `Read`, `Glob` and `Grep`. (`--bare`
//! would also skip customizations, but it skips the OAuth login too.)

use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How the agent authenticates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auth {
    /// An access-only copy of the developer's Claude Code login.
    OAuth,
    /// `ANTHROPIC_API_KEY` from the environment, passed to the agent.
    ApiKey,
}

/// What `--auth` asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthChoice {
    Auto,
    OAuth,
    ApiKey,
}

/// The login copy must stay valid at least this long, so a run does not lose
/// its credential half way.
pub const LOGIN_MARGIN: Duration = Duration::from_secs(30 * 60);

/// The copy of a Claude Code credentials document the isolated HOME gets:
/// `claudeAiOauth` with every refresh-token key removed, and nothing else.
/// Without a refresh token the agent cannot rotate the developer's login, so
/// their own `~/.claude` login keeps working after the run. Refused when there
/// is no access token or it expires within `margin`.
pub fn access_only_login(
    document: &Value,
    now: SystemTime,
    margin: Duration,
) -> Result<Value, String> {
    let oauth = document
        .get("claudeAiOauth")
        .ok_or("the Claude Code credentials carry no `claudeAiOauth` login")?;
    if oauth
        .get("accessToken")
        .and_then(Value::as_str)
        .is_none_or(|t| t.trim().is_empty())
    {
        return Err("the Claude Code login carries no access token".into());
    }
    let expires_ms = oauth
        .get("expiresAt")
        .and_then(Value::as_u64)
        .ok_or("the Claude Code login has no `expiresAt`")?;
    let now_ms = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let needed = now_ms + margin.as_millis() as u64;
    if expires_ms < needed {
        let left = expires_ms.saturating_sub(now_ms) / 60_000;
        return Err(format!(
            "the Claude Code login's access token expires in {left} minute(s), less than the \
             {} the eval needs; run `claude` once so it refreshes, or pass --auth api-key",
            margin.as_secs() / 60
        ));
    }
    let mut oauth = oauth.clone();
    if let Some(fields) = oauth.as_object_mut() {
        fields.retain(|k, _| !k.to_ascii_lowercase().contains("refresh"));
    }
    Ok(serde_json::json!({ "claudeAiOauth": oauth }))
}

/// The developer's Claude Code credentials document: the file on Linux, and
/// on macOS the login Keychain item when there is no file.
fn host_credentials() -> Option<Vec<u8>> {
    let home = std::env::var_os("HOME")?;
    let file = PathBuf::from(home).join(".claude/.credentials.json");
    if let Ok(bytes) = std::fs::read(&file) {
        return Some(bytes);
    }
    if cfg!(target_os = "macos") {
        let out = Command::new("security")
            .args([
                "find-generic-password",
                "-s",
                "Claude Code-credentials",
                "-w",
            ])
            .output()
            .ok()?;
        if out.status.success() {
            return Some(out.stdout);
        }
    }
    None
}

fn api_key() -> Option<String> {
    std::env::var("ANTHROPIC_API_KEY")
        .ok()
        .filter(|k| !k.trim().is_empty())
}

/// Seed `home` with the credential `choice` selects and say which one it is.
/// `Auto` prefers the login and falls back to `ANTHROPIC_API_KEY`.
pub fn seed_home(home: &Path, choice: AuthChoice) -> Result<Auth, String> {
    let login = || -> Result<Value, String> {
        let bytes = host_credentials().ok_or(
            "no Claude Code login found (~/.claude/.credentials.json, or the macOS Keychain)",
        )?;
        let doc: Value = serde_json::from_slice(&bytes)
            .map_err(|e| format!("the Claude Code credentials do not parse: {e}"))?;
        access_only_login(&doc, SystemTime::now(), LOGIN_MARGIN)
    };
    let auth = match choice {
        AuthChoice::ApiKey => Auth::ApiKey,
        AuthChoice::OAuth => {
            write_login(home, &login()?)?;
            Auth::OAuth
        }
        AuthChoice::Auto => match login() {
            Ok(doc) => {
                write_login(home, &doc)?;
                Auth::OAuth
            }
            Err(login_err) if api_key().is_some() => {
                eprintln!("docs-eval: {login_err}; using ANTHROPIC_API_KEY instead");
                Auth::ApiKey
            }
            Err(login_err) => {
                return Err(format!("{login_err}, and ANTHROPIC_API_KEY is not set"));
            }
        },
    };
    if auth == Auth::ApiKey && api_key().is_none() {
        return Err("--auth api-key needs ANTHROPIC_API_KEY".into());
    }
    Ok(auth)
}

/// The directory under a run's HOME that [`write_login`] writes the login
/// copy into, and the copy's file name; cleanup removes that file first.
pub(crate) const LOGIN_DIR: &str = ".claude";
pub(crate) const LOGIN_FILE: &str = ".credentials.json";

/// Write the access-only login into `home`. The file is created fresh with
/// mode 0600 (and its directory 0700): a file already at that path, or a
/// symlink there, is removed first rather than written through, so a stale
/// world-readable copy cannot keep its mode.
pub(crate) fn write_login(home: &Path, doc: &Value) -> Result<(), String> {
    let dir = home.join(LOGIN_DIR);
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("cannot restrict {}: {e}", dir.display()))?;
    }
    let path = dir.join(LOGIN_FILE);
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot replace {}: {e}", path.display())),
    }
    let bytes = serde_json::to_vec(doc).map_err(|e| e.to_string())?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    // An ACL inherited from above could grant another user what mode 0600
    // does not (macOS; see `workdir::check_acl`). Checked before the login is
    // written, and the empty file removed when refused.
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        let checked = std::fs::File::open(&dir)
            .map_err(|e| format!("cannot open {}: {e}", dir.display()))
            .and_then(|d| {
                crate::workdir::check_acl(
                    d.as_fd(),
                    &format!("the credential directory {}", dir.display()),
                    &dir,
                )
            })
            .and_then(|()| {
                crate::workdir::check_acl(
                    file.as_fd(),
                    &format!("the credential copy {}", path.display()),
                    &path,
                )
            });
        if let Err(e) = checked {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
    }
    std::io::Write::write_all(&mut file, &bytes)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// The prompt one question is asked with. `base_url` is the site origin the
/// built `llms.txt` links on. The reply must end with a final answer opened by
/// [`crate::grade::MARKER`] and at most [`crate::grade::MAX_ANSWER_CHARS`]
/// characters long: that block alone is graded.
pub fn prompt(question: &str, base_url: &str) -> String {
    let marker = crate::grade::MARKER;
    let max = crate::grade::MAX_ANSWER_CHARS;
    format!(
        "You are helping a user of dot-agent-deck. The current directory holds the \
         dot-agent-deck documentation website and nothing else; it is your only source. \
         Start from ./llms.txt. A link of the form {base_url}/<path> is the local file \
         ./<path>. Do not answer from memory.\n\n\
         End your reply with your final answer: a line that starts with {marker} followed by \
         the exact command, flag, setting, key, value or name the user needs, then at most one \
         short sentence of explanation. Only the text after the last line starting with \
         {marker} is graded, and it must be no longer than {max} characters, backticks and \
         spaces included; aim for under 300. Answer every part the question asks (each \
         setting, value, section and file it names), and leave out what it does not ask, such \
         as a restatement of the question. If the documentation does not answer the question, end with {marker} NOT FOUND.\n\nQuestion: {question}"
    )
}

/// The `claude` argument list for one run, `prompt` last.
pub fn claude_args(model: &str, prompt: &str) -> Vec<String> {
    [
        "-p",
        "--model",
        model,
        "--output-format",
        "stream-json",
        "--verbose",
        "--tools",
        "Read,Glob,Grep",
        "--allowedTools",
        "Read,Glob,Grep",
        "--restricted",
        "--safe-mode",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--permission-mode",
        "dontAsk",
    ]
    .iter()
    .map(|s| s.to_string())
    .chain(std::iter::once(prompt.to_string()))
    .collect()
}

/// One finished (or abandoned) agent run.
pub struct Run {
    pub stdout: String,
    pub stderr: String,
    pub duration: Duration,
    /// Set when the run timed out, was cancelled, could not start, or exited
    /// non-zero.
    pub error: Option<String>,
}

/// Run `claude` once in `site` with `home` as its HOME and an otherwise
/// cleared environment. `timeout` bounds the whole run: the child's exit and
/// the collection of its output. Past it, the child's whole process group is
/// killed (on Unix the child leads its own group, so a descendant still
/// holding stdout or stderr goes too), and what was read so far is returned
/// with a `timed out` error.
pub fn run_claude(
    claude: &Path,
    site: &Path,
    home: &Path,
    auth: Auth,
    model: &str,
    prompt: &str,
    timeout: Duration,
) -> Run {
    run_claude_cancellable(
        claude,
        site,
        home,
        auth,
        model,
        prompt,
        timeout,
        &AtomicBool::new(false),
    )
}

/// [`run_claude`] that also stops when `cancelled` is set (the evaluator's
/// SIGINT/SIGTERM coordinator sets it): the flag is polled while waiting for
/// the child's exit and while collecting its output, and once it is set the
/// child's process group is killed, the child reaped, and what was read so
/// far returned with a `cancelled` error.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_claude_cancellable(
    claude: &Path,
    site: &Path,
    home: &Path,
    auth: Auth,
    model: &str,
    prompt: &str,
    timeout: Duration,
    cancelled: &AtomicBool,
) -> Run {
    run_claude_supervised(
        claude,
        site,
        home,
        auth,
        model,
        prompt,
        timeout,
        cancelled,
        &spawn_collector_thread,
    )
}

/// Starts one pipe reader; [`spawn_collector_thread`] in production, a failing
/// or panicking stand-in in tests.
pub(crate) type SpawnCollector<'a> =
    &'a dyn Fn(Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()>;

/// Start `reader` on a thread of its own, returning the OS's refusal as an
/// error rather than panicking as `std::thread::spawn` does.
fn spawn_collector_thread(reader: Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("docs-eval-pipe".into())
        .spawn(reader)
        .map(drop)
}

/// [`run_claude_cancellable`] with the pipe readers' thread creation injected.
/// From a successful spawn on, the child is held by a [`ChildGuard`], so a
/// collector that cannot start (an error from `spawn`) or a panic unwinding
/// out of this function kills the child's process group and reaps the child.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_claude_supervised(
    claude: &Path,
    site: &Path,
    home: &Path,
    auth: Auth,
    model: &str,
    prompt: &str,
    timeout: Duration,
    cancelled: &AtomicBool,
    spawn: SpawnCollector<'_>,
) -> Run {
    let started = Instant::now();
    let Some(deadline) = started.checked_add(timeout) else {
        return Run {
            stdout: String::new(),
            stderr: String::new(),
            duration: Duration::ZERO,
            error: Some(format!("the timeout {timeout:?} is too large")),
        };
    };
    let mut cmd = Command::new(claude);
    cmd.args(claude_args(model, prompt))
        .current_dir(site)
        .env_clear()
        .env("HOME", home)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("TERM", "dumb")
        .env("DISABLE_AUTOUPDATER", "1")
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    for var in ["LANG", "LC_ALL", "SSL_CERT_FILE", "SSL_CERT_DIR"] {
        if let Some(v) = std::env::var_os(var) {
            cmd.env(var, v);
        }
    }
    if auth == Auth::ApiKey
        && let Some(key) = api_key()
    {
        cmd.env("ANTHROPIC_API_KEY", key);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => ChildGuard::new(c),
        Err(e) => {
            return Run {
                stdout: String::new(),
                stderr: String::new(),
                duration: started.elapsed(),
                error: Some(format!("cannot start {}: {e}", claude.display())),
            };
        }
    };
    let pipes = child.pipes();
    let collectors = pipes.and_then(|(out, err)| {
        let stdout = Collector::start(out, spawn)?;
        let stderr = Collector::start(err, spawn)?;
        Ok((stdout, stderr))
    });
    let (stdout, stderr) = match collectors {
        Ok(pair) => pair,
        Err(e) => {
            child.stop();
            return Run {
                stdout: String::new(),
                stderr: String::new(),
                duration: started.elapsed(),
                error: Some(format!(
                    "cannot read the output of {}: {e}",
                    claude.display()
                )),
            };
        }
    };

    let mut error = None;
    let mut stop = None;
    let mut exited = false;
    // The child's exit, within the deadline.
    loop {
        if cancelled.load(Ordering::SeqCst) {
            stop = Some(Stop::Cancelled);
            break;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                exited = true;
                if !status.success() {
                    error = Some(format!("claude exited with {status}"));
                }
                break;
            }
            Ok(None) if Instant::now() >= deadline => {
                stop = Some(Stop::TimedOut);
                break;
            }
            Ok(None) => std::thread::sleep(POLL),
            Err(e) => {
                error = Some(format!("cannot wait for claude: {e}"));
                break;
            }
        }
    }
    // Its output, within the same deadline: a descendant can hold the pipes
    // open after the child itself has exited.
    while stop.is_none() {
        let slice = (Instant::now() + POLL).min(deadline);
        if stdout.wait_until(slice) && stderr.wait_until(slice) {
            break;
        }
        if cancelled.load(Ordering::SeqCst) {
            stop = Some(Stop::Cancelled);
        } else if Instant::now() >= deadline {
            stop = Some(Stop::TimedOut);
        }
    }
    if let Some(stop) = stop {
        child.stop();
        let grace = Instant::now() + KILL_GRACE;
        stdout.wait_until(grace);
        stderr.wait_until(grace);
        error = Some(match stop {
            Stop::TimedOut => format!("timed out after {timeout:?}"),
            Stop::Cancelled => "cancelled: the evaluator was interrupted".to_string(),
        });
    } else if exited {
        // Reaped by `try_wait` and its output collected: nothing to stop.
        child.disarm();
    }
    // Otherwise (the wait itself failed) the guard's drop stops the child.
    drop(child);
    Run {
        stdout: stdout.take(),
        stderr: stderr.take(),
        duration: started.elapsed(),
        error,
    }
}

/// Why a run was stopped before it finished on its own.
enum Stop {
    TimedOut,
    Cancelled,
}

/// How often the child's exit (and the cancellation flag) is polled.
pub(crate) const POLL: Duration = Duration::from_millis(10);

/// How long a killed run's pipes get to drain before what was read so far is
/// taken without them.
pub(crate) const KILL_GRACE: Duration = Duration::from_millis(200);

/// Owns a spawned child from the moment `spawn` succeeds. Unless
/// [`ChildGuard::disarm`] is called after the child was reaped, dropping it
/// (an early return or a panic unwinding past it) runs [`kill_group`], so a
/// child holding the credential is not left running without a deadline.
struct ChildGuard {
    child: std::process::Child,
    armed: bool,
}

impl ChildGuard {
    fn new(child: std::process::Child) -> Self {
        Self { child, armed: true }
    }

    /// The child's piped stdout and stderr.
    fn pipes(&mut self) -> std::io::Result<(ChildStdout, ChildStderr)> {
        let missing = |name: &str| std::io::Error::other(format!("{name} is not piped"));
        let out = self.child.stdout.take().ok_or_else(|| missing("stdout"))?;
        let err = self.child.stderr.take().ok_or_else(|| missing("stderr"))?;
        Ok((out, err))
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        self.child.try_wait()
    }

    /// Kill the group and reap the child now.
    fn stop(&mut self) {
        if std::mem::replace(&mut self.armed, false) {
            kill_group(&mut self.child);
        }
    }

    /// The child exited and was reaped: dropping the guard does nothing.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Send SIGKILL to the child and, on Unix, to its process group, reap the
/// child, then wait up to [`KILL_GRACE`] for the group to have no members.
/// Off Unix only the child itself would be killed, which is one reason the
/// eval refuses those platforms at its entry ([`crate::UNSUPPORTED_PLATFORM`]).
/// The kill and wait results are ignored: this is a kill/reap attempt and a
/// bounded wait for the group to exit, not a guarantee that every descendant
/// is gone when it returns.
fn kill_group(child: &mut std::process::Child) {
    #[cfg(unix)]
    let group = libc::pid_t::try_from(child.id()).ok();
    #[cfg(unix)]
    if let Some(pid) = group {
        // SAFETY: kill(2) takes plain integers; a negative pid names the
        // process group the child leads (`process_group(0)` at spawn).
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    #[cfg(unix)]
    if let Some(pid) = group {
        let limit = Instant::now() + KILL_GRACE;
        // SAFETY: as above; signal 0 only checks whether the group still has
        // a member. A killed descendant re-parented elsewhere counts until its
        // new parent reaps it, so the wait is bounded.
        while unsafe { libc::kill(-pid, 0) } == 0 && Instant::now() < limit {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// One pipe read on its own thread into a shared buffer, so what was read is
/// available even when the pipe never closes.
struct Collector {
    buffer: Arc<Mutex<Vec<u8>>>,
    done: mpsc::Receiver<()>,
    finished: std::cell::Cell<bool>,
}

impl Collector {
    /// Start reading `pipe` on a thread `spawn` creates; its error is returned.
    fn start(
        mut pipe: impl Read + Send + 'static,
        spawn: SpawnCollector<'_>,
    ) -> std::io::Result<Self> {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let (tx, done) = mpsc::channel();
        let sink = Arc::clone(&buffer);
        spawn(Box::new(move || {
            let mut chunk = [0u8; 8192];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => sink
                        .lock()
                        .expect("pipe buffer lock")
                        .extend_from_slice(&chunk[..n]),
                }
            }
            let _ = tx.send(());
        }))?;
        Ok(Self {
            buffer,
            done,
            finished: std::cell::Cell::new(false),
        })
    }

    /// Whether the pipe reached its end by `deadline`.
    fn wait_until(&self, deadline: Instant) -> bool {
        if self.finished.get() {
            return true;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let ended = !matches!(
            self.done.recv_timeout(left),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        self.finished.set(ended);
        ended
    }

    /// What was read so far.
    fn take(&self) -> String {
        String::from_utf8_lossy(&self.buffer.lock().expect("pipe buffer lock")).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(expires_at: u64) -> Value {
        serde_json::json!({
            "claudeAiOauth": {
                "accessToken": "access",
                "refreshToken": "refresh",
                "refreshTokenExpiresAt": 1,
                "expiresAt": expires_at,
                "scopes": ["user:inference"],
            },
            "mcpOAuth": { "server": { "refresh_token": "x" } },
        })
    }

    fn at(ms: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(ms)
    }

    #[test]
    fn the_login_copy_keeps_access_and_drops_refresh_and_mcp() {
        let copy = access_only_login(&doc(10_000_000), at(0), Duration::from_secs(60)).unwrap();
        let oauth = copy["claudeAiOauth"].as_object().unwrap();
        assert_eq!(oauth["accessToken"], "access");
        assert!(oauth.contains_key("scopes"));
        assert!(!oauth.keys().any(|k| k.to_lowercase().contains("refresh")));
        assert!(copy.get("mcpOAuth").is_none());
    }

    #[test]
    fn a_login_expiring_within_the_margin_is_refused() {
        let err =
            access_only_login(&doc(120_000), at(0), Duration::from_secs(30 * 60)).unwrap_err();
        assert!(err.contains("expires in 2 minute(s)"), "{err}");
    }

    #[test]
    fn a_login_without_an_access_token_is_refused() {
        let mut d = doc(10_000_000);
        d["claudeAiOauth"]["accessToken"] = Value::from("");
        assert!(access_only_login(&d, at(0), Duration::ZERO).is_err());
        assert!(access_only_login(&serde_json::json!({}), at(0), Duration::ZERO).is_err());
    }

    /// Scenario: A freshly copied fake token is private, even if a stale destination was public.
    #[cfg(unix)]
    #[test]
    fn copied_token_is_mode_0600_even_when_replacing_a_file() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(".claude/.credentials.json");
        write_login(tmp.path(), &doc(u64::MAX)).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_login(tmp.path(), &doc(u64::MAX)).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600,
            "copied token retained public permissions"
        );
    }

    #[test]
    fn the_agent_gets_read_only_tools_and_restricted_mode() {
        let args = claude_args("haiku", &prompt("how?", "https://deck.example"));
        let pos = |flag: &str| args.iter().position(|a| a == flag).unwrap();
        assert_eq!(args[pos("--model") + 1], "haiku");
        assert_eq!(args[pos("--tools") + 1], "Read,Glob,Grep");
        assert_eq!(args[pos("--allowedTools") + 1], "Read,Glob,Grep");
        assert!(args.contains(&"--restricted".to_string()));
        assert!(args.contains(&"--strict-mcp-config".to_string()));
        let last = args.last().unwrap();
        assert!(last.ends_with("Question: how?"), "{last}");
        assert!(last.contains("https://deck.example/<path> is the local file ./<path>"));
    }
}
