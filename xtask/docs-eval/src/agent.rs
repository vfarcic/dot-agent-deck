//! Running the model: an isolated HOME holding only a login, and one
//! `claude -p` per question with read-only tools confined to the built site.
//!
//! The isolated HOME is what keeps the developer's own Claude Code setup out
//! of the eval: their hooks (the deck's among them), plugins, MCP servers,
//! `CLAUDE.md` and memory are not in it. `--restricted` keeps the file tools
//! inside the working directory, which is the site, and `--tools` leaves only
//! `Read`, `Glob` and `Grep`.

use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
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

fn write_login(home: &Path, doc: &Value) -> Result<(), String> {
    let dir = home.join(".claude");
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let path = dir.join(".credentials.json");
    let bytes = serde_json::to_vec(doc).map_err(|e| e.to_string())?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    std::io::Write::write_all(&mut file, &bytes)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// The prompt one question is asked with. `base_url` is the site origin the
/// built `llms.txt` links on.
pub fn prompt(question: &str, base_url: &str) -> String {
    format!(
        "You are helping a user of dot-agent-deck. The current directory holds the \
         dot-agent-deck documentation website and nothing else; it is your only source. \
         Start from ./llms.txt. A link of the form {base_url}/<path> is the local file \
         ./<path>. Do not answer from memory.\n\n\
         Answer the question with the exact command, flag, setting, key, value or name the \
         user needs, then at most two sentences of explanation. If the documentation does not \
         answer it, reply NOT FOUND.\n\nQuestion: {question}"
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
    /// Set when the run timed out, could not start, or exited non-zero.
    pub error: Option<String>,
}

/// Run `claude` once in `site` with `home` as its HOME and an otherwise
/// cleared environment, killing it after `timeout`.
pub fn run_claude(
    claude: &Path,
    site: &Path,
    home: &Path,
    auth: Auth,
    model: &str,
    prompt: &str,
    timeout: Duration,
) -> Run {
    let started = Instant::now();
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
        Ok(c) => c,
        Err(e) => {
            return Run {
                stdout: String::new(),
                stderr: String::new(),
                duration: started.elapsed(),
                error: Some(format!("cannot start {}: {e}", claude.display())),
            };
        }
    };
    let (tx, rx) = mpsc::channel();
    let mut out = child.stdout.take().expect("stdout is piped");
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        let _ = tx.send(s);
    });
    let mut err = child.stderr.take().expect("stderr is piped");
    let err_reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let (stdout, mut error) = match rx.recv_timeout(timeout) {
        Ok(s) => (s, None),
        Err(_) => {
            let _ = child.kill();
            let partial = rx.recv().unwrap_or_default();
            (
                partial,
                Some(format!("timed out after {}s", timeout.as_secs())),
            )
        }
    };
    let status = child.wait();
    let stderr = err_reader.join().unwrap_or_default();
    if error.is_none() {
        match status {
            Ok(s) if s.success() => {}
            Ok(s) => error = Some(format!("claude exited with {s}")),
            Err(e) => error = Some(format!("cannot wait for claude: {e}")),
        }
    }
    Run {
        stdout,
        stderr,
        duration: started.elapsed(),
        error,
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
