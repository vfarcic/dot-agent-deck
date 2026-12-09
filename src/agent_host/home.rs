//! PRD #2662 M2: the agent's home on the host, made ready before the agent
//! starts there.
//!
//! An agent in Substrate starts in a home of its own (`/deck/home` on the
//! actor's durable volume), where nothing has been set up: no deck hooks,
//! and for Claude Code no record of its first-run screens. [`seed`] writes
//! what a deck agent on this machine already has, for Claude Code only
//! (other agents arrive in a later milestone; for them it writes nothing):
//!
//! - the deck's hooks in `~/.claude/settings.json`, naming the host's deck
//!   binary, so the agent's status reaches the daemon;
//! - in `~/.claude.json`: the onboarding done, the working directory
//!   trusted, and the API key in the agent's environment approved (by its
//!   last 20 characters, as Claude Code records it). In Substrate that key is
//!   a placeholder the egress gateway replaces, never the real one.
//!
//! The seed merges into files that are already there and is idempotent, so
//! an actor resumed with its home keeps what the agent wrote since. It runs
//! with the agent's own rights and refuses a symlink on every path it
//! touches, so nothing the agent plants in its home can make it write
//! anywhere else ([`seed`]).

use std::path::Path;

use serde_json::{Value, json};

use crate::agent_link::frame::StartSpec;
use crate::event::AgentType;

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
}

/// Make `home` ready for the agent `spec` starts in `cwd`. Only Claude Code
/// needs anything.
///
/// The home belongs to the agent, which may have planted a symlink anywhere
/// in it since its last start, so the seed never writes there with more
/// rights than the agent has: when the host runs as root with an agent
/// `uid`, it runs in a child that `setpriv` drops to that uid
/// ([`seed_as`]); otherwise it runs here, as the host's own user. Either way
/// [`seed_here`] refuses a symlink on every path it touches.
pub fn seed(
    home: &Path,
    cwd: &str,
    exe: &Path,
    uid: Option<u32>,
    spec: &StartSpec,
) -> Result<(), String> {
    if agent_type(spec) != Some(AgentType::ClaudeCode) {
        return Ok(());
    }
    let request = SeedRequest {
        home: home.to_path_buf(),
        cwd: cwd.to_string(),
        exe: exe.to_path_buf(),
        api_key: spec
            .env
            .iter()
            .rev()
            .find(|(k, _)| k == "ANTHROPIC_API_KEY")
            .map(|(_, v)| v.clone()),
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
    use std::io::Write as _;
    let exe = std::env::current_exe().unwrap_or_else(|_| request.exe.clone());
    let mut child = std::process::Command::new("setpriv")
        .arg(format!("--reuid={uid}"))
        .arg(format!("--regid={uid}"))
        .arg("--init-groups")
        .arg("--")
        .arg(&exe)
        .arg("agent-host-seed")
        .env("HOME", &request.home)
        .current_dir("/")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run setpriv to seed the home as uid {uid}: {e}"))?;
    let body = serde_json::to_vec(request).map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&body)
            .map_err(|e| format!("cannot hand the seed its request: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("the seed did not finish: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&out.stderr);
    let why = why.trim();
    Err(if why.is_empty() {
        format!("the seed exited with {}", out.status)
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

/// Refuse `path` when it is a symlink: the seed writes only what is in the
/// home itself.
fn refuse_symlink(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "{} is a symlink; the deck does not write through it",
            path.display()
        )),
        _ => Ok(()),
    }
}

/// Seed Claude Code's files in `request.home`, as the user running this.
pub fn seed_here(request: &SeedRequest) -> Result<(), String> {
    let home = request.home.as_path();
    refuse_symlink(home)?;
    let settings_dir = home.join(".claude");
    let settings = settings_dir.join("settings.json");
    refuse_symlink(&settings_dir)?;
    std::fs::create_dir_all(&settings_dir)
        .map_err(|e| format!("{}: {e}", settings_dir.display()))?;
    refuse_symlink(&settings_dir)?;
    refuse_symlink(&settings)?;
    crate::hooks_manage::install_at(&settings, &request.exe.to_string_lossy())?;

    let path = home.join(".claude.json");
    refuse_symlink(&path)?;
    let current = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({})),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let seeded = claude_json(current.clone(), &request.cwd, request.api_key.as_deref());
    if seeded != current {
        let tmp = home.join(".claude.json.dad-seed");
        // Whatever is there (a file, a planted symlink) goes; `create_new`
        // then refuses anything that appears in its place.
        match std::fs::remove_file(&tmp) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", tmp.display())),
        }
        let bytes = serde_json::to_vec_pretty(&seeded).map_err(|e| e.to_string())?;
        {
            use std::io::Write as _;
            use std::os::unix::fs::OpenOptionsExt as _;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&tmp)
                .map_err(|e| format!("{}: {e}", tmp.display()))?;
            file.write_all(&bytes)
                .map_err(|e| format!("{}: {e}", tmp.display()))?;
        }
        // `rename(2)` replaces the name itself, never what a link names.
        std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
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
    /// request survives its trip through JSON to the seeding child.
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
        };
        let back: SeedRequest =
            serde_json::from_slice(&serde_json::to_vec(&request).unwrap()).unwrap();
        assert_eq!(back.cwd, "/w");
        assert_eq!(back.home, request.home);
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
}
