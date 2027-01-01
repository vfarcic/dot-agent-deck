//! PRD #2662 M2: the agent's home on the host, made ready before the agent
//! starts there.
//!
//! An agent in Substrate starts in a home of its own (`/deck/home` on the
//! actor's durable volume), where nothing has been set up: no deck hooks,
//! and for Claude Code no record of its first-run screens. [`seed`] writes
//! what a deck agent on this machine already has, for Claude Code, Codex,
//! OpenCode, Pi and Antigravity.
//!
//! For OpenCode, the deck's plugins in `~/.config/opencode`
//! ([`crate::opencode_manage`]). For Pi, in `~/.pi/agent`, the deck's
//! extension ([`crate::orchestrator_ext`]) and, in `trust.json`, the folder
//! it starts in trusted ([`seed_pi`]). For Antigravity, in `~/.gemini`, the answers
//! to its first-run screens and the deck's hooks ([`seed_antigravity`]).
//!
//! For Codex, which runs there without the deck's `wrap`, in `~/.codex`:
//!
//! - in `auth.json`, a sign-in holding the placeholder key in its environment
//!   ([`codex_auth`]): interactive Codex reads its key from there, not from
//!   `CODEX_API_KEY`, which only `codex exec` takes (measured with Codex
//!   0.177.1, Qodo 4896924932);
//! - in `config.toml`, what a first start would ask or fetch
//!   ([`codex_config`]);
//! - the deck's hooks in `hooks.json` and Codex's trust in them, by the
//!   installer every Codex pane uses ([`crate::codex_hooks_manage`]).
//!
//! For Claude Code:
//!
//! - the deck's hooks in `~/.claude/settings.json`, naming the host's deck
//!   binary, so the agent's status reaches the daemon;
//! - in `~/.claude.json`: the onboarding done, the working directory
//!   trusted, and the API key in the agent's environment approved (by its
//!   last 20 characters, as Claude Code records it). In Substrate that key is
//!   a placeholder the egress gateway replaces, never the real one.
//!
//! The seed merges into files that are already there and is idempotent, so
//! an actor resumed with its home keeps what the agent wrote since. When the
//! host runs as root, the seed runs with the agent's own rights, in a child
//! given at most [`SEED_LIMIT`]: that is what bounds what it can do in the
//! home. On top of that, each file is read once through a descriptor that is
//! checked to be a regular file and read no further than [`MAX_SEED_READ`]
//! bytes, and written through a fresh temporary file renamed over its name
//! ([`seed_here`]). What the deck's own installers for the other agents
//! read and replace passes that check first, and the installer then reads it
//! again by path.

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::agent_link::frame::StartSpec;
use crate::codex_hooks_manage::{CODEX, TrustOutcome, trust_deck_hooks_for_within};
use crate::event::AgentType;

/// The most the seed reads of a file in the home: Claude Code's are small,
/// and a larger one is refused rather than read.
pub const MAX_SEED_READ: u64 = 1 << 20;

/// How long the seeding child may run before it is killed and the start
/// fails.
pub const SEED_LIMIT: Duration = Duration::from_secs(30);

/// How long Codex may take to list its hooks, which the deck's trust in them
/// is written from. Inside [`SEED_LIMIT`], so the start's error names Codex.
const CODEX_HOOKS_WAIT: Duration = Duration::from_secs(20);

/// The agent type `spec` starts: the one it names, or the one its command
/// runs.
pub fn agent_type(spec: &StartSpec) -> Option<AgentType> {
    spec.agent_type
        .as_deref()
        .and_then(|t| serde_json::from_value(Value::String(t.to_string())).ok())
        .or_else(|| AgentType::from_command(spec.command.as_deref()))
}

/// What Claude Code records for an approved API key: its last 20
/// characters.
pub fn api_key_response_id(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    chars[chars.len().saturating_sub(20)..].iter().collect()
}

/// `cfg` (a `~/.claude.json` document) with the onboarding done, `cwd`
/// trusted and `api_key` approved. Pure.
pub fn claude_json(mut cfg: Value, cwd: &str, api_key: Option<&str>) -> Value {
    if !cfg.is_object() {
        cfg = json!({});
    }
    cfg["hasCompletedOnboarding"] = json!(true);
    if !cfg["projects"].is_object() {
        cfg["projects"] = json!({});
    }
    let project = &mut cfg["projects"][cwd];
    if !project.is_object() {
        *project = json!({});
    }
    project["hasTrustDialogAccepted"] = json!(true);
    project["hasCompletedProjectOnboarding"] = json!(true);
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        let id = api_key_response_id(key);
        if !cfg["customApiKeyResponses"].is_object() {
            cfg["customApiKeyResponses"] = json!({});
        }
        let responses = &mut cfg["customApiKeyResponses"];
        for (field, want) in [("approved", true), ("rejected", false)] {
            if !responses[field].is_array() {
                responses[field] = json!([]);
            }
            let list = responses[field].as_array_mut().expect("an array");
            list.retain(|v| v.as_str() != Some(id.as_str()));
            if want {
                list.push(json!(id));
            }
        }
    }
    cfg
}

/// `~/.codex/auth.json` signing Codex in with `key`, as `codex login
/// --with-api-key` writes it, when the file there (`current`) is absent or
/// holds a placeholder the deck wrote before; `None` leaves the file as it
/// is, a login made in the sandbox included. Only a placeholder is written,
/// never a key. Pure.
pub fn codex_auth(current: Option<&[u8]>, key: &str) -> Option<Value> {
    use crate::substrate::credentials::is_placeholder;
    if !is_placeholder(key) {
        return None;
    }
    let want = json!({ "auth_mode": "apikey", "OPENAI_API_KEY": key });
    match current {
        None => Some(want),
        Some(bytes) => {
            let held: Value = serde_json::from_slice(bytes).ok()?;
            (held != want && held["OPENAI_API_KEY"].as_str().is_some_and(is_placeholder))
                .then_some(want)
        }
    }
}

/// What [`seed`] needs, handed to the seeding child as JSON on its stdin
/// (`dot-agent-deck agent-host-seed`) when the host runs as root.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SeedRequest {
    pub home: std::path::PathBuf,
    pub cwd: String,
    pub exe: std::path::PathBuf,
    /// Claude Code when the request names none.
    #[serde(default = "claude_code")]
    pub agent: AgentType,
    /// The model key the agent starts with (`ANTHROPIC_API_KEY`, Codex's
    /// `CODEX_API_KEY` or Antigravity's `GEMINI_API_KEY`): in Substrate a placeholder the egress gateway
    /// replaces.
    pub api_key: Option<String>,
    /// The agent's program when the start's command itself runs it
    /// ([`program_file`]), which then has to be there; `None` when only the
    /// start's type names the agent.
    #[serde(default)]
    pub program: Option<std::path::PathBuf>,
}

fn claude_code() -> AgentType {
    AgentType::ClaudeCode
}

/// `~/.codex/config.toml` (`current`, empty when it is not there) with what a
/// first start in `cwd` needs, or `None` when nothing is missing: the folder
/// trusted, since a person approved the repository in it; no update check and
/// no plugins, apps or analytics, whose hosts a sandbox does not reach; and no
/// background server, which would run the deck's hooks outside the pane's
/// processes (locally [`crate::wrap`]'s arguments stop it). A value that is
/// there stays. Pure.
pub fn codex_config(current: &str, cwd: &str) -> Result<Option<String>, String> {
    use toml_edit::{DocumentMut, Item, Table, value};
    let mut doc = current
        .parse::<DocumentMut>()
        .map_err(|e| format!("is not valid TOML: {e}"))?;
    let mut set = |tables: &[&str], key: &str, to: Item| -> Result<bool, String> {
        let mut table: &mut dyn toml_edit::TableLike = doc.as_table_mut();
        for (depth, name) in tables.iter().enumerate() {
            let mut new = Table::new();
            new.set_implicit(depth + 1 < tables.len());
            table = table
                .entry(name)
                .or_insert(Item::Table(new))
                .as_table_like_mut()
                .ok_or_else(|| format!("`{}` is not a table", tables[..=depth].join(".")))?;
        }
        if table.contains_key(key) {
            return Ok(false);
        }
        table.insert(key, to);
        Ok(true)
    };
    let mut changed = set(&[], "check_for_update_on_startup", value(false))?;
    changed |= set(&["analytics"], "enabled", value(false))?;
    for feature in ["plugins", "apps", "daemon_auto_start", "daemon_updates"] {
        changed |= set(&["features"], feature, value(false))?;
    }
    changed |= set(&["projects", cwd], "trust_level", value("trusted"))?;
    Ok(changed.then(|| doc.to_string()))
}

/// What the agent `spec` starts is told in its environment, for it to fetch
/// nothing as it starts: no update, and no model list or tools, whose hosts a
/// sandbox does not reach.
pub fn switches(spec: &StartSpec) -> &'static [(&'static str, &'static str)] {
    match agent_type(spec) {
        Some(AgentType::OpenCode) => &[
            ("OPENCODE_DISABLE_AUTOUPDATE", "1"),
            ("OPENCODE_DISABLE_MODELS_FETCH", "1"),
        ],
        Some(AgentType::Pi) => &[("PI_OFFLINE", "1")],
        Some(AgentType::Antigravity) => &[("AGY_CLI_DISABLE_AUTO_UPDATE", "true")],
        _ => &[],
    }
}

/// Make `home` ready for the agent `spec` starts in `cwd`.
///
/// The home belongs to the agent, which may have planted anything in it
/// since its last start. When the host runs as root with an agent `uid`, the
/// seed runs with the agent's rights, in a child that `setpriv` drops to that
/// uid ([`seed_as`]), within [`SEED_LIMIT`]; otherwise it runs here, as the
/// host's own user. Either way [`seed_here`] refuses a symlink at the home,
/// at the folders it writes in and at each file it reads, reads each file
/// through [`read_regular`], and writes through [`replace_file`] or the
/// deck's own installer for the agent. The directories above those names are
/// resolved by path, and an installer reads its files again by path, so these
/// checks narrow what a planted path can do; the agent's rights are what
/// bound it.
pub fn seed(
    home: &Path,
    cwd: &str,
    exe: &Path,
    uid: Option<u32>,
    spec: &StartSpec,
) -> Result<(), String> {
    let env = |name: &str| {
        let found = spec.env.iter().rev().find(|(k, _)| k == name);
        found.map(|(_, v)| v.clone())
    };
    let (agent, api_key) = match agent_type(spec) {
        Some(agent @ AgentType::ClaudeCode) => (agent, env("ANTHROPIC_API_KEY")),
        Some(agent @ AgentType::Codex) => (agent, env("CODEX_API_KEY")),
        Some(agent @ AgentType::Antigravity) => (agent, env("GEMINI_API_KEY")),
        Some(agent @ (AgentType::OpenCode | AgentType::Pi)) => (agent, None),
        _ => return Ok(()),
    };
    let request = SeedRequest {
        home: home.to_path_buf(),
        cwd: cwd.to_string(),
        exe: exe.to_path_buf(),
        program: spec
            .command
            .as_deref()
            .filter(|command| AgentType::from_command(Some(command)).as_ref() == Some(&agent))
            .and_then(crate::event::command_program)
            .map(|word| program_file(&word, home, cwd)),
        agent,
        api_key,
    };
    // SAFETY: `geteuid(2)` has no preconditions.
    match uid {
        Some(uid) if unsafe { libc::geteuid() } == 0 => seed_as(uid, &request),
        _ => seed_here(&request),
    }
}

/// The file the shell of a start in `cwd` runs for `word`, or a bare name to
/// find on the PATH: also for a word it would expand first, except `~/`.
fn program_file(word: &str, home: &Path, cwd: &str) -> std::path::PathBuf {
    if let Some(rest) = word.strip_prefix("~/") {
        return home.join(rest);
    }
    if word.contains(['$', '`']) {
        return word.rsplit('/').next().unwrap_or(word).into();
    }
    match word.contains('/') {
        true => Path::new(cwd).join(word),
        false => word.into(),
    }
}

/// Run [`seed_here`] in `dot-agent-deck agent-host-seed`, dropped to `uid`
/// (and its gid and groups) by `setpriv`, with `request` on its stdin.
fn seed_as(uid: u32, request: &SeedRequest) -> Result<(), String> {
    let exe = std::env::current_exe().unwrap_or_else(|_| request.exe.clone());
    let path = std::env::var("PATH").unwrap_or_else(|_| super::agent::SYSTEM_PATH.to_string());
    let mut command = std::process::Command::new(super::agent::host_program("setpriv", &path)?);
    command
        .arg(format!("--reuid={uid}"))
        .arg(format!("--regid={uid}"))
        .arg("--init-groups")
        .arg("--")
        .arg(&exe)
        .arg("agent-host-seed");
    run_seed_child(command, request, SEED_LIMIT)
        .map_err(|e| format!("seeding the home as uid {uid}: {e}"))
}

/// How long the seed's stderr is still read after its child exited: a
/// process the child left behind holding the pipe does not hold the seed.
const STDERR_AFTER_EXIT: Duration = Duration::from_secs(1);

/// The most of the seeding child's stderr kept for its error.
const STDERR_KEPT: usize = 64 << 10;

/// Run `command` with `request` as JSON on its stdin. Its pipes are served
/// on this thread, by `poll(2)` on descriptors it owns, until `limit`
/// passes, then closed; past `limit` the seed fails. However it ends, the
/// child's original process group is sent `SIGKILL` before the child is
/// reaped, so what it started stops unless it moved to another process
/// group; the `wait` that reaps it is synchronous, not bounded by `limit`.
/// Its stderr (the first 64 KiB, read for at most [`STDERR_AFTER_EXIT`]
/// after it exits) is the error when it fails, and a child that exits
/// without reading its stdin is still waited for.
pub(crate) fn run_seed_child(
    mut command: std::process::Command,
    request: &SeedRequest,
    limit: Duration,
) -> Result<(), String> {
    use std::os::fd::{AsRawFd as _, OwnedFd};
    use std::os::unix::process::CommandExt as _;
    let body = serde_json::to_vec(request).map_err(|e| e.to_string())?;
    let mut child = command
        .env("HOME", &request.home)
        .current_dir("/")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("cannot start the seed: {e}"))?;
    let deadline = std::time::Instant::now() + limit;
    // A pipe that cannot be made non-blocking fails the seed (it is then
    // killed and reaped below) rather than block this thread.
    let mut setup: Option<String> = None;
    let mut nonblocking = |fd: OwnedFd| {
        // SAFETY: `fcntl(2)` on a descriptor `fd` owns.
        let set = unsafe {
            let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
            flags >= 0 && libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) >= 0
        };
        if set {
            Some(fd)
        } else {
            let e = std::io::Error::last_os_error();
            setup.get_or_insert_with(|| format!("cannot make the seed's pipe non-blocking: {e}"));
            None
        }
    };
    let mut stdin = child
        .stdin
        .take()
        .map(OwnedFd::from)
        .and_then(&mut nonblocking);
    let mut stderr = child
        .stderr
        .take()
        .map(OwnedFd::from)
        .and_then(&mut nonblocking);
    // A pipe not ready yet, or a call a signal interrupted, is tried again
    // on the next turn; any other error closes the pipe.
    let retry = |kind: std::io::ErrorKind| {
        matches!(
            kind,
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
        )
    };
    let mut written = 0;
    let mut text = Vec::new();
    // When the child exited, how long its stderr is still read.
    let mut drain_by: Option<std::time::Instant> = None;
    let finished: Result<(), String> = loop {
        if let Some(e) = setup.take() {
            break Err(e);
        }
        if drain_by.is_none() {
            match crate::hooks_manage::probe_leader_exited(&mut child) {
                Ok(true) => {
                    drain_by = Some(deadline.min(std::time::Instant::now() + STDERR_AFTER_EXIT));
                    // A child that exited reads nothing more.
                    stdin = None;
                }
                Ok(false) => {}
                Err(e) => break Err(format!("the seed could not be waited for: {e}")),
            }
        }
        let now = std::time::Instant::now();
        if drain_by.is_some() && stderr.is_none() {
            break Ok(());
        }
        if drain_by.is_some_and(|by| now >= by) {
            // Exited, but something it left holds stderr: what was read
            // is what is kept.
            break Ok(());
        }
        if now >= deadline {
            break Err(format!(
                "the seed did not finish within {}s",
                limit.as_secs_f32()
            ));
        }
        let mut fds = Vec::with_capacity(2);
        if let Some(fd) = &stdin {
            fds.push(libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLOUT,
                revents: 0,
            });
        }
        if let Some(fd) = &stderr {
            fds.push(libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        }
        // Short, so the child's exit is noticed without a pipe event.
        let wait = deadline
            .saturating_duration_since(now)
            .min(Duration::from_millis(10));
        let timeout = libc::c_int::try_from(wait.as_millis().max(1)).unwrap_or(10);
        if !fds.is_empty() {
            // SAFETY: `fds` is a valid array of `fds.len()` `pollfd`s on
            // descriptors this function owns for the call's duration.
            unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        } else {
            std::thread::sleep(wait);
        }
        if let Some(fd) = &stdin {
            let rest = &body[written..];
            // SAFETY: `write(2)` of `rest`, a live slice, to a descriptor
            // `stdin` owns; non-blocking, so it never waits.
            let n = unsafe { libc::write(fd.as_raw_fd(), rest.as_ptr().cast(), rest.len()) };
            if n >= 0 {
                written += n as usize;
                if written == body.len() {
                    // Closed, so the child reads the end of its request.
                    stdin = None;
                }
            } else if !retry(std::io::Error::last_os_error().kind()) {
                // A child that exited first breaks the pipe: its exit and
                // its stderr say why.
                stdin = None;
            }
        }
        if let Some(fd) = &stderr {
            let mut chunk = [0u8; 4096];
            // SAFETY: `read(2)` into `chunk`, from a descriptor `stderr`
            // owns; non-blocking, so it never waits.
            let n = unsafe { libc::read(fd.as_raw_fd(), chunk.as_mut_ptr().cast(), chunk.len()) };
            if n > 0 {
                text.extend_from_slice(&chunk[..n as usize]);
                if text.len() >= STDERR_KEPT {
                    text.truncate(STDERR_KEPT);
                    // Enough to say why: no more is read.
                    stderr = None;
                }
            } else if n == 0 || !retry(std::io::Error::last_os_error().kind()) {
                stderr = None;
            }
        }
    };
    drop((stdin, stderr));
    // SAFETY: `killpg(2)` on the child's own process group, which
    // `process_group(0)` made it the leader of. The child is not reaped yet
    // (it was only observed, with `WNOWAIT`), so that id is still its group's.
    unsafe { libc::killpg(child.id() as i32, libc::SIGKILL) };
    let status = child.wait();
    finished?;
    let status = status.map_err(|e| format!("the seed could not be waited for: {e}"))?;
    if status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&text);
    let why = why.trim();
    Err(if why.is_empty() {
        format!("the seed exited with {status}")
    } else {
        why.chars().take(500).collect()
    })
}

/// `dot-agent-deck agent-host-seed`: read a [`SeedRequest`] from stdin and
/// [`seed_here`] it, as whatever user runs it.
pub fn seed_from_stdin() -> Result<(), String> {
    use std::io::Read as _;
    let mut body = Vec::new();
    std::io::stdin()
        .take(1 << 20)
        .read_to_end(&mut body)
        .map_err(|e| format!("reading the request: {e}"))?;
    let request: SeedRequest =
        serde_json::from_slice(&body).map_err(|e| format!("not a seed request: {e}"))?;
    seed_here(&request)
}

fn regular_and_small(path: &Path, meta: &std::fs::Metadata) -> Result<(), String> {
    if meta.file_type().is_symlink() {
        return Err(format!(
            "{} is a symlink; the deck does not write through it",
            path.display()
        ));
    }
    if !meta.is_file() {
        return Err(format!(
            "{} is not a regular file; the deck does not read it",
            path.display()
        ));
    }
    if meta.len() > MAX_SEED_READ {
        return Err(format!(
            "{} is larger than {} bytes; the deck does not read it",
            path.display(),
            MAX_SEED_READ
        ));
    }
    Ok(())
}

/// `path`'s bytes, `None` when it is not there. Opened without following a
/// symlink or waiting on a FIFO, and read only when it is a regular file of
/// at most [`MAX_SEED_READ`] bytes.
fn read_regular(path: &Path) -> Result<Option<Vec<u8>>, String> {
    read_regular_then(path, || {})
}

/// [`read_regular`], running `after_check` between the descriptor's check
/// and its read: where a test changes the file under the reader.
fn read_regular_then(path: &Path, after_check: impl FnOnce()) -> Result<Option<Vec<u8>>, String> {
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
            return Err(format!(
                "{} is a symlink; the deck does not write through it",
                path.display()
            ));
        }
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let meta = file
        .metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    regular_and_small(path, &meta)?;
    after_check();
    let mut bytes = Vec::new();
    file.take(MAX_SEED_READ + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > MAX_SEED_READ {
        return Err(format!(
            "{} is larger than {} bytes; the deck does not read it",
            path.display(),
            MAX_SEED_READ
        ));
    }
    Ok(Some(bytes))
}

/// Refuse `path` when it is a symlink, so the seed does not write through a
/// link at that name. Only the last component is checked: the parents of
/// `path` are resolved by path, as the user running the seed resolves them.
fn refuse_symlink(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "{} is a symlink; the deck does not write through it",
            path.display()
        )),
        _ => Ok(()),
    }
}

/// Replace `path` with `bytes`: written to a fresh temporary file beside it
/// and renamed over it, so neither a link at `path` nor one at the temporary
/// name is written through.
fn replace_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".dad-seed");
    let tmp = std::path::PathBuf::from(tmp);
    // Whatever is there (a file, a planted symlink) goes; `create_new` then
    // refuses anything that appears in its place.
    match std::fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", tmp.display())),
    }
    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        file.write_all(bytes)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
    }
    // `rename(2)` replaces the name itself, never what a link names.
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// `home`'s folder `path`, each part of it made when it is not there and
/// refused when it is a symlink.
fn own_dir(home: &Path, path: &str) -> Result<std::path::PathBuf, String> {
    let mut dir = home.to_path_buf();
    for name in path.split('/') {
        dir.push(name);
        refuse_symlink(&dir)?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        refuse_symlink(&dir)?;
    }
    Ok(dir)
}

/// Write what `request`'s agent needs, as the user running this. Each file is
/// read through [`read_regular`] before anything is written, and what the seed
/// writes itself goes through [`replace_file`].
pub fn seed_here(request: &SeedRequest) -> Result<(), String> {
    refuse_symlink(&request.home)?;
    match request.agent {
        AgentType::ClaudeCode => seed_claude(request),
        AgentType::Codex => seed_codex(request, |dir, cwd, exe| {
            let codex = request.program.as_deref().unwrap_or(Path::new(CODEX));
            trust_deck_hooks_for_within(codex, dir, cwd, &[exe.to_string()], CODEX_HOOKS_WAIT)
        }),
        AgentType::OpenCode => seed_opencode(request),
        AgentType::Pi => seed_pi(request),
        AgentType::Antigravity => seed_antigravity(request),
        _ => Ok(()),
    }
}

/// OpenCode's plugins ([`self`]).
fn seed_opencode(request: &SeedRequest) -> Result<(), String> {
    let root = own_dir(&request.home, ".config/opencode")?;
    for name in ["plugin", "plugins/dot-agent-deck-tui"] {
        own_dir(&root, name)?;
    }
    for file in crate::opencode_manage::sandbox_files(&root) {
        read_regular(&file)?;
    }
    crate::opencode_manage::install_in_sandbox(&root, &request.exe.to_string_lossy())
        .map_err(|e| format!("installing the deck's plugins for OpenCode: {e}"))
}

/// Have `edit` change the JSON object in the file at `path`, `{}` when it is
/// not there, and write it when that changed it.
fn edit_json(
    path: &Path,
    edit: impl FnOnce(&mut serde_json::Map<String, Value>),
) -> Result<(), String> {
    let held: Value = match read_regular(path)? {
        Some(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| format!("{}: is not valid JSON: {e}", path.display()))?,
        None => json!({}),
    };
    let mut new = held.clone();
    edit(
        new.as_object_mut()
            .ok_or_else(|| format!("{}: is not a JSON object", path.display()))?,
    );
    if new == held {
        return Ok(());
    }
    replace_file(
        path,
        &serde_json::to_vec_pretty(&new).map_err(|e| e.to_string())?,
    )
}

/// Antigravity's hooks and the answers to its first-run screens ([`self`]):
/// its welcome done, the project trusted, since a person approved it, and
/// its sign-in with `GEMINI_API_KEY`, which it needs told: it asks for a login
/// with the variable alone, and does not start with that setting and no key.
fn seed_antigravity(request: &SeedRequest) -> Result<(), String> {
    let cli = own_dir(&request.home, ".gemini/antigravity-cli")?;
    let config = own_dir(&request.home, ".gemini/config")?;
    read_regular(&config.join("hooks.json"))?;
    edit_json(
        &own_dir(&cli, "cache")?.join("onboarding.json"),
        |welcome| {
            for done in ["onboardingComplete", "consumerOnboardingComplete"] {
                welcome.insert(done.into(), json!(true));
            }
        },
    )?;
    let mut folders = vec![json!(request.cwd)];
    folders.extend(std::fs::canonicalize(&request.cwd).map(|dir| json!(dir)));
    edit_json(&cli.join("settings.json"), |settings| {
        let trusted = settings
            .entry("trustedWorkspaces")
            .or_insert_with(|| json!([]));
        if let Value::Array(trusted) = trusted {
            for folder in folders {
                if !trusted.contains(&folder) {
                    trusted.push(folder);
                }
            }
        }
        if request.api_key.is_some() {
            settings
                .entry("modelProvider")
                .or_insert_with(|| json!("gemini"));
        }
    })?;
    crate::antigravity_hooks_manage::install_to(&config, &request.exe.to_string_lossy())
        .map_err(|e| format!("installing the deck's hooks for Antigravity: {e}"))
}

/// Pi's extension, and the folder it starts in trusted in Pi's own record of
/// them ([`self`]): a person approved the repository, whose `.pi` settings and
/// extensions Pi would ask about. Pi asks the nearest folder with an answer,
/// so one that is there for this folder or one above it stays, and none is
/// recorded in a home whose settings say never to trust a project: that would
/// go before them. Pi loads the deck's extension either way, as the home's
/// own, and reads settings it cannot parse as none.
fn seed_pi(request: &SeedRequest) -> Result<(), String> {
    use crate::orchestrator_ext::{EXTENSION_FILES, materialize};
    let dir = own_dir(&request.home, ".pi/agent")?;
    let extension = own_dir(&dir, "extensions/dot-agent-deck")?;
    for (name, _) in EXTENSION_FILES {
        read_regular(&extension.join(name))?;
    }
    let cwd = std::fs::canonicalize(&request.cwd).unwrap_or_else(|_| request.cwd.clone().into());
    let settings = read_regular(&dir.join("settings.json"))?.unwrap_or_default();
    let settings = settings.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&settings);
    let never = serde_json::from_slice::<Value>(settings)
        .is_ok_and(|settings| settings["defaultProjectTrust"] == "never");
    edit_json(&dir.join("trust.json"), |trust| {
        let answered = |folder: &Path| {
            let answer = trust.get(folder.to_string_lossy().as_ref());
            answer.is_some_and(Value::is_boolean)
        };
        if !never && !cwd.ancestors().any(answered) {
            trust.insert(cwd.to_string_lossy().into_owned(), json!(true));
        }
    })?;
    materialize(&extension)
        .map(drop)
        .map_err(|e| format!("installing the deck's extension for Pi: {e}"))
}

/// Codex's sign-in, settings, hooks and the trust in them ([`self`]). `trust`
/// asks Codex itself, which runs its program: the start fails when it cannot
/// say it trusts them, because without its hooks Codex would sit there and
/// never take a task.
fn seed_codex(
    request: &SeedRequest,
    trust: impl FnOnce(&Path, &Path, &str) -> std::io::Result<TrustOutcome>,
) -> Result<(), String> {
    let dir = own_dir(&request.home, ".codex")?;
    let [auth, config, hooks] = ["auth.json", "config.toml", "hooks.json"].map(|f| dir.join(f));
    // The installer reads and replaces these two by path: checked here first.
    read_regular(&hooks)?;
    let settings = read_regular(&config)?.unwrap_or_default();
    if let Some(key) = &request.api_key
        && let Some(auth_json) = codex_auth(read_regular(&auth)?.as_deref(), key)
    {
        let bytes = serde_json::to_vec_pretty(&auth_json).map_err(|e| e.to_string())?;
        replace_file(&auth, &bytes)?;
    }
    let wrong = |e: String| format!("{}: {e}", config.display());
    let settings = String::from_utf8(settings).map_err(|e| wrong(e.to_string()))?;
    if let Some(settings) = codex_config(&settings, &request.cwd).map_err(wrong)? {
        replace_file(&config, settings.as_bytes())?;
    }
    let exe = request.exe.to_string_lossy();
    crate::codex_hooks_manage::install_to(&dir, &exe)
        .map_err(|e| format!("installing the deck's hooks for Codex: {e}"))?;
    match trust(&dir, Path::new(&request.cwd), &exe) {
        Ok(outcome) if outcome.reports_prompts() => Ok(()),
        Ok(outcome) if outcome.trusted() > 0 => Err(
            "the deck's UserPromptSubmit hook is turned off in Codex's config.toml, so Codex \
             would take no task from the deck. Turn it on there again"
                .into(),
        ),
        Ok(_) => Err(
            "Codex did not list the deck's hooks, so it would report nothing and take no task \
             from the deck. Are hooks turned off in its config.toml?"
                .into(),
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => match &request.program {
            None => Ok(()),
            Some(file) if file.is_absolute() => {
                Err(format!("there is no {} in the sandbox", file.display()))
            }
            Some(_) => Err("there is no codex on the PATH of the sandbox's image".into()),
        },
        Err(e) => Err(format!("asking Codex to trust the deck's hooks: {e}")),
    }
}

/// Claude Code's hooks and the answers to its first-run screens ([`self`]).
fn seed_claude(request: &SeedRequest) -> Result<(), String> {
    let home = request.home.as_path();
    let settings = own_dir(home, ".claude")?.join("settings.json");
    let current = read_regular(&settings)?;
    if let Some(bytes) =
        crate::hooks_manage::install_into(current.as_deref(), &request.exe.to_string_lossy())
            .map_err(|e| format!("{}: {e}", settings.display()))?
    {
        replace_file(&settings, &bytes)?;
    }

    let path = home.join(".claude.json");
    let current = match read_regular(&path)? {
        Some(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({})),
        None => json!({}),
    };
    let seeded = claude_json(current.clone(), &request.cwd, request.api_key.as_deref());
    if seeded != current {
        let bytes = serde_json::to_vec_pretty(&seeded).map_err(|e| e.to_string())?;
        replace_file(&path, &bytes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    fn spec(agent_type: Option<&str>, command: Option<&str>) -> StartSpec {
        StartSpec {
            generation: 1,
            agent_type: agent_type.map(str::to_string),
            command: command.map(str::to_string),
            shell: None,
            cwd: None,
            env: Vec::new(),
            rows: 24,
            cols: 80,
            role: None,
            allow: Vec::new(),
            allow_revision: 0,
            checkout: None,
        }
    }

    #[test]
    fn the_agent_type_comes_from_the_start_or_its_command() {
        assert_eq!(
            agent_type(&spec(Some("claude_code"), None)),
            Some(AgentType::ClaudeCode)
        );
        assert_eq!(
            agent_type(&spec(None, Some("claude --model haiku"))),
            Some(AgentType::ClaudeCode)
        );
        assert_eq!(agent_type(&spec(None, Some("sh -c 'cat'"))), None);
    }

    #[test]
    fn claude_json_trusts_the_directory_and_approves_the_key_once() {
        let key = "sk-ant-dad-placeholder-0123456789abcdef0123";
        let first = claude_json(json!({"keep": 1}), "/deck/work", Some(key));
        let again = claude_json(first.clone(), "/deck/work", Some(key));
        assert_eq!(first, again, "seeding is idempotent");
        assert_eq!(first["keep"], 1, "what was there stays");
        assert_eq!(first["hasCompletedOnboarding"], true);
        assert_eq!(
            first["projects"]["/deck/work"]["hasTrustDialogAccepted"],
            true
        );
        assert_eq!(
            first["customApiKeyResponses"]["approved"],
            json!([api_key_response_id(key)])
        );
        assert_eq!(api_key_response_id(key).chars().count(), 20);
        let rejected = json!({"customApiKeyResponses": {"rejected": [api_key_response_id(key)]}});
        let approved = claude_json(rejected, "/w", Some(key));
        assert_eq!(approved["customApiKeyResponses"]["rejected"], json!([]));
    }

    fn claude_spec() -> StartSpec {
        spec(Some("claude_code"), None)
    }

    /// A symlink the agent planted in its home, at any path the seed
    /// touches, is refused, and the file it points at is left as it was:
    /// the seed never writes through a link.
    #[test]
    fn a_planted_symlink_is_refused_and_its_target_left_alone() {
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("victim");
        std::fs::write(&target, "untouched").unwrap();
        let exe = Path::new("/usr/local/bin/dot-agent-deck");
        let seed_with = |plant: &dyn Fn(&Path)| {
            let home = tempfile::tempdir().unwrap();
            plant(home.path());
            let result = seed(home.path(), "/deck/work", exe, None, &claude_spec());
            (home, result)
        };
        let link = |from: &Path, to: &Path| std::os::unix::fs::symlink(to, from).unwrap();

        // `~/.claude.json` and `~/.claude/settings.json` as links.
        let (_home, result) = seed_with(&|home| link(&home.join(".claude.json"), &target));
        assert!(result.unwrap_err().contains("symlink"));
        let (_home, result) = seed_with(&|home| {
            std::fs::create_dir(home.join(".claude")).unwrap();
            link(&home.join(".claude/settings.json"), &target);
        });
        assert!(result.unwrap_err().contains("symlink"));
        // `~/.claude` as a link to another directory.
        let (_home, result) = seed_with(&|home| link(&home.join(".claude"), outside.path()));
        assert!(result.unwrap_err().contains("symlink"));
        assert!(!outside.path().join("settings.json").exists());
        // The temporary file as a link: it is replaced, never written through.
        let (home, result) = seed_with(&|home| link(&home.join(".claude.json.dad-seed"), &target));
        result.unwrap();
        let seeded: Value =
            serde_json::from_slice(&std::fs::read(home.path().join(".claude.json")).unwrap())
                .unwrap();
        assert_eq!(seeded["hasCompletedOnboarding"], true);
        assert!(
            !std::fs::symlink_metadata(home.path().join(".claude.json"))
                .unwrap()
                .file_type()
                .is_symlink()
        );

        assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched");
    }

    /// A Claude Code start seeds the hooks and `~/.claude.json`, and a seed
    /// request round-trips through JSON (the seeding child itself runs in
    /// `run_seed_child`'s tests and `tests/agent_host_seed.rs`).
    #[test]
    fn a_claude_start_seeds_the_home() {
        let home = tempfile::tempdir().unwrap();
        let mut start = claude_spec();
        start.env = vec![(
            "ANTHROPIC_API_KEY".into(),
            "sk-ant-dad-placeholder-0123456789abcdef0123".into(),
        )];
        seed(
            home.path(),
            "/deck/work",
            Path::new("/usr/local/bin/dot-agent-deck"),
            None,
            &start,
        )
        .unwrap();
        let settings = std::fs::read_to_string(home.path().join(".claude/settings.json")).unwrap();
        assert!(
            settings.contains("/usr/local/bin/dot-agent-deck"),
            "{settings}"
        );
        let request = SeedRequest {
            home: home.path().to_path_buf(),
            cwd: "/w".into(),
            exe: "/x".into(),
            agent: AgentType::ClaudeCode,
            api_key: None,
            program: None,
        };
        let back: SeedRequest =
            serde_json::from_slice(&serde_json::to_vec(&request).unwrap()).unwrap();
        assert_eq!(back.cwd, "/w");
        assert_eq!(back.home, request.home);
    }

    /// A FIFO, a directory or an oversized file planted where the seed
    /// reads is refused at once: the seed never waits on a writer or reads
    /// without a bound.
    #[test]
    fn a_planted_fifo_or_oversized_file_is_refused_promptly() {
        let exe = Path::new("/usr/local/bin/dot-agent-deck");
        let fifo = |path: &Path| {
            let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
            // SAFETY: `mkfifo(3)` on a NUL-terminated path.
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        };
        let seed_after = |plant: &dyn Fn(&Path)| {
            let home = tempfile::tempdir().unwrap();
            plant(home.path());
            let started = std::time::Instant::now();
            let result = seed(home.path(), "/deck/work", exe, None, &claude_spec());
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "{:?}",
                started.elapsed()
            );
            result
        };
        let err = seed_after(&|home| fifo(&home.join(".claude.json"))).unwrap_err();
        assert!(err.contains("not a regular file"), "{err}");
        let err = seed_after(&|home| {
            std::fs::create_dir(home.join(".claude")).unwrap();
            fifo(&home.join(".claude/settings.json"));
        })
        .unwrap_err();
        assert!(err.contains("not a regular file"), "{err}");
        let err = seed_after(&|home| std::fs::create_dir(home.join(".claude.json")).unwrap())
            .unwrap_err();
        assert!(err.contains("not a regular file"), "{err}");
        let err = seed_after(&|home| {
            let big = std::fs::File::create(home.join(".claude.json")).unwrap();
            big.set_len(MAX_SEED_READ + 1).unwrap();
        })
        .unwrap_err();
        assert!(err.contains("larger than"), "{err}");
    }

    /// What the seed reads is what it checked: a file that grows past
    /// [`MAX_SEED_READ`] after its check is refused, not read whole, and one
    /// swapped for a FIFO after its check is still read from the file that
    /// was checked, without waiting. The settings file is read this way too,
    /// so a planted large one is refused.
    #[test]
    fn a_file_changed_after_its_check_is_read_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{}").unwrap();
        let err = read_regular_then(&path, || {
            let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_len(4 * MAX_SEED_READ).unwrap();
        })
        .unwrap_err();
        assert!(err.contains("larger than"), "{err}");

        std::fs::write(&path, "{\"checked\":1}").unwrap();
        let started = std::time::Instant::now();
        let read = read_regular_then(&path, || {
            let fifo = dir.path().join("fifo");
            let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
            // SAFETY: `mkfifo(3)` on a NUL-terminated path.
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
            std::fs::rename(&fifo, &path).unwrap();
        })
        .unwrap();
        assert_eq!(read.as_deref(), Some(&b"{\"checked\":1}"[..]));
        assert!(started.elapsed() < Duration::from_secs(5));

        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join(".claude")).unwrap();
        let big = std::fs::File::create(home.path().join(".claude/settings.json")).unwrap();
        big.set_len(MAX_SEED_READ + 1).unwrap();
        let err = seed(
            home.path(),
            "/deck/work",
            Path::new("/usr/local/bin/dot-agent-deck"),
            None,
            &claude_spec(),
        )
        .unwrap_err();
        assert!(err.contains("larger than"), "{err}");
    }

    fn request(home: &Path) -> SeedRequest {
        SeedRequest {
            home: home.to_path_buf(),
            cwd: "/w".into(),
            exe: "/x".into(),
            agent: AgentType::ClaudeCode,
            api_key: None,
            program: None,
        }
    }

    fn sh(script: &str) -> std::process::Command {
        let mut command = std::process::Command::new("/bin/sh");
        command.arg("-c").arg(script);
        command
    }

    /// The seeding child gets the request on its stdin and `HOME`; one
    /// that does not finish in time is killed and the seed fails; one that
    /// exits without reading its request is still reaped, its stderr kept.
    #[test]
    fn the_seeding_child_is_fed_bounded_and_reaped() {
        let home = tempfile::tempdir().unwrap();
        run_seed_child(
            sh(r#"cat > "$HOME/request.json""#),
            &request(home.path()),
            Duration::from_secs(20),
        )
        .unwrap();
        let got: SeedRequest =
            serde_json::from_slice(&std::fs::read(home.path().join("request.json")).unwrap())
                .unwrap();
        assert_eq!(got.home, home.path());

        let started = std::time::Instant::now();
        let err = run_seed_child(
            sh("sleep 30"),
            &request(home.path()),
            Duration::from_millis(300),
        )
        .unwrap_err();
        assert!(err.contains("did not finish"), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );

        let err = run_seed_child(
            sh("exec 0<&-; echo refused-by-the-child >&2; exit 3"),
            &request(home.path()),
            Duration::from_secs(20),
        )
        .unwrap_err();
        assert!(err.contains("refused-by-the-child"), "{err}");
    }

    /// A child that exits while a process it started keeps its stderr
    /// open: the whole call returns soon after the child exits, its error
    /// kept, and the process it left is killed with its group.
    #[test]
    fn a_child_whose_helper_keeps_stderr_open_is_bounded() {
        let home = tempfile::tempdir().unwrap();
        let pid_file = home.path().join("helper.pid");
        let started = std::time::Instant::now();
        let err = run_seed_child(
            sh(&format!(
                "sleep 60 & echo $! > '{}'; echo failed-in-the-child >&2; exit 4",
                pid_file.display()
            )),
            &request(home.path()),
            Duration::from_secs(20),
        )
        .unwrap_err();
        assert!(err.contains("failed-in-the-child"), "{err}");
        assert!(
            started.elapsed() < STDERR_AFTER_EXIT + Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        let helper: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        // SAFETY: `kill(2)` with signal 0 only checks the pid.
        while unsafe { libc::kill(helper, 0) } == 0 {
            let stat = std::fs::read_to_string(format!("/proc/{helper}/stat")).unwrap_or_default();
            if stat.split_whitespace().nth(2) == Some("Z") {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "the helper is killed");
            std::thread::sleep(Duration::from_millis(20));
        }

        // The same, exiting successfully: it succeeds as promptly.
        let started = std::time::Instant::now();
        run_seed_child(
            sh("sleep 60 & exit 0"),
            &request(home.path()),
            Duration::from_secs(20),
        )
        .unwrap();
        assert!(
            started.elapsed() < STDERR_AFTER_EXIT + Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_command_that_is_no_agent_gets_nothing() {
        let home = tempfile::tempdir().unwrap();
        seed(
            home.path(),
            "/deck/work",
            Path::new("/usr/local/bin/dot-agent-deck"),
            None,
            &spec(None, Some("sh")),
        )
        .unwrap();
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
    }

    fn codex_request(home: &Path, key: Option<&str>) -> SeedRequest {
        SeedRequest {
            home: home.to_path_buf(),
            cwd: "/deck/work/repo".into(),
            exe: "/usr/local/bin/dot-agent-deck".into(),
            agent: AgentType::Codex,
            api_key: key.map(str::to_string),
            program: Some("codex".into()),
        }
    }

    /// Codex saying it trusts the deck's hooks.
    fn trusts(_: &Path, _: &Path, _: &str) -> std::io::Result<TrustOutcome> {
        Ok(TrustOutcome::Trusted {
            count: 1,
            reports_prompts: true,
            turned_off: Vec::new(),
        })
    }

    /// Scenario: Codex is started in a fresh sandbox with the deck's placeholder in `CODEX_API_KEY`, which interactive Codex does not sign in from (Qodo 4896924932). Its home gets a `~/.codex/auth.json` that signs it in with that placeholder; a restart with a new placeholder replaces it; a login the agent's user made there is left alone; and a value that is not the deck's placeholder is never written to a file.
    #[spec("substrate/creds/001")]
    #[test]
    fn creds_001_codex_is_signed_in_with_the_placeholder() {
        let home = crate::test_temp::tempdir().unwrap();
        let auth = home.path().join(".codex/auth.json");
        let read = || -> Value { serde_json::from_slice(&std::fs::read(&auth).unwrap()).unwrap() };
        let start = |key: &str| seed_codex(&codex_request(home.path(), Some(key)), trusts);

        start("sk-dad-placeholder-1").unwrap();
        assert_eq!(
            read(),
            json!({"auth_mode": "apikey", "OPENAI_API_KEY": "sk-dad-placeholder-1"})
        );
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&auth).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        start("sk-dad-placeholder-2").unwrap();
        assert_eq!(read()["OPENAI_API_KEY"], "sk-dad-placeholder-2");

        let own = json!({"tokens": {"access_token": "the user's"}, "OPENAI_API_KEY": null});
        std::fs::write(&auth, own.to_string()).unwrap();
        start("sk-dad-placeholder-3").unwrap();
        assert_eq!(read(), own, "a login made in the sandbox stays");

        std::fs::remove_file(&auth).unwrap();
        start("sk-a-real-looking-key").unwrap();
        assert!(!auth.exists(), "only a placeholder is ever written");
    }

    /// Scenario: Codex is started in a fresh sandbox home, with no key. Its settings trust the folder its clone is in and turn off the update check, plugins, apps, analytics and the background server; the deck's hooks name the sandbox's deck; and Codex is asked to trust them there. Started again, nothing is rewritten, and a setting changed in the sandbox stays.
    #[spec("substrate/codex/001")]
    #[test]
    fn codex_001_a_fresh_home_needs_no_answer_from_a_person() {
        let home = crate::test_temp::tempdir().unwrap();
        let file = |name: &str| home.path().join(".codex").join(name);
        let request = codex_request(home.path(), None);
        let asked = std::cell::RefCell::new(Vec::new());
        let start = || {
            seed_codex(&request, |dir, cwd, exe| {
                asked
                    .borrow_mut()
                    .push((dir.to_path_buf(), cwd.to_path_buf(), exe.to_string()));
                trusts(dir, cwd, exe)
            })
        };
        start().unwrap();
        let config: toml_edit::DocumentMut = std::fs::read_to_string(file("config.toml"))
            .unwrap()
            .parse()
            .unwrap();
        let off = |table: &str, key: &str| config[table][key].as_bool() == Some(false);
        assert_eq!(config["check_for_update_on_startup"].as_bool(), Some(false));
        assert!(off("analytics", "enabled"), "{config}");
        for feature in ["plugins", "apps", "daemon_auto_start", "daemon_updates"] {
            assert!(off("features", feature), "{feature}: {config}");
        }
        assert_eq!(
            config["projects"]["/deck/work/repo"]["trust_level"].as_str(),
            Some("trusted")
        );
        let hooks = std::fs::read_to_string(file("hooks.json")).unwrap();
        assert!(hooks.contains("/usr/local/bin/dot-agent-deck"), "{hooks}");
        assert!(hooks.contains("UserPromptSubmit"), "{hooks}");
        assert!(!file("auth.json").exists(), "no key, no sign-in");
        assert_eq!(
            asked.borrow()[0],
            (
                home.path().join(".codex"),
                "/deck/work/repo".into(),
                "/usr/local/bin/dot-agent-deck".into()
            )
        );

        let own = config
            .to_string()
            .replace("plugins = false", "plugins = true # mine");
        std::fs::write(file("config.toml"), &own).unwrap();
        start().unwrap();
        assert_eq!(std::fs::read_to_string(file("config.toml")).unwrap(), own);
        assert_eq!(std::fs::read_to_string(file("hooks.json")).unwrap(), hooks);
    }

    /// Scenario: Codex's setup in a sandbox fails: Codex lists none of the deck's hooks, has the one that hands over tasks turned off, does not answer, or is not in the image; or a file of its settings is a link, too large or not TOML. Each start is refused with a reason naming it and nothing is written through the link. A stand-in that only says it is Codex starts without Codex's program.
    #[spec("substrate/codex/002")]
    #[test]
    fn codex_002_a_setup_that_fails_refuses_the_start_and_says_why() {
        use std::io::{Error, ErrorKind};
        type Said = std::io::Result<TrustOutcome>;
        let home = crate::test_temp::tempdir().unwrap();
        let mut request = codex_request(home.path(), None);
        let refused = |request: &SeedRequest, said: Said| {
            seed_codex(request, |_, _, _| said).expect_err("refused")
        };
        let why = refused(&request, Ok(TrustOutcome::NothingListed));
        assert!(why.contains("Codex did not list the deck's hooks"), "{why}");
        let why = refused(&request, Err(Error::new(ErrorKind::TimedOut, "no answer")));
        assert!(why.contains("trust the deck's hooks: no answer"), "{why}");
        let off = TrustOutcome::Trusted {
            count: 5,
            reports_prompts: false,
            turned_off: vec!["UserPromptSubmit".into()],
        };
        let why = refused(&request, Ok(off));
        assert!(
            why.contains("UserPromptSubmit") && why.contains("turned off"),
            "{why}"
        );
        let missing = || Err(Error::from(ErrorKind::NotFound));
        let why = refused(&request, missing());
        assert!(why.contains("no codex on the PATH"), "{why}");
        request.program = Some("/opt/codex".into());
        let why = refused(&request, missing());
        assert!(why.contains("there is no /opt/codex in"), "{why}");
        request.program = None;
        seed_codex(&request, |_, _, _| missing()).unwrap();

        let target = home.path().join("target");
        for name in ["config.toml", "hooks.json"] {
            let file = home.path().join(".codex").join(name);
            std::fs::remove_file(&file).unwrap();
            std::fs::write(&target, "").unwrap();
            std::os::unix::fs::symlink(&target, &file).unwrap();
            let why = refused(&request, trusts(&target, &target, ""));
            assert!(why.contains(name) && why.contains("symlink"), "{why}");
            assert_eq!(std::fs::read(&target).unwrap(), b"");
            std::fs::remove_file(&file).unwrap();
            std::fs::write(&file, vec![b' '; MAX_SEED_READ as usize + 1]).unwrap();
            let why = refused(&request, trusts(&target, &target, ""));
            assert!(why.contains(name) && why.contains("larger"), "{why}");
            std::fs::remove_file(&file).unwrap();
        }
        std::fs::write(home.path().join(".codex/config.toml"), "not toml").unwrap();
        let why = refused(&request, trusts(&target, &target, ""));
        assert!(why.contains("config.toml: is not valid TOML"), "{why}");
    }

    #[test]
    fn a_start_s_program_is_the_file_its_shell_runs() {
        let file = |command: &str| {
            let word = crate::event::command_program(command).unwrap();
            program_file(&word, Path::new("/home/a"), "/work")
        };
        for (command, runs) in [
            ("codex --yolo", "codex"),
            ("A='b c' /opt/codex/bin/codex", "/opt/codex/bin/codex"),
            ("sh -c 'exec=1 ./bin/codex x'", "/work/./bin/codex"),
            ("~/bin/codex", "/home/a/bin/codex"),
            ("\"$HOME/bin/codex\"", "codex"),
        ] {
            assert_eq!(file(command), Path::new(runs), "{command}");
        }
    }

    fn seeded_as(home: &Path, agent: AgentType) -> Result<(), String> {
        seed_here(&SeedRequest {
            agent,
            ..codex_request(home, None)
        })
    }

    /// `path` under `home` as text.
    fn text(home: &Path, path: &str) -> String {
        std::fs::read_to_string(home.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    /// Every file under `dir` with what it holds.
    fn files(dir: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
        let mut found = std::collections::BTreeMap::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.extend(files(&path));
            } else {
                found.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
        found
    }

    /// Each of `names` under a fresh home, once as a link and once larger
    /// than the seed reads: `agent`'s start is refused, naming the file, and
    /// nothing is written through the link.
    fn refuses_planted(agent: AgentType, names: &[&str]) {
        for name in names {
            let home = crate::test_temp::tempdir().unwrap();
            let file = home.path().join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let target = home.path().join("target");
            std::fs::write(&target, "{}").unwrap();
            std::os::unix::fs::symlink(&target, &file).unwrap();
            let why = seeded_as(home.path(), agent.clone()).expect_err(name);
            assert!(why.contains(name) && why.contains("symlink"), "{why}");
            assert_eq!(std::fs::read(&target).unwrap(), b"{}");
            std::fs::remove_file(&file).unwrap();
            std::fs::write(&file, vec![b' '; MAX_SEED_READ as usize + 1]).unwrap();
            let why = seeded_as(home.path(), agent.clone()).expect_err(name);
            assert!(why.contains(name) && why.contains("larger"), "{why}");
        }
    }

    /// Scenario: OpenCode is started in a fresh sandbox home. The deck's plugins are there, for the program and for its screen, naming the sandbox's deck; started again, nothing is rewritten. A plugin or settings file that is a link or too large refuses the start and names the file.
    #[spec("substrate/opencode/001")]
    #[test]
    fn opencode_001_a_fresh_home_has_the_decks_plugins() {
        let home = crate::test_temp::tempdir().unwrap();
        seeded_as(home.path(), AgentType::OpenCode).unwrap();
        for plugin in [
            "plugin/dot-agent-deck.js",
            "plugins/dot-agent-deck-tui/tui.js",
        ] {
            let text = text(home.path(), &format!(".config/opencode/{plugin}"));
            assert!(
                text.contains("\"/usr/local/bin/dot-agent-deck\""),
                "{plugin}"
            );
        }
        let first = files(home.path());
        seeded_as(home.path(), AgentType::OpenCode).unwrap();
        assert_eq!(files(home.path()), first);
        refuses_planted(
            AgentType::OpenCode,
            &[
                ".config/opencode/plugin/dot-agent-deck.js",
                ".config/opencode/tui.json",
                ".config/opencode/cli.json",
            ],
        );
    }

    /// Scenario: Pi is started in a fresh sandbox home. The deck's extension is there and Pi's own record of trusted folders holds the one it starts in, which a person approved, and no other; started again, nothing is rewritten, and an answer given in the sandbox for that folder or one above it stays. A home whose Pi settings say never to trust a project gets none recorded. An extension, settings or trust file that is a link or too large, or a trust file that is not JSON, refuse the start and name the file.
    #[spec("substrate/pi/001")]
    #[test]
    fn pi_001_a_fresh_home_has_the_decks_extension_and_trusts_the_project() {
        let home = crate::test_temp::tempdir().unwrap();
        seeded_as(home.path(), AgentType::Pi).unwrap();
        for (name, contents) in crate::orchestrator_ext::EXTENSION_FILES {
            let at = format!(".pi/agent/extensions/dot-agent-deck/{name}");
            assert_eq!(text(home.path(), &at), *contents, "{name}");
        }
        let trust = ".pi/agent/trust.json";
        let read = || -> Value { serde_json::from_str(&text(home.path(), trust)).unwrap() };
        assert_eq!(read(), json!({"/deck/work/repo": true}), "that folder only");
        assert!(!home.path().join(".pi/agent/settings.json").exists());
        let first = files(home.path());
        seeded_as(home.path(), AgentType::Pi).unwrap();
        assert_eq!(files(home.path()), first);

        std::fs::write(home.path().join(trust), r#"{"/other":false}"#).unwrap();
        seeded_as(home.path(), AgentType::Pi).unwrap();
        assert_eq!(read(), json!({"/other": false, "/deck/work/repo": true}));
        // Pi asks the nearest folder with an answer.
        for own in [
            r#"{"/deck/work/repo":false}"#,
            r#"{"/deck":false}"#,
            r#"{"/deck":true}"#,
        ] {
            std::fs::write(home.path().join(trust), own).unwrap();
            seeded_as(home.path(), AgentType::Pi).unwrap();
            assert_eq!(text(home.path(), trust), own);
        }
        // A home that says to trust no project gets none recorded.
        let settings = ".pi/agent/settings.json";
        for (says, trusted) in [
            (r#"{"defaultProjectTrust":"never"}"#, json!({})),
            ("\u{feff}{\"defaultProjectTrust\":\"never\"}", json!({})),
            (
                r#"{"defaultProjectTrust":"ask"}"#,
                json!({"/deck/work/repo": true}),
            ),
            ("not json", json!({"/deck/work/repo": true})),
        ] {
            std::fs::write(home.path().join(trust), "{}").unwrap();
            std::fs::write(home.path().join(settings), says).unwrap();
            seeded_as(home.path(), AgentType::Pi).unwrap();
            assert_eq!(read(), trusted, "{says}");
            assert_eq!(text(home.path(), settings), says);
        }
        std::fs::write(home.path().join(trust), "not json").unwrap();
        let why = seeded_as(home.path(), AgentType::Pi).unwrap_err();
        assert!(why.contains("trust.json: is not valid JSON"), "{why}");
        refuses_planted(
            AgentType::Pi,
            &[
                trust,
                settings,
                ".pi/agent/extensions/dot-agent-deck/index.ts",
            ],
        );
    }

    /// The folder a start names through a link is the one Pi asks about.
    #[test]
    fn pi_trusts_the_folder_a_link_leads_to() {
        let dir = crate::test_temp::tempdir().unwrap();
        let home = dir.path().join("home");
        let real = std::fs::canonicalize(dir.path()).unwrap().join("real");
        for made in [&home, &real] {
            std::fs::create_dir(made).unwrap();
        }
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        seed_here(&SeedRequest {
            agent: AgentType::Pi,
            cwd: link.to_string_lossy().into_owned(),
            ..codex_request(&home, None)
        })
        .unwrap();
        let trusted: Value = serde_json::from_str(&text(&home, ".pi/agent/trust.json")).unwrap();
        assert_eq!(trusted, json!({ real.to_string_lossy(): true }));
    }

    /// Scenario: Start Antigravity in a fresh sandbox home with a Gemini key's placeholder. Its first-run screens are answered, the project is trusted, it is set to use the key, and the deck's hooks are in its config. A start without the key does not set it, what is there stays, and a planted link is refused.
    #[spec("substrate/antigravity/001")]
    #[test]
    fn antigravity_001_a_fresh_home_needs_no_answer_and_has_the_decks_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let request = |api_key: Option<&str>| SeedRequest {
            home: home.clone(),
            cwd: "/deck/work".into(),
            exe: "/usr/local/bin/dot-agent-deck".into(),
            agent: AgentType::Antigravity,
            api_key: api_key.map(str::to_string),
            program: None,
        };
        let json = |name: &str| -> Value {
            serde_json::from_slice(&std::fs::read(home.join(".gemini").join(name)).unwrap())
                .unwrap()
        };
        let settings = "antigravity-cli/settings.json";
        seed_here(&request(Some("dad-placeholder-x"))).unwrap();
        assert_eq!(
            json(settings),
            json!({"trustedWorkspaces": ["/deck/work"], "modelProvider": "gemini"})
        );
        assert_eq!(
            json("antigravity-cli/cache/onboarding.json"),
            json!({"onboardingComplete": true, "consumerOnboardingComplete": true})
        );
        let hooks = json("config/hooks.json").to_string();
        assert!(hooks.contains("/usr/local/bin/dot-agent-deck"), "{hooks}");

        std::fs::write(
            home.join(".gemini").join(settings),
            r#"{"trustedWorkspaces":["/mine"],"modelProvider":"gemini","theme":"dark"}"#,
        )
        .unwrap();
        seed_here(&request(None)).unwrap();
        assert_eq!(
            json(settings),
            json!({"trustedWorkspaces": ["/mine", "/deck/work"], "modelProvider": "gemini",
                "theme": "dark"})
        );
        std::fs::remove_file(home.join(".gemini").join(settings)).unwrap();
        seed_here(&request(None)).unwrap();
        assert_eq!(json(settings), json!({"trustedWorkspaces": ["/deck/work"]}));
        refuses_planted(
            AgentType::Antigravity,
            &[
                ".gemini/antigravity-cli/settings.json",
                ".gemini/antigravity-cli/cache/onboarding.json",
                ".gemini/config/hooks.json",
            ],
        );
    }
}
