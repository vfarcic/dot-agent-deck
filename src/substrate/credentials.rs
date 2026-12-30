//! PRD #2662 M5a: the credentials an agent in Substrate is given, as data.
//!
//! An agent in an actor never holds a credential. It holds a **placeholder**
//! in the variable its CLI reads, sends it in the header its provider
//! expects, and Substrate's egress gateway replaces that header with the
//! value of a Kubernetes Secret the deck's credentials list names
//! ([`super::credential_list`]). So a snapshot of
//! the actor holds no credential either.
//!
//! | Row of the list | Host | Header | Agents and variables |
//! | --- | --- | --- | --- |
//! | `anthropic` | `api.anthropic.com` | `x-api-key` | OpenCode, Pi, and Claude Code when no `claude-subscription` row is listed: `ANTHROPIC_API_KEY` |
//! | `claude-subscription` | `api.anthropic.com` | `authorization: Bearer` | Claude Code: `CLAUDE_CODE_OAUTH_TOKEN` |
//! | `openai` | `api.openai.com` | `authorization: Bearer` | Codex: `CODEX_API_KEY`; OpenCode and Pi: `OPENAI_API_KEY` |
//! | `git:<host>` (key `basic`) | `<host>` | `authorization: Basic` | every agent, through `GIT_CONFIG_*` |
//! | `git:github.com` (key `token`) | `api.github.com` | `authorization: token` | every agent: `GH_TOKEN` |
//! | `custom:<host>` | `<host>` | the row's, `authorization: Bearer` by default | every agent: the row's variable |
//!
//! Claude Code is given exactly one of its two credentials (PRD #2662 MD1):
//! given both variables it sends the API key and not the token, measured on
//! Claude Code 2.1.346, so with both rows the subscription decides and the
//! key is left to OpenCode and Pi.
//!
//! Each placeholder starts with its kind's prefix ([`ANTHROPIC_PLACEHOLDER`],
//! [`CLAUDE_TOKEN_PLACEHOLDER`], [`OPENAI_PLACEHOLDER`], [`GIT_PLACEHOLDER`],
//! [`CUSTOM_PLACEHOLDER`]),
//! which is how
//! [`strip_placeholders`] takes them out of an environment again when a
//! restarted agent signs in with something else (design finding 8: a fresh random value never
//! equals the one the agent was given, so matching the value missed).
//!
//! Pure: nothing here reads a Secret, the cluster or the process.

use super::credential_list::{CredentialFor, CredentialList, Custom};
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
/// The prefix of every custom row's placeholder. Its variable can have any
/// name, so the prefix alone says a value is one ([`holds_placeholder`]).
pub const CUSTOM_PLACEHOLDER: &str = "dad-custom-placeholder-";

/// Anthropic's API, where the Anthropic key is injected.
pub const ANTHROPIC_HOST: &str = "api.anthropic.com";
/// OpenAI's API, where the OpenAI key is injected.
pub const OPENAI_HOST: &str = "api.openai.com";
/// GitHub's API, where `gh`'s token is injected.
pub const GITHUB_API_HOST: &str = "api.github.com";
/// GitHub's git host, whose row gives `gh` its token too.
pub const GITHUB_HOST: &str = "github.com";

/// The key in a git row's Secret holding the ready-made HTTP Basic
/// value git sends (`base64("x-access-token:<token>")` for GitHub).
pub const GIT_BASIC_KEY: &str = "basic";
/// The key in the `git:github.com` row's Secret holding the raw token `gh`
/// sends.
pub const GIT_TOKEN_KEY: &str = "token";

/// The variables the kinds other than a custom row put a placeholder in.
const PLACEHOLDER_VARS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "GH_TOKEN",
];

/// A credential the deck can give an agent through the gateway.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Credential {
    /// The Anthropic API key.
    AnthropicKey,
    /// PRD #2662 MD1: a Claude subscription token, for Claude Code.
    ClaudeToken,
    /// The OpenAI API key.
    OpenAiKey,
    /// git's HTTP Basic value ([`GIT_BASIC_KEY`]).
    GitBasic,
    /// `gh`'s token ([`GIT_TOKEN_KEY`]).
    GitToken,
    /// Any other key, sent as its row says.
    Custom(Custom),
}

impl Credential {
    /// The header the gateway replaces, lowercase.
    pub fn header(&self) -> &str {
        match self {
            Credential::Custom(sent) => &sent.header,
            Credential::AnthropicKey => "x-api-key",
            Credential::ClaudeToken
            | Credential::OpenAiKey
            | Credential::GitBasic
            | Credential::GitToken => "authorization",
        }
    }

    /// What the gateway writes before the Secret's value.
    pub fn prefix(&self) -> &str {
        match self {
            Credential::Custom(sent) => &sent.prefix,
            Credential::AnthropicKey => "",
            Credential::ClaudeToken | Credential::OpenAiKey => "Bearer ",
            Credential::GitBasic => "Basic ",
            Credential::GitToken => "token ",
        }
    }

    /// Its placeholders' prefix.
    pub fn placeholder_prefix(&self) -> &'static str {
        match self {
            Credential::Custom(_) => CUSTOM_PLACEHOLDER,
            Credential::AnthropicKey => ANTHROPIC_PLACEHOLDER,
            Credential::ClaudeToken => CLAUDE_TOKEN_PLACEHOLDER,
            Credential::OpenAiKey => OPENAI_PLACEHOLDER,
            Credential::GitBasic | Credential::GitToken => GIT_PLACEHOLDER,
        }
    }

    /// The variables `agent` reads this credential from; empty when the
    /// agent does not use it (git's goes through `GIT_CONFIG_*`, written by
    /// [`placeholders_of`]).
    pub fn vars(&self, agent: Option<&AgentType>) -> Vec<&str> {
        match (self, agent) {
            (Credential::Custom(sent), _) => vec![&sent.env],
            (
                Credential::AnthropicKey,
                Some(AgentType::ClaudeCode | AgentType::OpenCode | AgentType::Pi),
            ) => vec!["ANTHROPIC_API_KEY"],
            (Credential::ClaudeToken, Some(AgentType::ClaudeCode)) => {
                vec!["CLAUDE_CODE_OAUTH_TOKEN"]
            }
            (Credential::OpenAiKey, Some(AgentType::Codex)) => vec!["CODEX_API_KEY"],
            (Credential::OpenAiKey, Some(AgentType::OpenCode | AgentType::Pi)) => {
                vec!["OPENAI_API_KEY"]
            }
            (Credential::GitToken, _) => vec!["GH_TOKEN"],
            _ => Vec::new(),
        }
    }
}

/// One credential on the one host it is sent to: the gateway puts the value
/// of `secret` (`namespace/secret/key`) in the credential's header there, and
/// nowhere else.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Grant {
    pub credential: Credential,
    pub host: String,
    pub secret: String,
}

impl Grant {
    /// Whether its shape is one [`granted`] makes: the credential goes to
    /// its own host and names a Secret with a reference's syntax. Checked on
    /// one read back from the deck's actor map ([`super::cluster_state`]).
    /// It does not check that the deck issued this grant to this agent, that
    /// its Secret is on any install list, or that a git grant names the key
    /// [`granted`] would: the actor map is trusted state, readable and
    /// writable by the deck's user alone, and whoever can write it can act
    /// as the deck already.
    pub fn is_sound(&self) -> bool {
        let host = self.host.as_str();
        let own_host = match &self.credential {
            Credential::AnthropicKey | Credential::ClaudeToken => host == ANTHROPIC_HOST,
            Credential::OpenAiKey => host == OPENAI_HOST,
            Credential::GitToken => host == GITHUB_API_HOST,
            Credential::GitBasic => super::credential_list::git_host(host).is_ok(),
            Credential::Custom(sent) => {
                super::credential_list::one_host("", host).is_ok() && sent.check().is_ok()
            }
        };
        own_host && super::settings::validate_secret_ref(&self.secret).is_ok()
    }
}

/// What one agent signs in with through the gateway. Its egress policy is
/// written from this, and so are the placeholders in its environment, so the
/// two change together (Qodo 4896924938).
pub type Access = Vec<Grant>;

/// What a row for `purpose` sends: each credential, on the one host it goes
/// to. `gh` speaks to GitHub alone, so only github.com's row sends a token.
pub(super) fn sent(purpose: &CredentialFor) -> Vec<(Credential, String)> {
    let one = |credential, host: &str| (credential, host.to_string());
    match purpose {
        CredentialFor::Anthropic => vec![one(Credential::AnthropicKey, ANTHROPIC_HOST)],
        CredentialFor::ClaudeSubscription => vec![one(Credential::ClaudeToken, ANTHROPIC_HOST)],
        CredentialFor::OpenAi => vec![one(Credential::OpenAiKey, OPENAI_HOST)],
        CredentialFor::Git(host) if host == GITHUB_HOST => vec![
            one(Credential::GitToken, GITHUB_API_HOST),
            one(Credential::GitBasic, host),
        ],
        CredentialFor::Git(host) => vec![one(Credential::GitBasic, host)],
        CredentialFor::Custom(host, sent) => vec![one(Credential::Custom(sent.clone()), host)],
    }
}

/// Every variable some agent reads `credential` from.
pub(super) fn all_vars(credential: &Credential) -> Vec<&str> {
    crate::agent_registry::ALL
        .iter()
        .flat_map(|spec| credential.vars(Some(&spec.agent_type)))
        .collect()
}

/// What `list` gives `agent`: the rows it reads, each on its own host. Claude
/// Code gets one of its two, the subscription when that row is listed.
pub fn granted(agent: Option<&AgentType>, list: &CredentialList) -> Access {
    let subscription = agent == Some(&AgentType::ClaudeCode)
        && list.secret(&CredentialFor::ClaudeSubscription).is_some();
    let mut grants = Access::new();
    for row in list.rows() {
        for (credential, host) in sent(&row.purpose) {
            let secret = match &credential {
                Credential::GitBasic => format!("{}/{GIT_BASIC_KEY}", row.secret),
                Credential::GitToken => format!("{}/{GIT_TOKEN_KEY}", row.secret),
                Credential::AnthropicKey if subscription => continue,
                other if other.vars(agent).is_empty() => continue,
                _ => row.secret.clone(),
            };
            grants.push(Grant {
                credential,
                host,
                secret,
            });
        }
    }
    grants
}

/// A fresh placeholder of `credential`'s kind. Not a secret.
pub fn placeholder(credential: &Credential) -> String {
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

/// The variables `agent` is started with for `access`, each holding a
/// placeholder; git's header comes as `GIT_CONFIG_*` entries numbered from
/// `git_config_base` (the count already in the environment).
fn placeholders_of(
    agent: Option<&AgentType>,
    access: &[Grant],
    git_config_base: usize,
) -> Vec<(String, String)> {
    let mut env = Vec::new();
    let mut n = git_config_base;
    for Grant {
        credential, host, ..
    } in access
    {
        for var in credential.vars(agent) {
            env.push((var.to_string(), placeholder(credential)));
        }
        if *credential == Credential::GitBasic {
            env.push((format!("GIT_CONFIG_KEY_{n}"), git_header_key(host)));
            env.push((
                format!("GIT_CONFIG_VALUE_{n}"),
                format!("{GIT_HEADER_VALUE_PREFIX}{}", placeholder(credential)),
            ));
            n += 1;
        }
    }
    if n > git_config_base {
        env.push(("GIT_CONFIG_COUNT".to_string(), n.to_string()));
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

/// Add to `env` the placeholders `agent` reads for `list`.
pub fn add_placeholders(
    env: &mut Vec<(String, String)>,
    agent: Option<&AgentType>,
    list: &CredentialList,
) {
    add_placeholders_of(env, agent, &granted(agent, list));
}

/// Add [`placeholders_of`] to `env`, after any `GIT_CONFIG_*` entries it holds.
pub(super) fn add_placeholders_of(
    env: &mut Vec<(String, String)>,
    agent: Option<&AgentType>,
    access: &[Grant],
) {
    let mut added = placeholders_of(agent, access, git_config_count(env));
    // The count replaces the one already there, in its place.
    if let Some(at) = added.iter().position(|(k, _)| k == "GIT_CONFIG_COUNT")
        && env.iter().any(|(k, _)| k == "GIT_CONFIG_COUNT")
    {
        let (_, count) = added.remove(at);
        set_git_config_count(env, &count);
    }
    env.extend(added);
}

/// Whether `value` is a placeholder this deck writes.
pub fn is_placeholder(value: &str) -> bool {
    [
        ANTHROPIC_PLACEHOLDER,
        CLAUDE_TOKEN_PLACEHOLDER,
        OPENAI_PLACEHOLDER,
        GIT_PLACEHOLDER,
        CUSTOM_PLACEHOLDER,
    ]
    .iter()
    .any(|prefix| value.starts_with(prefix))
}

/// Whether the deck put a placeholder in the variable `name`, which holds
/// `value`.
pub fn holds_placeholder(name: &str, value: &str) -> bool {
    value.starts_with(CUSTOM_PLACEHOLDER)
        || (PLACEHOLDER_VARS.contains(&name) && is_placeholder(value))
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
    env.retain(|(k, v)| !holds_placeholder(k, v));
}

/// Whether the placeholders in `env` are under the variables `agent` reads
/// the credentials of `list` from. Two agents can be granted the same
/// credential and read it from different variables (Codex and OpenCode, the
/// OpenAI key), so this is asked beside whether [`Access`] changed (audit
/// A18-2).
pub fn placeholders_are_for(
    env: &[(String, String)],
    agent: Option<&AgentType>,
    list: &CredentialList,
) -> bool {
    let mut held: Vec<&str> = env
        .iter()
        .filter(|(k, v)| holds_placeholder(k, v))
        .map(|(k, _)| k.as_str())
        .collect();
    let grants = granted(agent, list);
    let mut reads: Vec<&str> = grants
        .iter()
        .flat_map(|grant| grant.credential.vars(agent))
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

#[cfg(test)]
mod tests {
    use super::super::credential_list::listed;
    use super::*;

    fn placeholders(
        agent: Option<&AgentType>,
        list: &CredentialList,
        git_config_base: usize,
    ) -> Vec<(String, String)> {
        placeholders_of(agent, &granted(agent, list), git_config_base)
    }
    use spec::spec;

    /// The credentials `list` gives `agent`.
    fn kinds(agent: Option<&AgentType>, list: &CredentialList) -> Vec<Credential> {
        granted(agent, list)
            .iter()
            .map(|g| g.credential.clone())
            .collect()
    }

    fn get<'a>(env: &'a [(String, String)], key: &str) -> Option<&'a str> {
        env.iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// Scenario: Work out the variables each agent is started with in Substrate for different credentials lists. Claude Code gets a placeholder Anthropic key, Codex a placeholder `CODEX_API_KEY`, OpenCode and Pi both providers' placeholders, every agent a placeholder `GH_TOKEN` and a `GIT_CONFIG_*` header per git host when the list has one, and nobody gets anything that is not listed.
    #[spec("substrate/creds/001")]
    #[test]
    fn creds_001_each_agent_gets_the_placeholders_it_reads() {
        let all = listed(&[
            ("anthropic", "s/anthropic/api-key"),
            ("openai", "s/openai/api-key"),
        ]);
        let none = CredentialList::default();

        let claude = placeholders(Some(&AgentType::ClaudeCode), &all, 0);
        assert!(
            get(&claude, "ANTHROPIC_API_KEY").is_some_and(|v| v.starts_with(ANTHROPIC_PLACEHOLDER))
        );
        assert_eq!(get(&claude, "OPENAI_API_KEY"), None);
        assert_eq!(get(&claude, "CODEX_API_KEY"), None);
        assert_eq!(
            get(&claude, "CLAUDE_CODE_OAUTH_TOKEN"),
            None,
            "no subscription is listed"
        );
        assert_eq!(
            kinds(Some(&AgentType::ClaudeCode), &all),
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
            kinds(Some(&AgentType::Codex), &all),
            vec![Credential::OpenAiKey]
        );

        for agent in [AgentType::OpenCode, AgentType::Pi] {
            let env = placeholders(Some(&agent), &all, 0);
            for (name, prefix) in [
                ("ANTHROPIC_API_KEY", ANTHROPIC_PLACEHOLDER),
                ("OPENAI_API_KEY", OPENAI_PLACEHOLDER),
            ] {
                assert!(
                    get(&env, name).is_some_and(|v| v.starts_with(prefix)),
                    "{agent:?}: {env:?}"
                );
            }
            assert_eq!(
                kinds(Some(&agent), &all),
                vec![Credential::AnthropicKey, Credential::OpenAiKey]
            );
        }

        // Antigravity reads neither provider's key, and a shell gets none.
        for agent in [Some(&AgentType::Antigravity), None::<&AgentType>] {
            assert!(placeholders(agent, &all, 0).is_empty(), "{agent:?}");
            assert!(granted(agent, &all).is_empty(), "{agent:?}");
        }
        // Nothing listed, no variable.
        for agent in [
            Some(&AgentType::ClaudeCode),
            Some(&AgentType::Codex),
            Some(&AgentType::OpenCode),
            None::<&AgentType>,
        ] {
            assert!(placeholders(agent, &none, 0).is_empty(), "{agent:?}");
            assert!(granted(agent, &none).is_empty(), "{agent:?}");
        }
        let only_anthropic = listed(&[("anthropic", "s/a/k")]);
        assert!(placeholders(Some(&AgentType::Codex), &only_anthropic, 0).is_empty());
        assert_eq!(
            placeholders(Some(&AgentType::OpenCode), &only_anthropic, 0).len(),
            1
        );

        // git: every agent, a shell included, gets GH_TOKEN and one header per host.
        let git = listed(&[
            ("git:github.com", "s/github"),
            ("git:gitlab.example.com", "s/gitlab"),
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
                kinds(agent, &git),
                [
                    Credential::GitToken,
                    Credential::GitBasic,
                    Credential::GitBasic
                ],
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
        let a = placeholder(&Credential::AnthropicKey);
        assert!(a.starts_with(ANTHROPIC_PLACEHOLDER) && a.len() > ANTHROPIC_PLACEHOLDER.len());
        assert_ne!(a, placeholder(&Credential::AnthropicKey));
        assert!(is_placeholder(&a));
        assert!(is_placeholder(&placeholder(&Credential::OpenAiKey)));
        assert!(is_placeholder(&placeholder(&Credential::GitToken)));
        assert!(!is_placeholder("sk-ant-api03-real"));
        assert!(!is_placeholder("sk-proj-real"));
    }

    /// Scenario: Start from an environment Substrate placement filled with placeholders, beside a person's own values, and strip it as the deck does before it fills a restarted agent's again. Every placeholder, the `GIT_CONFIG_*` header entries among them, is removed by its prefix, and the person's real key and their own git config stay.
    #[spec("substrate/creds/002")]
    #[test]
    fn creds_002_strip_removes_every_placeholder_by_prefix() {
        let all = listed(&[
            ("anthropic", "s/anthropic/api-key"),
            ("openai", "s/openai/api-key"),
            ("git:github.com", "s/github"),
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
            ("CODEX_API_KEY", placeholder(&Credential::OpenAiKey)),
            ("OPENAI_API_KEY", placeholder(&Credential::OpenAiKey)),
            ("GH_TOKEN", placeholder(&Credential::GitToken)),
            ("ANTHROPIC_API_KEY", placeholder(&Credential::AnthropicKey)),
        ] {
            let mut env = vec![(key.to_string(), value)];
            strip_placeholders(&mut env);
            assert!(env.is_empty(), "{key}");
        }
        let mut real = vec![("GH_TOKEN".to_string(), "ghp_real".to_string())];
        strip_placeholders(&mut real);
        assert_eq!(real.len(), 1, "a real token stays");
    }

    /// Scenario: Work out what each agent is started with when the list has an Anthropic key and a Claude subscription. With both, Claude Code gets a placeholder `CLAUDE_CODE_OAUTH_TOKEN` and no `ANTHROPIC_API_KEY`, and OpenCode and Pi still get the API key; with the key alone both get the key; with the subscription alone OpenCode gets nothing; and the token's placeholder is stripped by its prefix while a person's own token stays.
    #[spec("substrate/creds/008")]
    #[test]
    fn creds_008_claude_code_signs_in_with_exactly_one_credential() {
        let key = ("anthropic", "s/anthropic/api-key");
        let token = ("claude-subscription", "s/claude/token");
        let claude = Some(&AgentType::ClaudeCode);
        let opencode = Some(&AgentType::OpenCode);
        for both in [listed(&[key, token]), listed(&[token, key])] {
            assert_eq!(
                granted(claude, &both),
                [Grant {
                    credential: Credential::ClaudeToken,
                    host: ANTHROPIC_HOST.into(),
                    secret: "s/claude/token".into(),
                }]
            );
            let env = placeholders(claude, &both, 0);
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
            assert_eq!(kinds(opencode, &both), [Credential::AnthropicKey]);
            let env = placeholders(opencode, &both, 0);
            assert!(get(&env, "ANTHROPIC_API_KEY").is_some());
            assert_eq!(get(&env, "CLAUDE_CODE_OAUTH_TOKEN"), None);
            assert_eq!(
                kinds(Some(&AgentType::Pi), &both),
                [Credential::AnthropicKey]
            );
            for agent in [Some(&AgentType::Codex), None] {
                assert!(granted(agent, &both).is_empty(), "{agent:?}");
            }
        }
        let api = listed(&[key]);
        assert_eq!(kinds(claude, &api), [Credential::AnthropicKey]);
        assert_eq!(kinds(opencode, &api), [Credential::AnthropicKey]);
        let subscription = listed(&[token]);
        assert_eq!(kinds(claude, &subscription), [Credential::ClaudeToken]);
        assert!(granted(opencode, &subscription).is_empty());

        // How the token is sent, beside the key's own header.
        let sent = Credential::ClaudeToken;
        assert_eq!((sent.header(), sent.prefix()), ("authorization", "Bearer "));

        // The placeholder says what it is, is not an issued token's shape,
        // and is stripped by its prefix; a person's own token stays.
        let p = placeholder(&sent);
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

    /// Scenario: A list holds two custom rows, one with the default header and one with its own and no prefix, and every kind of agent, a shell included, starts with it. Each variable holds a placeholder, the only thing about the key that reaches the sandbox; the agent may reach both hosts, whose policy rules carry the row's header, prefix and Secret; and a restart takes the placeholders out again and leaves a person's own value.
    #[spec("substrate/creds/024")]
    #[test]
    fn creds_024_a_custom_credential_is_a_placeholder_and_the_header_its_row_names() {
        use super::super::{actor_env, egress};
        let list = listed(&[
            (
                "custom:openrouter.ai",
                "s/openrouter/key,env=OPENROUTER_API_KEY",
            ),
            (
                "custom:me.openai.azure.com",
                "s/azure/key,header=Api-Key,prefix=,env=AZURE_OPENAI_API_KEY",
            ),
        ]);
        for agent in [
            Some(&AgentType::ClaudeCode),
            Some(&AgentType::OpenCode),
            Some(&AgentType::Pi),
            None,
        ] {
            let mut env = vec![("PATH".to_string(), "/usr/bin".to_string())];
            add_placeholders(&mut env, agent, &list);
            assert!(placeholders_are_for(&env, agent, &list), "{agent:?}");
            let sent = actor_env::for_actor(&env);
            let names: Vec<&str> = sent.iter().map(|(name, _)| name.as_str()).collect();
            assert_eq!(names, ["OPENROUTER_API_KEY", "AZURE_OPENAI_API_KEY"]);
            assert!(sent.iter().all(|(_, v)| v.starts_with(CUSTOM_PLACEHOLDER)));
            strip_placeholders(&mut env);
            assert_eq!(env, [("PATH".to_string(), "/usr/bin".to_string())]);

            let credentials = granted(agent, &list);
            assert!(credentials.iter().all(Grant::is_sound));
            let settings = super::super::settings::SubstrateSettings::default();
            let policy = egress::policy(
                "deck-1",
                egress::Inputs {
                    settings: &settings,
                    credentials: &credentials,
                    agent: &[],
                },
            )
            .unwrap();
            let headers = |host: &str| -> Vec<(String, String, String)> {
                let rules = policy.rules.iter().filter_map(|rule| rule.https.as_ref());
                rules
                    .filter(|https| https.hostnames == [host])
                    .flat_map(|https| https.effects.iter())
                    .flat_map(|effects| effects.replace_headers.iter())
                    .map(|h| (h.header.clone(), h.prefix.clone(), h.credential_uri.clone()))
                    .collect()
            };
            let sent = |header: &str, prefix: &str, name: &str| {
                let uri = format!("ate-secret://k8s.io/default/s/{name}/key");
                vec![(header.to_string(), prefix.to_string(), uri)]
            };
            assert_eq!(
                headers("openrouter.ai"),
                sent("authorization", "Bearer ", "openrouter")
            );
            assert_eq!(headers("me.openai.azure.com"), sent("api-key", "", "azure"));
        }
        let mut own = vec![("OPENROUTER_API_KEY".to_string(), "my-own".to_string())];
        strip_placeholders(&mut own);
        assert_eq!(own.len(), 1);
    }
}
