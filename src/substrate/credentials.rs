//! PRD #2662 M5a: the credentials an agent in Substrate is given, as data.
//!
//! An agent in an actor never holds a credential. It holds a **placeholder**
//! in the variable its CLI reads, sends it in the header its provider
//! expects, and Substrate's egress gateway replaces that header with the
//! value of a Kubernetes Secret the deck's settings name. So a snapshot of
//! the actor holds no credential either.
//!
//! | Setting | Hosts | Header | Agents and variables |
//! | --- | --- | --- | --- |
//! | `anthropic_key_secret` | `api.anthropic.com` | `x-api-key` | OpenCode, and Claude Code with `claude_sign_in = api_key`: `ANTHROPIC_API_KEY` |
//! | `claude_token_secret` | `api.anthropic.com` | `authorization: Bearer` | Claude Code with `claude_sign_in = subscription`: `CLAUDE_CODE_OAUTH_TOKEN` |
//! | `openai_key_secret` | `api.openai.com` | `authorization: Bearer` | Codex: `CODEX_API_KEY`; OpenCode: `OPENAI_API_KEY` |
//! | `git_token_secret` (key `basic`) | each of `git_hosts` | `authorization: Basic` | every agent, through `GIT_CONFIG_*` |
//! | `git_token_secret` (key `token`) | `api.github.com` | `authorization: token` | every agent: `GH_TOKEN` |
//!
//! Claude Code is given exactly one of its two credentials (PRD #2662 MD1):
//! given both variables it sends the API key and not the token, measured on
//! Claude Code 2.1.346, so the setting that chooses decides which one it holds.
//!
//! Each placeholder starts with its kind's prefix ([`ANTHROPIC_PLACEHOLDER`],
//! [`CLAUDE_TOKEN_PLACEHOLDER`], [`OPENAI_PLACEHOLDER`], [`GIT_PLACEHOLDER`]),
//! which is how
//! [`strip_placeholders`] takes them out of an environment again when a role
//! moves back to this machine (design finding 8: a fresh random value never
//! equals the one the agent was given, so matching the value missed).
//!
//! Pure: nothing here reads a Secret, the cluster or the process.

use super::settings::{ClaudeSignIn, SubstrateSettings};
use crate::event::AgentType;

/// The prefix of every placeholder Anthropic key.
pub const ANTHROPIC_PLACEHOLDER: &str = "sk-ant-dad-placeholder-";
/// PRD #2662 MD1: the prefix of every placeholder Claude subscription token.
/// Not `sk-ant-oat01-`, the shape of a token Anthropic issues, so a secret
/// scanner does not take a placeholder in a log or a fixture for one.
pub const CLAUDE_TOKEN_PLACEHOLDER: &str = "sk-ant-oat-dad-placeholder-";
/// The prefix of every placeholder OpenAI key.
pub const OPENAI_PLACEHOLDER: &str = "sk-dad-placeholder-";
/// The prefix of every placeholder git or `gh` token.
pub const GIT_PLACEHOLDER: &str = "dad-placeholder-";

/// Anthropic's API, where the Anthropic key is injected.
pub const ANTHROPIC_HOST: &str = "api.anthropic.com";
/// OpenAI's API, where the OpenAI key is injected.
pub const OPENAI_HOST: &str = "api.openai.com";
/// GitHub's API, where `gh`'s token is injected.
pub const GITHUB_API_HOST: &str = "api.github.com";
/// The git host when `git_hosts` is unset.
pub const DEFAULT_GIT_HOST: &str = "github.com";

/// The key in `git_token_secret`'s Secret holding the ready-made HTTP Basic
/// value git sends (`base64("x-access-token:<token>")` for GitHub).
pub const GIT_BASIC_KEY: &str = "basic";
/// The key in `git_token_secret`'s Secret holding the raw token `gh` sends.
pub const GIT_TOKEN_KEY: &str = "token";

/// The variables a placeholder may sit in, for [`strip_placeholders`].
pub const PLACEHOLDER_VARS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "GH_TOKEN",
];

/// A credential the deck can give an agent through the gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Credential {
    /// The Anthropic API key (`anthropic_key_secret`).
    AnthropicKey,
    /// PRD #2662 MD1: a Claude subscription token (`claude_token_secret`),
    /// for Claude Code when `claude_sign_in` is `subscription`.
    ClaudeToken,
    /// The OpenAI API key (`openai_key_secret`).
    OpenAiKey,
    /// git's HTTP Basic value (`git_token_secret`, key `basic`).
    GitBasic,
    /// `gh`'s token (`git_token_secret`, key `token`).
    GitToken,
}

impl Credential {
    /// Every credential, in the order rules and placeholders are written.
    pub const ALL: [Credential; 5] = [
        Credential::AnthropicKey,
        Credential::ClaudeToken,
        Credential::OpenAiKey,
        Credential::GitToken,
        Credential::GitBasic,
    ];

    /// The setting that names its Secret.
    pub fn setting(self) -> &'static str {
        match self {
            Credential::AnthropicKey => "anthropic_key_secret",
            Credential::ClaudeToken => "claude_token_secret",
            Credential::OpenAiKey => "openai_key_secret",
            Credential::GitBasic | Credential::GitToken => "git_token_secret",
        }
    }

    /// The header the gateway replaces, lowercase.
    pub fn header(self) -> &'static str {
        match self {
            Credential::AnthropicKey => "x-api-key",
            Credential::ClaudeToken
            | Credential::OpenAiKey
            | Credential::GitBasic
            | Credential::GitToken => "authorization",
        }
    }

    /// What the gateway writes before the Secret's value.
    pub fn prefix(self) -> &'static str {
        match self {
            Credential::AnthropicKey => "",
            Credential::ClaudeToken | Credential::OpenAiKey => "Bearer ",
            Credential::GitBasic => "Basic ",
            Credential::GitToken => "token ",
        }
    }

    /// Its placeholders' prefix.
    pub fn placeholder_prefix(self) -> &'static str {
        match self {
            Credential::AnthropicKey => ANTHROPIC_PLACEHOLDER,
            Credential::ClaudeToken => CLAUDE_TOKEN_PLACEHOLDER,
            Credential::OpenAiKey => OPENAI_PLACEHOLDER,
            Credential::GitBasic | Credential::GitToken => GIT_PLACEHOLDER,
        }
    }

    /// The hosts it is injected on, for `settings`.
    pub fn hosts(self, settings: &SubstrateSettings) -> Vec<String> {
        match self {
            Credential::AnthropicKey | Credential::ClaudeToken => vec![ANTHROPIC_HOST.to_string()],
            Credential::OpenAiKey => vec![OPENAI_HOST.to_string()],
            Credential::GitBasic => git_hosts(settings),
            Credential::GitToken => vec![GITHUB_API_HOST.to_string()],
        }
    }

    /// The Secret it is read from, as `namespace/secret/key`, when the
    /// settings name one.
    pub fn secret(self, settings: &SubstrateSettings) -> Option<String> {
        let value = settings.get(self.setting())?;
        match self {
            Credential::AnthropicKey | Credential::ClaudeToken | Credential::OpenAiKey => {
                Some(value.to_string())
            }
            Credential::GitBasic => Some(format!("{value}/{GIT_BASIC_KEY}")),
            Credential::GitToken => Some(format!("{value}/{GIT_TOKEN_KEY}")),
        }
    }

    /// The variables `agent` reads this credential from; empty when the
    /// agent does not use it (git's goes through `GIT_CONFIG_*`, written by
    /// [`placeholders`]).
    pub fn vars(self, agent: Option<&AgentType>) -> &'static [&'static str] {
        match (self, agent) {
            (Credential::AnthropicKey, Some(AgentType::ClaudeCode | AgentType::OpenCode)) => {
                &["ANTHROPIC_API_KEY"]
            }
            (Credential::ClaudeToken, Some(AgentType::ClaudeCode)) => &["CLAUDE_CODE_OAUTH_TOKEN"],
            (Credential::OpenAiKey, Some(AgentType::Codex)) => &["CODEX_API_KEY"],
            (Credential::OpenAiKey, Some(AgentType::OpenCode)) => &["OPENAI_API_KEY"],
            (Credential::GitToken, _) => &["GH_TOKEN"],
            _ => &[],
        }
    }
}

/// The git hosts in `settings` (`git_hosts`), or [`DEFAULT_GIT_HOST`].
pub fn git_hosts(settings: &SubstrateSettings) -> Vec<String> {
    let hosts = settings
        .git_hosts
        .as_deref()
        .and_then(|v| super::settings::validate_hosts(v).ok())
        .map(|v| super::settings::parse_hosts(&v))
        .unwrap_or_default();
    if hosts.is_empty() {
        vec![DEFAULT_GIT_HOST.to_string()]
    } else {
        hosts
    }
}

/// The credentials `agent` gets with `settings`: each whose Secret is named
/// and that the agent reads. Claude Code gets one of its two, the one
/// `claude_sign_in` chooses, and none when that one's Secret is not named:
/// a subscription with no token does not fall back to the API key.
pub fn granted(agent: Option<&AgentType>, settings: &SubstrateSettings) -> Vec<Credential> {
    let sign_in = super::settings::claude_sign_in(settings);
    Credential::ALL
        .into_iter()
        .filter(|c| {
            let named = settings
                .get(c.setting())
                .is_some_and(|v| super::settings::validate_value(c.setting(), v).is_ok());
            let chosen = match (c, agent) {
                (Credential::AnthropicKey, Some(AgentType::ClaudeCode)) => {
                    sign_in == ClaudeSignIn::ApiKey
                }
                (Credential::ClaudeToken, _) => sign_in == ClaudeSignIn::Subscription,
                _ => true,
            };
            // git's Basic header is every agent's, through GIT_CONFIG_*.
            named && chosen && (*c == Credential::GitBasic || !c.vars(agent).is_empty())
        })
        .collect()
}

/// What one agent signs in with through the gateway: the credentials its
/// kind reads, and the settings that say where each is and where it is sent.
/// Its egress policy is written from this, and so are the placeholders in its
/// environment, so the two change together (Qodo 4896924938).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Access {
    pub credentials: Vec<Credential>,
    anthropic_key_secret: Option<String>,
    claude_sign_in: Option<String>,
    claude_token_secret: Option<String>,
    openai_key_secret: Option<String>,
    git_token_secret: Option<String>,
    git_hosts: Option<String>,
}

impl Access {
    /// What `settings` give an `agent`.
    pub fn of(agent: Option<&AgentType>, settings: &SubstrateSettings) -> Self {
        Self::with(granted(agent, settings), settings)
    }

    /// `credentials`, as `settings` place them.
    pub fn with(credentials: Vec<Credential>, settings: &SubstrateSettings) -> Self {
        Self {
            credentials,
            anthropic_key_secret: settings.anthropic_key_secret.clone(),
            claude_sign_in: settings.claude_sign_in.clone(),
            claude_token_secret: settings.claude_token_secret.clone(),
            openai_key_secret: settings.openai_key_secret.clone(),
            git_token_secret: settings.git_token_secret.clone(),
            git_hosts: settings.git_hosts.clone(),
        }
    }

    /// Make `settings` name this access's Secrets and git hosts.
    pub fn place_in(&self, settings: &mut SubstrateSettings) {
        settings.anthropic_key_secret = self.anthropic_key_secret.clone();
        settings.claude_sign_in = self.claude_sign_in.clone();
        settings.claude_token_secret = self.claude_token_secret.clone();
        settings.openai_key_secret = self.openai_key_secret.clone();
        settings.git_token_secret = self.git_token_secret.clone();
        settings.git_hosts = self.git_hosts.clone();
    }
}

/// A fresh placeholder of `credential`'s kind. Not a secret.
pub fn placeholder(credential: Credential) -> String {
    format!("{}{}", credential.placeholder_prefix(), random_suffix(16))
}

/// `bytes` random bytes as hex, from the OS; the clock's nanoseconds and
/// this process's id when the OS has none to give.
fn random_suffix(bytes: usize) -> String {
    crate::agent_link::random_hex(bytes).unwrap_or_else(|_| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let text = format!("{:x}{:08x}", nanos, std::process::id());
        text.chars().rev().take(bytes * 2).collect()
    })
}

/// The `GIT_CONFIG_KEY_n` that sets git's extra header for `host`.
fn git_header_key(host: &str) -> String {
    format!("http.https://{host}/.extraheader")
}

/// The value git's extra header carries: the header line with a
/// placeholder, which the gateway replaces.
const GIT_HEADER_VALUE_PREFIX: &str = "Authorization: Basic ";

/// The variables `agent` is started with for `settings`, each holding a
/// placeholder; git's header comes as `GIT_CONFIG_*` entries numbered from
/// `git_config_base` (the count already in the environment).
pub fn placeholders(
    agent: Option<&AgentType>,
    settings: &SubstrateSettings,
    git_config_base: usize,
) -> Vec<(String, String)> {
    let mut env = Vec::new();
    for credential in granted(agent, settings) {
        for var in credential.vars(agent) {
            env.push((var.to_string(), placeholder(credential)));
        }
        if credential == Credential::GitBasic {
            let hosts = credential.hosts(settings);
            for (i, host) in hosts.iter().enumerate() {
                let n = git_config_base + i;
                env.push((format!("GIT_CONFIG_KEY_{n}"), git_header_key(host)));
                env.push((
                    format!("GIT_CONFIG_VALUE_{n}"),
                    format!("{GIT_HEADER_VALUE_PREFIX}{}", placeholder(credential)),
                ));
            }
            env.push((
                "GIT_CONFIG_COUNT".to_string(),
                (git_config_base + hosts.len()).to_string(),
            ));
        }
    }
    env
}

/// Set every `GIT_CONFIG_COUNT` in `env` to `count`, in place.
fn set_git_config_count(env: &mut [(String, String)], count: &str) {
    for (k, v) in env.iter_mut() {
        if k == "GIT_CONFIG_COUNT" {
            *v = count.to_string();
        }
    }
}

/// The `GIT_CONFIG_COUNT` in `env`, or 0.
fn git_config_count(env: &[(String, String)]) -> usize {
    env.iter()
        .rev()
        .find(|(k, _)| k == "GIT_CONFIG_COUNT")
        .and_then(|(_, v)| v.trim().parse().ok())
        .unwrap_or(0)
}

/// Add [`placeholders`] to `env`, after any `GIT_CONFIG_*` entries it holds.
pub fn add_placeholders(
    env: &mut Vec<(String, String)>,
    agent: Option<&AgentType>,
    settings: &SubstrateSettings,
) {
    let mut added = placeholders(agent, settings, git_config_count(env));
    // The count replaces the one already there, in its place.
    if let Some(at) = added.iter().position(|(k, _)| k == "GIT_CONFIG_COUNT")
        && env.iter().any(|(k, _)| k == "GIT_CONFIG_COUNT")
    {
        let (_, count) = added.remove(at);
        set_git_config_count(env, &count);
    }
    env.extend(added);
}

/// Join `added`, an environment a placement built from nothing (its
/// `GIT_CONFIG_*` entries numbered from 0), to `env`, a respawned pane's own,
/// renumbering those entries after the ones `env` already holds and replacing
/// its count in place (review R11-8), so none of the pane's own is shadowed.
pub fn merge_placement_env(env: &mut Vec<(String, String)>, added: Vec<(String, String)>) {
    let base = git_config_count(env);
    if base == 0 || !env.iter().any(|(k, _)| k == "GIT_CONFIG_COUNT") {
        env.extend(added);
        return;
    }
    let mut count = None;
    for (k, v) in added {
        if k == "GIT_CONFIG_COUNT" {
            count = v.trim().parse::<usize>().ok();
            continue;
        }
        let renumbered = ["GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_"]
            .iter()
            .find_map(|prefix| {
                let n: usize = k.strip_prefix(prefix)?.parse().ok()?;
                Some(format!("{prefix}{}", base + n))
            });
        env.push((renumbered.unwrap_or(k), v));
    }
    if let Some(count) = count {
        set_git_config_count(env, &(base + count).to_string());
    }
}

/// Whether `value` is a placeholder this deck writes.
pub fn is_placeholder(value: &str) -> bool {
    [
        ANTHROPIC_PLACEHOLDER,
        CLAUDE_TOKEN_PLACEHOLDER,
        OPENAI_PLACEHOLDER,
        GIT_PLACEHOLDER,
    ]
    .iter()
    .any(|prefix| value.starts_with(prefix))
}

/// Take every placeholder [`add_placeholders`] wrote out of `env`, by its
/// prefix, keeping a person's own values.
pub fn strip_placeholders(env: &mut Vec<(String, String)>) {
    // git's header entries the deck wrote: their value is the header line
    // with a placeholder.
    let ours: Vec<String> = env
        .iter()
        .filter_map(|(k, v)| {
            let n = k.strip_prefix("GIT_CONFIG_VALUE_")?;
            v.strip_prefix(GIT_HEADER_VALUE_PREFIX)
                .is_some_and(is_placeholder)
                .then(|| n.to_string())
        })
        .collect();
    if !ours.is_empty() {
        let count = git_config_count(env).saturating_sub(ours.len());
        env.retain(|(k, _)| {
            let numbered = k
                .strip_prefix("GIT_CONFIG_VALUE_")
                .or_else(|| k.strip_prefix("GIT_CONFIG_KEY_"));
            !numbered.is_some_and(|n| ours.iter().any(|o| o == n))
                && !(k == "GIT_CONFIG_COUNT" && count == 0)
        });
        if count > 0 {
            set_git_config_count(env, &count.to_string());
        }
    }
    env.retain(|(k, v)| !(PLACEHOLDER_VARS.contains(&k.as_str()) && is_placeholder(v)));
}

/// Whether the placeholders in `env` are under the variables `agent` reads
/// the credentials of `settings` from. Two agents can be granted the same
/// credential and read it from different variables (Codex and OpenCode, the
/// OpenAI key), so this is asked beside whether [`Access`] changed (audit
/// A18-2).
pub fn placeholders_are_for(
    env: &[(String, String)],
    agent: Option<&AgentType>,
    settings: &SubstrateSettings,
) -> bool {
    let mut held: Vec<&str> = env
        .iter()
        .filter(|(k, v)| PLACEHOLDER_VARS.contains(&k.as_str()) && is_placeholder(v))
        .map(|(k, _)| k.as_str())
        .collect();
    let mut reads: Vec<&str> = granted(agent, settings)
        .into_iter()
        .flat_map(|credential| credential.vars(agent).iter().copied())
        .collect();
    held.sort_unstable();
    held.dedup();
    reads.sort_unstable();
    held == reads
}

/// The git configuration the deck itself put in `env` (the header holding a
/// placeholder, for each git host), as its own `GIT_CONFIG_*` entries. A
/// person's are not in it.
pub fn deck_git_config(env: &[(String, String)]) -> Vec<(String, String)> {
    let find = |name: &str| {
        let found = env.iter().rev().find(|(k, _)| k == name);
        found.map(|(_, v)| v.clone())
    };
    let mut entries = Vec::new();
    for n in 0..git_config_count(env).min(env.len()) {
        let key = find(&format!("GIT_CONFIG_KEY_{n}"));
        let value = find(&format!("GIT_CONFIG_VALUE_{n}"));
        if let (Some(key), Some(value)) = (key, value)
            && key.starts_with("http.https://")
            && value
                .strip_prefix(GIT_HEADER_VALUE_PREFIX)
                .is_some_and(is_placeholder)
        {
            // In e2e builds only: the same header for the host's stub.
            let twin = super::egress::e2e_stub().and_then(|stub| {
                let url = key.strip_prefix("http.")?.strip_suffix(".extraheader")?;
                let url = super::egress::stub_url(url, &stub)?;
                Some((format!("http.{url}.extraheader"), value.clone()))
            });
            for (key, value) in std::iter::once((key, value)).chain(twin) {
                let n = entries.len() / 2;
                entries.push((format!("GIT_CONFIG_KEY_{n}"), key));
                entries.push((format!("GIT_CONFIG_VALUE_{n}"), value));
            }
        }
    }
    if !entries.is_empty() {
        let count = (entries.len() / 2).to_string();
        entries.insert(0, ("GIT_CONFIG_COUNT".to_string(), count));
    }
    entries
}

/// Whether an environment variable named `name` reads as a credential's, by
/// the words of its name (`AWS_BEARER_TOKEN_BEDROCK`, `MY_API_KEY`,
/// `PGPASSWORD`). What a sandbox is sent does not rest on this
/// ([`super::actor_env`]): it catches a credential a role names by mistake,
/// and errs towards yes.
pub(super) fn credential_name(name: &str) -> bool {
    const WORDS: &[&str] = &["KEY", "PAT", "AUTH", "CREDENTIAL", "CREDENTIALS", "HEADERS"];
    const ENDINGS: &[&str] = &[
        "APIKEY",
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "PASSPHRASE",
    ];
    let name = name.to_ascii_uppercase();
    name.contains("CONNECTION_STRING")
        || name
            .split('_')
            .any(|word| WORDS.contains(&word) || ENDINGS.iter().any(|end| word.ends_with(end)))
}

/// Whether `text` reads as a credential: one in a form a provider gives its
/// keys and tokens, a URL with a password (`scheme://user:password@`), an
/// HTTP authorization header, or a connection string with a key or password.
pub(super) fn credential_text(text: &str) -> bool {
    const KINDS: &[&str] = &[
        "sk-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "AKIA",
        "ASIA",
        "AIza",
        "-----BEGIN",
    ];
    const PARTS: &[&str] = &[
        "extraheader",
        "authorization:",
        "api-key:",
        "accountkey=",
        "accesskey=",
        "password=",
    ];
    let url = text.split("://").skip(1).any(|rest| {
        let authority = rest.split(['/', '?', '#', ' ', '\'', '"']).next();
        authority
            .and_then(|a| a.rsplit_once('@'))
            .is_some_and(|(user, _)| user.contains(':'))
    });
    let lower = text.to_ascii_lowercase();
    url || KINDS.iter().any(|kind| text.trim_start().starts_with(kind))
        || PARTS.iter().any(|part| lower.contains(part))
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    fn settings(pairs: &[(&str, &str)]) -> SubstrateSettings {
        let mut s = SubstrateSettings::default();
        for (k, v) in pairs {
            s.apply(k, v).unwrap_or_else(|e| panic!("{k}={v}: {e}"));
        }
        s
    }

    fn get<'a>(env: &'a [(String, String)], key: &str) -> Option<&'a str> {
        env.iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// Scenario: Work out the variables each agent is started with in Substrate for different settings. Claude Code gets a placeholder Anthropic key, Codex a placeholder `CODEX_API_KEY`, OpenCode both providers' placeholders, every agent a placeholder `GH_TOKEN` and a `GIT_CONFIG_*` header per git host when a git Secret is named, and nobody gets anything the settings do not name.
    #[spec("substrate/creds/001")]
    #[test]
    fn creds_001_each_agent_gets_the_placeholders_it_reads() {
        let all = settings(&[
            ("anthropic_key_secret", "s/anthropic/api-key"),
            ("openai_key_secret", "s/openai/api-key"),
        ]);
        let none = SubstrateSettings::default();

        let claude = placeholders(Some(&AgentType::ClaudeCode), &all, 0);
        assert!(
            get(&claude, "ANTHROPIC_API_KEY").is_some_and(|v| v.starts_with(ANTHROPIC_PLACEHOLDER))
        );
        assert_eq!(get(&claude, "OPENAI_API_KEY"), None);
        assert_eq!(get(&claude, "CODEX_API_KEY"), None);
        assert_eq!(
            get(&claude, "CLAUDE_CODE_OAUTH_TOKEN"),
            None,
            "api_key is the default sign-in"
        );
        assert_eq!(
            granted(Some(&AgentType::ClaudeCode), &all),
            vec![Credential::AnthropicKey]
        );

        let codex = placeholders(Some(&AgentType::Codex), &all, 0);
        assert!(get(&codex, "CODEX_API_KEY").is_some_and(|v| v.starts_with(OPENAI_PLACEHOLDER)));
        assert_eq!(get(&codex, "ANTHROPIC_API_KEY"), None);
        assert_eq!(
            get(&codex, "OPENAI_API_KEY"),
            None,
            "Codex reads CODEX_API_KEY"
        );
        assert_eq!(
            granted(Some(&AgentType::Codex), &all),
            vec![Credential::OpenAiKey]
        );

        let opencode = placeholders(Some(&AgentType::OpenCode), &all, 0);
        assert!(
            get(&opencode, "ANTHROPIC_API_KEY")
                .is_some_and(|v| v.starts_with(ANTHROPIC_PLACEHOLDER))
        );
        assert!(
            get(&opencode, "OPENAI_API_KEY").is_some_and(|v| v.starts_with(OPENAI_PLACEHOLDER))
        );
        assert_eq!(
            granted(Some(&AgentType::OpenCode), &all),
            vec![Credential::AnthropicKey, Credential::OpenAiKey]
        );

        // An agent the deck has not checked, and a shell, get no model key.
        for agent in [
            Some(&AgentType::Pi),
            Some(&AgentType::Devin),
            Some(&AgentType::Antigravity),
            None::<&AgentType>,
        ] {
            assert!(placeholders(agent, &all, 0).is_empty(), "{agent:?}");
            assert!(granted(agent, &all).is_empty(), "{agent:?}");
        }
        // No setting, no variable.
        for agent in [
            Some(&AgentType::ClaudeCode),
            Some(&AgentType::Codex),
            Some(&AgentType::OpenCode),
            None::<&AgentType>,
        ] {
            assert!(placeholders(agent, &none, 0).is_empty(), "{agent:?}");
            assert!(granted(agent, &none).is_empty(), "{agent:?}");
        }
        let only_anthropic = settings(&[("anthropic_key_secret", "s/a/k")]);
        assert!(placeholders(Some(&AgentType::Codex), &only_anthropic, 0).is_empty());
        assert_eq!(
            placeholders(Some(&AgentType::OpenCode), &only_anthropic, 0).len(),
            1
        );

        // git: every agent, a shell included, gets GH_TOKEN and one header per host.
        let git = settings(&[
            ("git_token_secret", "s/github"),
            ("git_hosts", "github.com, gitlab.example.com"),
        ]);
        for agent in [
            Some(&AgentType::ClaudeCode),
            Some(&AgentType::Pi),
            None::<&AgentType>,
        ] {
            let env = placeholders(agent, &git, 0);
            assert!(
                get(&env, "GH_TOKEN").is_some_and(|v| v.starts_with(GIT_PLACEHOLDER)),
                "{agent:?}"
            );
            assert_eq!(get(&env, "GIT_CONFIG_COUNT"), Some("2"), "{agent:?}");
            assert_eq!(
                get(&env, "GIT_CONFIG_KEY_0"),
                Some("http.https://github.com/.extraheader")
            );
            assert_eq!(
                get(&env, "GIT_CONFIG_KEY_1"),
                Some("http.https://gitlab.example.com/.extraheader")
            );
            for i in 0..2 {
                let value = get(&env, &format!("GIT_CONFIG_VALUE_{i}")).unwrap();
                let token = value.strip_prefix("Authorization: Basic ").expect(value);
                assert!(token.starts_with(GIT_PLACEHOLDER), "{value}");
            }
            assert_eq!(
                granted(agent, &git),
                vec![Credential::GitToken, Credential::GitBasic],
                "{agent:?}"
            );
        }
        // Numbered after the entries the environment already holds.
        let based = placeholders(None, &git, 3);
        assert_eq!(get(&based, "GIT_CONFIG_COUNT"), Some("5"));
        assert!(get(&based, "GIT_CONFIG_KEY_3").is_some());
        assert!(get(&based, "GIT_CONFIG_KEY_0").is_none());
        let mut env = vec![
            ("GIT_CONFIG_COUNT".to_string(), "1".to_string()),
            ("GIT_CONFIG_KEY_0".to_string(), "core.editor".to_string()),
            ("GIT_CONFIG_VALUE_0".to_string(), "vi".to_string()),
        ];
        add_placeholders(&mut env, Some(&AgentType::ClaudeCode), &git);
        assert_eq!(get(&env, "GIT_CONFIG_COUNT"), Some("3"));
        assert_eq!(get(&env, "GIT_CONFIG_KEY_0"), Some("core.editor"));
        assert_eq!(
            get(&env, "GIT_CONFIG_KEY_2"),
            Some("http.https://gitlab.example.com/.extraheader")
        );
        assert_eq!(
            env.iter().filter(|(k, _)| k == "GIT_CONFIG_COUNT").count(),
            1,
            "the count is replaced, not added twice"
        );
        // Review R11-8: a placement's environment, numbered from 0, joins a
        // respawned pane's own `GIT_CONFIG_*` entries after them.
        let mut placed = vec![("OTHER".to_string(), "x".to_string())];
        add_placeholders(&mut placed, Some(&AgentType::ClaudeCode), &git);
        let mut spawn_env = vec![
            ("GIT_CONFIG_COUNT".to_string(), "1".to_string()),
            ("GIT_CONFIG_KEY_0".to_string(), "core.editor".to_string()),
            ("GIT_CONFIG_VALUE_0".to_string(), "vi".to_string()),
        ];
        merge_placement_env(&mut spawn_env, placed.clone());
        assert_eq!(get(&spawn_env, "GIT_CONFIG_COUNT"), Some("3"));
        assert_eq!(get(&spawn_env, "GIT_CONFIG_KEY_0"), Some("core.editor"));
        assert_eq!(get(&spawn_env, "GIT_CONFIG_VALUE_0"), Some("vi"));
        assert_eq!(
            get(&spawn_env, "GIT_CONFIG_KEY_2"),
            Some("http.https://gitlab.example.com/.extraheader")
        );
        assert_eq!(get(&spawn_env, "OTHER"), Some("x"));
        assert_eq!(
            spawn_env
                .iter()
                .filter(|(k, _)| k == "GIT_CONFIG_COUNT" || k == "GIT_CONFIG_KEY_0")
                .count(),
            2,
            "nothing of the pane's own is shadowed"
        );
        let mut bare = Vec::new();
        merge_placement_env(&mut bare, placed.clone());
        assert_eq!(
            bare, placed,
            "with no entries of its own, appended as placed"
        );

        // The default git host, and where each credential is injected.
        let git_default = settings(&[("git_token_secret", "s/github")]);
        assert_eq!(git_hosts(&git_default), vec!["github.com".to_string()]);
        assert_eq!(
            Credential::GitBasic.hosts(&git),
            vec!["github.com".to_string(), "gitlab.example.com".to_string()]
        );
        assert_eq!(
            Credential::GitToken.hosts(&git),
            vec!["api.github.com".to_string()]
        );
        assert_eq!(
            Credential::GitBasic.secret(&git).as_deref(),
            Some("s/github/basic")
        );
        assert_eq!(
            Credential::GitToken.secret(&git).as_deref(),
            Some("s/github/token")
        );
        assert_eq!(
            Credential::OpenAiKey.secret(&all).as_deref(),
            Some("s/openai/api-key")
        );
        assert_eq!(
            (
                Credential::OpenAiKey.header(),
                Credential::OpenAiKey.prefix()
            ),
            ("authorization", "Bearer ")
        );
        assert_eq!(
            (
                Credential::AnthropicKey.header(),
                Credential::AnthropicKey.prefix()
            ),
            ("x-api-key", "")
        );

        // Placeholders are fresh each time and say what they are.
        let a = placeholder(Credential::AnthropicKey);
        assert!(a.starts_with(ANTHROPIC_PLACEHOLDER) && a.len() > ANTHROPIC_PLACEHOLDER.len());
        assert_ne!(a, placeholder(Credential::AnthropicKey));
        assert!(is_placeholder(&a));
        assert!(is_placeholder(&placeholder(Credential::OpenAiKey)));
        assert!(is_placeholder(&placeholder(Credential::GitToken)));
        assert!(!is_placeholder("sk-ant-api03-real"));
        assert!(!is_placeholder("sk-proj-real"));
    }

    /// Scenario: Start from an environment Substrate placement filled with placeholders, beside a person's own values, and strip it as the deck does when a role moves back to this machine. Every placeholder, the `GIT_CONFIG_*` header entries among them, is removed by its prefix, and the person's real key and their own git config stay.
    #[spec("substrate/creds/002")]
    #[test]
    fn creds_002_strip_removes_every_placeholder_by_prefix() {
        let all = settings(&[
            ("anthropic_key_secret", "s/anthropic/api-key"),
            ("openai_key_secret", "s/openai/api-key"),
            ("git_token_secret", "s/github"),
        ]);
        // The bug this fixes: a placeholder written once, then stripped with
        // a second, freshly generated placeholder to compare against.
        let mut env = vec![("PATH".to_string(), "/usr/bin".to_string())];
        add_placeholders(&mut env, Some(&AgentType::OpenCode), &all);
        assert!(get(&env, "ANTHROPIC_API_KEY").is_some());
        strip_placeholders(&mut env);
        assert_eq!(env, vec![("PATH".to_string(), "/usr/bin".to_string())]);

        // A person's own values stay, their git config included.
        let mut env = vec![
            (
                "ANTHROPIC_API_KEY".to_string(),
                "sk-ant-api03-mine".to_string(),
            ),
            ("GIT_CONFIG_COUNT".to_string(), "1".to_string()),
            ("GIT_CONFIG_KEY_0".to_string(), "core.editor".to_string()),
            ("GIT_CONFIG_VALUE_0".to_string(), "vi".to_string()),
        ];
        let before = env.clone();
        add_placeholders(&mut env, Some(&AgentType::Codex), &all);
        assert_ne!(env, before);
        strip_placeholders(&mut env);
        assert_eq!(env, before);

        // Codex's and gh's variables, each on its own.
        for (key, value) in [
            ("CODEX_API_KEY", placeholder(Credential::OpenAiKey)),
            ("OPENAI_API_KEY", placeholder(Credential::OpenAiKey)),
            ("GH_TOKEN", placeholder(Credential::GitToken)),
            ("ANTHROPIC_API_KEY", placeholder(Credential::AnthropicKey)),
        ] {
            let mut env = vec![(key.to_string(), value)];
            strip_placeholders(&mut env);
            assert!(env.is_empty(), "{key}");
        }
        let mut real = vec![("GH_TOKEN".to_string(), "ghp_real".to_string())];
        strip_placeholders(&mut real);
        assert_eq!(real.len(), 1, "a real token stays");
    }

    /// Scenario: Work out what each agent is started with when the deck names an Anthropic key and a Claude subscription token, for each `claude_sign_in`. With `subscription`, Claude Code gets a placeholder `CLAUDE_CODE_OAUTH_TOKEN` and no `ANTHROPIC_API_KEY`, and OpenCode still gets the API key; with `api_key` or unset, the token is never given; a subscription with no token Secret gives Claude Code nothing rather than the key; and the token's placeholder is stripped by its prefix while a person's own token stays.
    #[spec("substrate/creds/008")]
    #[test]
    fn creds_008_claude_code_signs_in_with_exactly_one_credential() {
        let both = [
            ("anthropic_key_secret", "s/anthropic/api-key"),
            ("claude_token_secret", "s/claude/token"),
        ];
        let subscription = settings(&[both[0], both[1], ("claude_sign_in", "subscription")]);
        let claude = Some(&AgentType::ClaudeCode);
        let opencode = Some(&AgentType::OpenCode);

        assert_eq!(
            granted(claude, &subscription),
            vec![Credential::ClaudeToken]
        );
        let env = placeholders(claude, &subscription, 0);
        assert!(
            get(&env, "CLAUDE_CODE_OAUTH_TOKEN")
                .is_some_and(|v| v.starts_with(CLAUDE_TOKEN_PLACEHOLDER)),
            "{env:?}"
        );
        assert_eq!(
            get(&env, "ANTHROPIC_API_KEY"),
            None,
            "never both: the key wins"
        );
        // OpenCode keeps the API key, and never reads the token.
        assert_eq!(
            granted(opencode, &subscription),
            vec![Credential::AnthropicKey]
        );
        let env = placeholders(opencode, &subscription, 0);
        assert!(get(&env, "ANTHROPIC_API_KEY").is_some());
        assert_eq!(get(&env, "CLAUDE_CODE_OAUTH_TOKEN"), None);
        for agent in [Some(&AgentType::Codex), Some(&AgentType::Pi), None] {
            assert!(
                !granted(agent, &subscription).contains(&Credential::ClaudeToken),
                "{agent:?}"
            );
        }

        // api_key, said or left unset, ignores the token Secret.
        for sign_in in [None, Some("api_key"), Some("API_KEY")] {
            let mut pairs = both.to_vec();
            pairs.extend(sign_in.map(|v| ("claude_sign_in", v)));
            let s = settings(&pairs);
            assert_eq!(
                granted(claude, &s),
                vec![Credential::AnthropicKey],
                "{sign_in:?}"
            );
            let env = placeholders(claude, &s, 0);
            assert_eq!(get(&env, "CLAUDE_CODE_OAUTH_TOKEN"), None, "{sign_in:?}");
        }

        // A subscription without its Secret: no fallback to the key.
        let no_token = settings(&[both[0], ("claude_sign_in", "subscription")]);
        assert!(granted(claude, &no_token).is_empty());
        assert!(placeholders(claude, &no_token, 0).is_empty());
        assert_eq!(granted(opencode, &no_token), vec![Credential::AnthropicKey]);

        // Where the token goes, and how.
        let token = Credential::ClaudeToken;
        assert_eq!(
            (token.header(), token.prefix()),
            ("authorization", "Bearer ")
        );
        assert_eq!(token.hosts(&subscription), vec![ANTHROPIC_HOST.to_string()]);
        assert_eq!(
            token.secret(&subscription).as_deref(),
            Some("s/claude/token")
        );
        assert_eq!(token.setting(), "claude_token_secret");

        // The access a change of sign-in is compared by carries the choice,
        // so switching it rewrites the policy and the placeholders together.
        let api = settings(&both);
        assert_ne!(Access::of(claude, &api), Access::of(claude, &subscription));
        let mut placed = SubstrateSettings::default();
        Access::of(claude, &subscription).place_in(&mut placed);
        assert_eq!(placed.claude_sign_in.as_deref(), Some("subscription"));
        assert_eq!(
            placed.claude_token_secret.as_deref(),
            Some("s/claude/token")
        );

        // The placeholder says what it is, is not an issued token's shape,
        // and is stripped by its prefix; a person's own token stays.
        let p = placeholder(token);
        assert!(is_placeholder(&p) && !p.starts_with("sk-ant-oat01-"), "{p}");
        assert!(!is_placeholder("sk-ant-oat01-mine"));
        let mut env = vec![("PATH".to_string(), "/usr/bin".to_string())];
        add_placeholders(&mut env, claude, &subscription);
        strip_placeholders(&mut env);
        assert_eq!(env, vec![("PATH".to_string(), "/usr/bin".to_string())]);
        let mut own = vec![(
            "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            "sk-ant-oat01-mine".to_string(),
        )];
        strip_placeholders(&mut own);
        assert_eq!(own.len(), 1, "a person's own token stays");
        assert!(placeholders_are_for(
            &placeholders(claude, &subscription, 0),
            claude,
            &subscription
        ));
        assert!(!placeholders_are_for(
            &placeholders(claude, &api, 0),
            claude,
            &subscription
        ));
    }
}
