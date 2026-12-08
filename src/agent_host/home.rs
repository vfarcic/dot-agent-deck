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
//! an actor resumed with its home keeps what the agent wrote since.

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

/// Make `home` ready for the agent `spec` starts in `cwd`, as the agent's
/// `uid` when one is given. Only Claude Code needs anything.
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
    let settings_dir = home.join(".claude");
    std::fs::create_dir_all(&settings_dir)
        .map_err(|e| format!("{}: {e}", settings_dir.display()))?;
    crate::hooks_manage::install_at(&settings_dir.join("settings.json"), &exe.to_string_lossy())?;

    let path = home.join(".claude.json");
    let current = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({})),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let key = spec
        .env
        .iter()
        .rev()
        .find(|(k, _)| k == "ANTHROPIC_API_KEY")
        .map(|(_, v)| v.as_str());
    let seeded = claude_json(current.clone(), cwd, key);
    if seeded != current {
        let tmp = home.join(".claude.json.dad-seed");
        let bytes = serde_json::to_vec_pretty(&seeded).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    if let Some(uid) = uid {
        for owned in [
            settings_dir.clone(),
            settings_dir.join("settings.json"),
            path.clone(),
        ] {
            if owned.exists() {
                super::agent::chown(&owned, uid)?;
            }
        }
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
