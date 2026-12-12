//! PRD #2662 M2: the agent's home on the host, made ready before the agent
//! starts there.
//!
//! An agent in Substrate starts in a home of its own (`/deck/home` on the
//! actor's durable volume), where nothing has been set up: no deck hooks,
//! and for Claude Code no record of its first-run screens. [`seed`] writes
//! what a deck agent on this machine already has, for Claude Code and Codex
//! (other agents arrive in a later milestone; for them it writes nothing).
//!
//! For Codex, a sign-in holding the placeholder key in its environment
//! ([`codex_auth`]): interactive Codex reads its key from
//! `~/.codex/auth.json`, not from `CODEX_API_KEY`, which only `codex exec`
//! takes (measured with Codex 0.177.1, Qodo 4896924932).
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
//! ([`seed_here`]).

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::agent_link::frame::StartSpec;
use crate::event::AgentType;

/// The most the seed reads of a file in the home: Claude Code's are small,
/// and a larger one is refused rather than read.
pub const MAX_SEED_READ: u64 = 1 << 20;

/// How long the seeding child may run before it is killed and the start
/// fails.
pub const SEED_LIMIT: Duration = Duration::from_secs(30);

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
    /// The `ANTHROPIC_API_KEY` the agent starts with: in Substrate a
    /// placeholder the egress gateway replaces.
    pub api_key: Option<String>,
    /// For Codex, the placeholder `CODEX_API_KEY` it starts with: its home
    /// is signed in with it, and nothing of Claude Code's is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_key: Option<String>,
    /// The `CODEX_HOME` Codex starts with, when it has one: where it reads
    /// its login instead of `~/.codex`, against `cwd` when it is relative.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_home: Option<String>,
}

/// Make `home` ready for the agent `spec` starts in `cwd`. Only Claude Code,
/// and Codex started with a placeholder key, need anything. Codex's login is
/// written where that Codex reads it, its `CODEX_HOME` when it has one
/// (audit A18-5).
///
/// The home belongs to the agent, which may have planted anything in it
/// since its last start. When the host runs as root with an agent `uid`, the
/// seed runs with the agent's rights, in a child that `setpriv` drops to that
/// uid ([`seed_as`]), within [`SEED_LIMIT`]; otherwise it runs here, as the
/// host's own user. Either way [`seed_here`] refuses a symlink at the home,
/// at `~/.claude` or Codex's home and at each file it reads, reads each file once through
/// [`read_regular`], and writes through [`replace_file`]. The directories
/// above those names are resolved by path, so these checks narrow what a
/// planted path can do; the agent's rights are what bound it.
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
    let codex_key = match agent_type(spec) {
        Some(AgentType::ClaudeCode) => None,
        Some(AgentType::Codex) => {
            let key = env("CODEX_API_KEY")
                .filter(|key| crate::substrate::credentials::is_placeholder(key));
            if key.is_none() {
                return Ok(());
            }
            key
        }
        _ => return Ok(()),
    };
    let request = SeedRequest {
        home: home.to_path_buf(),
        cwd: cwd.to_string(),
        exe: exe.to_path_buf(),
        api_key: env("ANTHROPIC_API_KEY").filter(|_| codex_key.is_none()),
        codex_home: env("CODEX_HOME").filter(|home| codex_key.is_some() && !home.is_empty()),
        codex_key,
    };
    // SAFETY: `geteuid(2)` has no preconditions.
    match uid {
        Some(uid) if unsafe { libc::geteuid() } == 0 => seed_as(uid, &request),
        _ => seed_here(&request),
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

/// Write what `request`'s agent needs, as the user running this: Codex's
/// login when it names a `codex_key`, and otherwise Claude Code's files in
/// `request.home`. Each file is read once, through [`read_regular`], and
/// written with [`replace_file`].
pub fn seed_here(request: &SeedRequest) -> Result<(), String> {
    let home = request.home.as_path();
    refuse_symlink(home)?;
    if let Some(key) = &request.codex_key {
        let dir = match &request.codex_home {
            Some(codex_home) => Path::new(&request.cwd).join(codex_home),
            None => home.join(".codex"),
        };
        refuse_symlink(&dir)?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        refuse_symlink(&dir)?;
        let path = dir.join("auth.json");
        if let Some(auth) = codex_auth(read_regular(&path)?.as_deref(), key) {
            let bytes = serde_json::to_vec_pretty(&auth).map_err(|e| e.to_string())?;
            replace_file(&path, &bytes)?;
        }
        return Ok(());
    }
    let settings_dir = home.join(".claude");
    let settings = settings_dir.join("settings.json");
    refuse_symlink(&settings_dir)?;
    std::fs::create_dir_all(&settings_dir)
        .map_err(|e| format!("{}: {e}", settings_dir.display()))?;
    refuse_symlink(&settings_dir)?;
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
            api_key: None,
            codex_key: None,
            codex_home: None,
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
            api_key: None,
            codex_key: None,
            codex_home: None,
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
    fn other_agents_get_nothing() {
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

    fn codex_spec(key: &str) -> StartSpec {
        let mut spec = spec(None, Some("codex"));
        spec.env.push(("CODEX_API_KEY".into(), key.into()));
        spec
    }

    /// Scenario: Codex is started in a fresh sandbox with the deck's placeholder in `CODEX_API_KEY`, which interactive Codex does not sign in from (Qodo 4896924932). Its home gets a `~/.codex/auth.json` that signs it in with that placeholder; a restart with a new placeholder replaces it; a login the agent's user made there is left alone; and a value that is not the deck's placeholder is never written to a file.
    #[spec::spec("substrate/creds/001")]
    #[test]
    fn creds_001_codex_is_signed_in_with_the_placeholder() {
        let home = tempfile::tempdir().unwrap();
        let exe = Path::new("/usr/local/bin/dot-agent-deck");
        let auth = home.path().join(".codex/auth.json");
        let read = || -> Value { serde_json::from_slice(&std::fs::read(&auth).unwrap()).unwrap() };
        let start = |key: &str| seed(home.path(), "/deck/work", exe, None, &codex_spec(key));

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

    /// Scenario: Codex is started with `CODEX_HOME` naming a directory that does not exist yet, absolute or relative to its work directory. It is signed in there, where it looks, and nothing is written to `~/.codex`; a symlink planted at that directory is refused; and an empty `CODEX_HOME` means `~/.codex`, as it does to Codex. (Audit A18-5.)
    #[spec::spec("substrate/creds/001")]
    #[test]
    fn creds_001_codex_is_signed_in_where_codex_home_says() {
        let exe = Path::new("/usr/local/bin/dot-agent-deck");
        let start = |home: &Path, work: &Path, codex_home: &str| {
            let mut spec = codex_spec("sk-dad-placeholder-1");
            spec.env.push(("CODEX_HOME".into(), codex_home.into()));
            seed(home, &work.to_string_lossy(), exe, None, &spec)
        };
        let signed_in = |dir: &Path| -> bool {
            let auth = std::fs::read(dir.join("auth.json")).unwrap_or_default();
            serde_json::from_slice::<Value>(&auth)
                .is_ok_and(|auth| auth["OPENAI_API_KEY"] == "sk-dad-placeholder-1")
        };

        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let profile = home.path().join("profiles/codex");
        start(home.path(), work.path(), &profile.to_string_lossy()).unwrap();
        assert!(signed_in(&profile));
        start(home.path(), work.path(), "codex-here").unwrap();
        assert!(signed_in(&work.path().join("codex-here")));
        assert!(!home.path().join(".codex").exists());

        let planted = home.path().join("planted");
        std::os::unix::fs::symlink(work.path(), &planted).unwrap();
        start(home.path(), work.path(), &planted.to_string_lossy())
            .expect_err("a symlink is not followed");
        assert!(!work.path().join("auth.json").exists());

        start(home.path(), work.path(), "").unwrap();
        assert!(signed_in(&home.path().join(".codex")));
    }
}
