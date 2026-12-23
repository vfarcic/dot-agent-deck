//! PRD #2662: the deck's connection to Agent Substrate, as the daemon stores
//! it in `substrate.toml` beside its own `config.toml`.
//!
//! The file belongs to the daemon: clients read and change it through the
//! attach protocol ([`crate::daemon_protocol::AttachRequest::GetSubstrateSettings`]
//! and [`crate::daemon_protocol::AttachRequest::SetSubstrateSetting`]), never by
//! editing it, so a deck on another machine is configured the same way as the
//! local one. It holds names and limits: **never key material**. How the deck
//! reaches the cluster is not here: the installation fixes it
//! ([`super::cluster_deck`]).
//!
//! ```toml
//! image = "registry.example.com/deck-agent@sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
//!
//! [size]
//! cpu = "2"
//! memory = "4Gi"
//! ```
//!
//! Neither has a built-in value: unset, the image is the one the deck was
//! installed with and the size the first default its installation chose
//! ([`Install::agent_image`], [`Install::default_size`]).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::cluster_deck::Install;

/// The file's name, beside the daemon's `config.toml`.
pub const SETTINGS_FILE: &str = "substrate.toml";

/// Every key a client may read or set, in the order `substrate show` prints
/// them.
pub const KEYS: &[&str] = &[
    "image",
    "anthropic_key_secret",
    "claude_sign_in",
    "claude_token_secret",
    "openai_key_secret",
    "git_token_secret",
    "git_hosts",
    "network.allow",
    "network.defaults",
    "size.cpu",
    "size.memory",
    "sleep_after",
];

/// One sentence per key, for `substrate show` and the clients' forms; the
/// keys the installation fixed ([`Install::entries`]) too.
pub fn describe(key: &str) -> &'static str {
    match key {
        "control_api" => {
            "The address (host:port) of Substrate's control API, as this deck's daemon reaches it."
        }
        "router" => {
            "The address (host:port) of Substrate's router (its CONNECT-TLS listener), as this deck's daemon reaches it."
        }
        "atespace" => "The atespace that holds this deck's agents, one per deck.",
        "agent_image" => {
            "The container image this deck's agents run in unless image names another, pinned by digest: the one the deck was installed with."
        }
        "image" => {
            "A project's own container image for this deck's agents, in place of agent_image, pinned by digest (name@sha256:…), as Substrate requires."
        }
        "anthropic_key_secret" => {
            "The Kubernetes Secret holding the Anthropic API key for OpenCode agents, and for Claude Code agents unless claude_sign_in is subscription, as namespace/secret/key. Substrate's gateway adds the key to the agent's requests to Anthropic; the agent itself never holds it."
        }
        "claude_sign_in" => {
            "How Claude Code agents in Substrate sign in to Anthropic: api_key uses anthropic_key_secret; subscription uses claude_token_secret, a token made with claude setup-token. OpenCode keeps anthropic_key_secret for Anthropic models. Applies from the next agent start. Default: api_key."
        }
        "claude_token_secret" => {
            "The Kubernetes Secret holding a Claude subscription token made with claude setup-token, as namespace/secret/key, for Claude Code agents when claude_sign_in is subscription. Substrate's gateway adds it to the agent's requests to Anthropic; the agent itself never holds it."
        }
        "openai_key_secret" => {
            "The Kubernetes Secret holding the OpenAI API key for Codex and OpenCode agents, as namespace/secret/key. Substrate's gateway adds the key to the agent's requests to OpenAI; the agent itself never holds it."
        }
        "git_token_secret" => {
            "The Kubernetes Secret holding a git token for every agent's git and gh, as namespace/secret. It holds two keys: basic, the value git sends (base64 of x-access-token:<token> for GitHub), and token, the token itself for gh. Substrate's gateway adds them to the agent's requests; the agent itself never holds them."
        }
        "git_hosts" => {
            "The git hosts the git token is sent to, comma-separated (github.com, gitlab.example.com). Default: github.com."
        }
        "network.allow" => {
            "Hosts every agent in Substrate may reach, comma-separated, beside the package registries: docs.example.com, *.internal.example.com (a * replaces one leftmost label)."
        }
        "network.defaults" => {
            "on lets every agent reach the common package registries and code hosts (npm, PyPI, crates.io, the Go proxy, GitHub, ghcr.io, Debian); off leaves only the credential and git hosts and network.allow. Default: on."
        }
        "size.cpu" => {
            "The CPU of each agent, in cores (2) or millicores (500m), unless its start names another: the deck's default, saved from its installation at its first start and changed only here."
        }
        "size.memory" => {
            "The memory of each agent (8Gi), unless its start names another: the deck's default, saved from its installation at its first start and changed only here."
        }
        "sleep_after" => {
            "How long an idle agent in Substrate waits, with nobody viewing it and no work queued for it, before the deck puts it to sleep (90s, 5m, 1h; at least 1m), or off to keep agents awake. Mail, typing in its pane or opening it wakes it."
        }
        _ => "",
    }
}

/// What the file holds. Every field is optional; [`Resolved`] applies the
/// defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubstrateSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anthropic_key_secret: Option<String>,
    /// PRD #2662 MD1: how Claude Code signs in, `api_key` or `subscription`
    /// ([`claude_sign_in`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_sign_in: Option<String>,
    /// PRD #2662 MD1: the Secret holding a Claude subscription token,
    /// `namespace/secret/key`, for Claude Code when `claude_sign_in` is
    /// `subscription`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_token_secret: Option<String>,
    /// PRD #2662 M5a: the OpenAI key's Secret, `namespace/secret/key`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openai_key_secret: Option<String>,
    /// PRD #2662 M5a: the git token's Secret, `namespace/secret`, with the
    /// keys `basic` and `token`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_token_secret: Option<String>,
    /// PRD #2662 M5a: the hosts git's token is sent to, comma-separated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_hosts: Option<String>,
    #[serde(default, skip_serializing_if = "SizeSettings::is_empty")]
    pub size: SizeSettings,
    /// PRD #2662 MD1 fix rounds 1 and 3: each setting whose saved value
    /// [`parse`] left unset because it does not validate, with why, in words
    /// that never repeat the value ([`validate_value`]). The values are never
    /// kept.
    #[serde(skip)]
    pub withheld: Vec<(String, String)>,
    /// PRD #2662 M5a: the `[network]` table.
    #[serde(default, skip_serializing_if = "NetworkSettings::is_empty")]
    pub network: NetworkSettings,
    /// PRD #2662 M4: how long an idle agent waits before it sleeps, or `off`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sleep_after: Option<String>,
}

/// The `[size]` table, and the size one start asks for
/// ([`crate::agent_pty::SpawnOptions::size`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SizeSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<String>,
}

/// PRD #2662 M5a: the `[network]` table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults: Option<String>,
}

impl NetworkSettings {
    fn is_empty(&self) -> bool {
        self.allow.is_none() && self.defaults.is_none()
    }
}

impl SizeSettings {
    fn is_empty(&self) -> bool {
        self.cpu.is_none() && self.memory.is_none()
    }
}

impl SubstrateSettings {
    /// The stored value of `key`, or `None` when it is unset or not a key.
    pub fn get(&self, key: &str) -> Option<&str> {
        match key {
            "image" => self.image.as_deref(),
            "anthropic_key_secret" => self.anthropic_key_secret.as_deref(),
            "claude_sign_in" => self.claude_sign_in.as_deref(),
            "claude_token_secret" => self.claude_token_secret.as_deref(),
            "openai_key_secret" => self.openai_key_secret.as_deref(),
            "git_token_secret" => self.git_token_secret.as_deref(),
            "git_hosts" => self.git_hosts.as_deref(),
            "network.allow" => self.network.allow.as_deref(),
            "network.defaults" => self.network.defaults.as_deref(),
            "size.cpu" => self.size.cpu.as_deref(),
            "size.memory" => self.size.memory.as_deref(),
            "sleep_after" => self.sleep_after.as_deref(),
            _ => None,
        }
    }

    fn slot(&mut self, key: &str) -> Option<&mut Option<String>> {
        Some(match key {
            "image" => &mut self.image,
            "anthropic_key_secret" => &mut self.anthropic_key_secret,
            "claude_sign_in" => &mut self.claude_sign_in,
            "claude_token_secret" => &mut self.claude_token_secret,
            "openai_key_secret" => &mut self.openai_key_secret,
            "git_token_secret" => &mut self.git_token_secret,
            "git_hosts" => &mut self.git_hosts,
            "network.allow" => &mut self.network.allow,
            "network.defaults" => &mut self.network.defaults,
            "size.cpu" => &mut self.size.cpu,
            "size.memory" => &mut self.size.memory,
            "sleep_after" => &mut self.sleep_after,
            _ => return None,
        })
    }

    /// Set `key` to `value` after [`validate_value`], or clear it when
    /// `value` is empty or only spaces. Answers why it was refused. A
    /// control or direction character is refused in the value as given,
    /// before it is trimmed (PRD #2662 M5c fix round 4, A4-1).
    pub fn apply(&mut self, key: &str, value: &str) -> Result<(), String> {
        hidden_characters_refused(value)?;
        let normalized = match value.trim() {
            "" => None,
            value => Some(validate_value(key, value)?),
        };
        let slot = self.slot(key).ok_or_else(|| unknown_key(key))?;
        *slot = normalized;
        // Review R2-L1: a value set again is the one the key holds now.
        self.withheld.retain(|(k, _)| k != key);
        Ok(())
    }

    /// Each saved value that [`validate_value`] refuses (a hand edit, or a
    /// newer deck's format), as `key: reason`. The reason never repeats the
    /// value, for any setting (MD1 fix round 3): a value that is not valid may
    /// be a credential typed into the wrong place.
    pub fn problems(&self) -> Vec<String> {
        self.problems_with(|_| true)
    }

    /// [`Self::problems`] of the keys `which` picks.
    fn problems_with(&self, which: impl Fn(&str) -> bool) -> Vec<String> {
        let stored = KEYS
            .iter()
            .filter_map(|key| Some((*key, validate_value(key, self.get(key)?).err()?)));
        self.withheld
            .iter()
            .map(|(key, why)| (key.as_str(), why.clone()))
            .chain(stored)
            .filter(|(key, _)| which(key))
            .map(|(key, why)| format!("{key}: {why}"))
            .collect()
    }

    /// Why no running agent's network or sign-in may be written from these
    /// settings, or `None` when they may: a saved value that decides either
    /// is not valid. It reads as unset, whose default may be wider than what
    /// the person meant (`network.defaults` off misspelled is on), so the
    /// agents keep what they have until it is corrected.
    pub fn access_refusal(&self) -> Option<String> {
        let problems = self.problems_with(decides_access);
        (!problems.is_empty()).then(|| {
            format!(
                "the Substrate settings need fixing first: {}",
                problems.join("; ")
            )
        })
    }

    /// Why this deck cannot start an agent with the settings as they stand,
    /// or `None` when they name everything a start needs.
    pub fn refusal(&self) -> Option<String> {
        let problems = self.problems();
        if !problems.is_empty() {
            return Some(format!(
                "the Substrate settings need fixing first: {}. Nothing was started.",
                problems.join("; ")
            ));
        }
        None
    }
}

/// Whether the setting `key` decides what agents may reach or what they sign
/// in with.
fn decides_access(key: &str) -> bool {
    key.starts_with("network.")
        || key.ends_with("_secret")
        || matches!(key, "git_hosts" | "claude_sign_in")
}

fn unknown_key(key: &str) -> String {
    format!(
        "unknown Substrate setting {key:?}; the settings are: {}",
        KEYS.join(", ")
    )
}

/// What a client is shown in place of a saved value that is withheld
/// ([`withholds`]).
pub const WITHHELD_VALUE: &str = "(not shown: the saved value is not valid)";

/// Whether `value`, saved as `key`, is withheld: it does not validate, for
/// any setting, a key added later included (MD1 fix round 3). The deck never
/// repeats such a value: a client shows the placeholder [`WITHHELD_VALUE`]
/// and the problem names the setting and why ([`SubstrateSettings::problems`]).
pub fn withholds(key: &str, value: &str) -> bool {
    validate_value(key, value).is_err()
}

/// PRD #2662 MD1 fix round 3: the tokens a person is likely to paste by
/// mistake, each by how it begins and the fewest characters, its prefix
/// included, the check takes for one. That minimum is no more than a real
/// token's length and below it for some kinds: Anthropic's keys and Claude's
/// subscription token (108 characters in real use, 80 here), OpenAI's
/// project, service-account and admin keys, GitHub's classic tokens (40) and
/// fine-grained tokens (93 in real use, 80 here), and GitLab's personal token
/// (26). A bare `sk-` is not on it: it begins ordinary names.
pub const CREDENTIAL_TOKENS: [(&str, usize); 11] = [
    ("sk-ant-", 80),
    ("sk-proj-", 50),
    ("sk-svcacct-", 50),
    ("sk-admin-", 50),
    ("ghp_", 40),
    ("gho_", 40),
    ("ghs_", 40),
    ("ghu_", 40),
    ("ghr_", 40),
    ("github_pat_", 80),
    ("glpat-", 26),
];

/// The longest prefix in [`CREDENTIAL_TOKENS`]: as much of a text's start as
/// [`is_credential_token_starting`] reads.
pub(crate) const CREDENTIAL_PREFIX_MAX: usize = {
    let (mut longest, mut at) = (0, 0);
    while at < CREDENTIAL_TOKENS.len() {
        if CREDENTIAL_TOKENS[at].0.len() > longest {
            longest = CREDENTIAL_TOKENS[at].0.len();
        }
        at += 1;
    }
    longest
};

/// [`is_credential_token`] for a text known to hold only the letters, digits,
/// `-` and `_` tokens are made of, from its length and its first characters:
/// `start` need hold no more than [`CREDENTIAL_PREFIX_MAX`] of them.
pub(crate) fn is_credential_token_starting(start: &[u8], len: usize) -> bool {
    CREDENTIAL_TOKENS
        .iter()
        .any(|(prefix, min)| len >= *min && start.starts_with(prefix.as_bytes()))
}

/// Whether `text` is, as a whole, a token of a kind [`CREDENTIAL_TOKENS`]
/// knows: it begins with one of its prefixes, is at least that prefix's
/// minimum length, and holds only the letters, digits, `-` and `_` tokens are made of.
pub(crate) fn is_credential_token(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && CREDENTIAL_TOKENS
            .iter()
            .any(|(prefix, min)| text.len() >= *min && text.starts_with(prefix))
}

/// PRD #2662 MD1 fix round 3: whether `value`, or one of its `/`-separated
/// parts, is as a whole a known token ([`is_credential_token`]). A part that
/// only begins with a token's prefix, or holds one inside a longer name, is
/// not. It is high-confidence, not complete: it is one more reason
/// [`validate_value`] refuses a value, and the deck repeats no invalid value
/// whether this recognises it or not.
pub fn looks_like_credential(value: &str) -> bool {
    value
        .split('/')
        .any(|part| is_credential_token(part.trim()))
}

/// Why a value shaped like a credential is refused, for a setting that does
/// not name a Secret. Never the value.
const LOOKS_LIKE_A_CREDENTIAL: &str = "it looks like a credential (a token or a key), which no Substrate setting holds: put the credential in a Kubernetes Secret and give the Secret's name in the setting for it";

/// PRD #2662 MD1: how Claude Code agents in Substrate sign in to Anthropic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClaudeSignIn {
    /// With the API key `anthropic_key_secret` names.
    #[default]
    ApiKey,
    /// With the subscription token `claude_token_secret` names.
    Subscription,
}

/// PRD #2662 MD1: `value` as a sign-in, or why it is refused.
pub fn parse_claude_sign_in(value: &str) -> Result<ClaudeSignIn, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "api_key" => Ok(ClaudeSignIn::ApiKey),
        "subscription" => Ok(ClaudeSignIn::Subscription),
        // MD1 fix round 1 (A1-2): never the value, which may be a token
        // pasted into the wrong setting.
        _ => Err("it takes api_key or subscription".into()),
    }
}

/// The word `claude_sign_in` stores for `sign_in`.
pub fn claude_sign_in_word(sign_in: ClaudeSignIn) -> &'static str {
    match sign_in {
        ClaudeSignIn::ApiKey => "api_key",
        ClaudeSignIn::Subscription => "subscription",
    }
}

/// PRD #2662 MD1: how Claude Code signs in, by `claude_sign_in`:
/// [`ClaudeSignIn::ApiKey`] when it is unset or not valid.
pub fn claude_sign_in(settings: &SubstrateSettings) -> ClaudeSignIn {
    settings
        .claude_sign_in
        .as_deref()
        .and_then(|v| parse_claude_sign_in(v).ok())
        .unwrap_or_default()
}

/// Why `value` is refused for holding a control or direction character: shown
/// escaped it is not the value, and stripped it can name something else.
pub(super) fn hidden_characters_refused(value: &str) -> Result<(), String> {
    if value.chars().any(char::is_control) {
        return Err("it contains a control character or a line break".into());
    }
    if value
        .chars()
        .any(crate::untrusted_text::is_bidi_format_char)
    {
        return Err("it contains a character that changes the direction of text".into());
    }
    Ok(())
}

/// `value`, trimmed by the caller, as `key` stores it, or why it is refused;
/// one with a control or direction character is (PRD #2662 M5c fix round 4,
/// A4-2). A stored value it refuses is treated as unset by [`resolve`].
pub fn validate_value(key: &str, value: &str) -> Result<String, String> {
    hidden_characters_refused(value)?;
    match key {
        // MD1 fix round 2 (A2-1): refused for every setting, in words that
        // never repeat it; a Secret reference and the sign-in say so in their
        // own words, which never repeat it either.
        _ if looks_like_credential(value)
            && KEYS.contains(&key)
            && !matches!(
                key,
                "anthropic_key_secret"
                    | "claude_token_secret"
                    | "openai_key_secret"
                    | "git_token_secret"
                    | "claude_sign_in"
            ) =>
        {
            Err(LOOKS_LIKE_A_CREDENTIAL.into())
        }
        "image" => validate_image(value).map(|()| value.to_string()),
        "anthropic_key_secret" | "openai_key_secret" | "claude_token_secret" => {
            validate_secret_ref(value).map(|()| value.to_string())
        }
        "claude_sign_in" => {
            parse_claude_sign_in(value).map(|sign_in| claude_sign_in_word(sign_in).to_string())
        }
        "git_token_secret" => validate_secret_name(value).map(|()| value.to_string()),
        "git_hosts" => validate_hosts(value),
        // The pattern's own refusal names the item; this one does not,
        // because the list is withheld when it is not valid (A2-1).
        "network.allow" => super::egress::parse_patterns(value)
            .map(|p| p.join(","))
            .map_err(|_| NETWORK_ALLOW_RULE.into()),
        "network.defaults" => match value.to_ascii_lowercase().as_str() {
            v @ ("on" | "off") => Ok(v.to_string()),
            _ => Err("it is not on or off".into()),
        },
        "size.cpu" => parse_cpu_millicores(value).map(|_| value.to_string()),
        "size.memory" => parse_bytes(value).map(|_| value.to_string()),
        "sleep_after" => parse_sleep_after(value).map(|_| value.to_string()),
        _ => Err(unknown_key(key)),
    }
}

/// `namespace/secret/key`: a Kubernetes Secret and the key in it. The value
/// names the Secret; it is never the key itself.
pub fn validate_secret_ref(value: &str) -> Result<(), String> {
    // MD1 fix rounds 2 and 3: any part that is a whole known token.
    if looks_like_credential(value) {
        return Err(
            "give the Secret that holds the key (namespace/secret/key), never the key itself"
                .into(),
        );
    }
    if secret_ref_parts(value).is_some() {
        Ok(())
    } else {
        Err(format!(
            "give it as namespace/secret/key, for example dad-secrets/anthropic/api-key; {SECRET_NAME_RULE}"
        ))
    }
}

/// What every refusal of a Secret's name ends with.
const SECRET_NAME_RULE: &str = "Kubernetes names a namespace and a Secret in lowercase letters, digits and -, starting and ending with a letter or digit (a Secret's name may hold dots too)";

/// The namespace, Secret and key `value` (`namespace/secret/key`) names,
/// when Kubernetes can store each: the settings' check and the credential
/// reference the gateway resolves ([`super::egress::credential_uri`]) share
/// it, so a setting that passes makes a reference that can.
pub fn secret_ref_parts(value: &str) -> Option<(&str, &str, &str)> {
    let mut parts = value.split('/');
    let found = (parts.next()?, parts.next()?, parts.next()?);
    let (namespace, name, key) = found;
    // MD1 fix rounds 2 and 3: a part that is a known token makes no
    // reference, so it never reaches an agent's policy.
    (parts.next().is_none()
        && k8s_label(namespace)
        && k8s_subdomain(name)
        && k8s_secret_key(key)
        && !looks_like_credential(value))
    .then_some(found)
}

/// PRD #2662 M5a: `namespace/secret`, a Kubernetes Secret whose keys the deck
/// knows (the git token's `basic` and `token`). Never a token itself.
pub fn validate_secret_name(value: &str) -> Result<(), String> {
    // MD1 fix rounds 2 and 3: any part, by the rule Secret references share.
    if looks_like_credential(value) {
        return Err(
            "give the Secret that holds the token (namespace/secret), never the token itself"
                .into(),
        );
    }
    let parts: Vec<&str> = value.split('/').collect();
    if let [namespace, name] = parts.as_slice()
        && k8s_label(namespace)
        && k8s_subdomain(name)
    {
        Ok(())
    } else {
        Err(format!(
            "give it as namespace/secret, for example dad-secrets/github; the Secret holds the keys basic and token; {SECRET_NAME_RULE}"
        ))
    }
}

/// A Kubernetes namespace's name: an RFC 1123 label.
fn k8s_label(s: &str) -> bool {
    let edge = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    s.len() <= 63
        && edge(s.as_bytes().first())
        && edge(s.as_bytes().last())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A Secret's name: an RFC 1123 subdomain, whose labels Kubernetes does not
/// hold to 63 characters.
fn k8s_subdomain(s: &str) -> bool {
    let edge = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    s.len() <= 253
        && s.split('.').all(|label| {
            edge(label.as_bytes().first())
                && edge(label.as_bytes().last())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// A key in a Secret's data: letters of either case, digits, `-`, `_` and
/// `.`, and nothing starting with `..` (nor `.` alone).
fn k8s_secret_key(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s != "."
        && !s.starts_with("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

/// PRD #2662 M5a: a comma-separated list of host names, lowercased, with
/// empty items dropped.
pub fn parse_hosts(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .collect()
}

/// Whether `host` is a plain DNS host name: labels of letters, digits and
/// `-`, joined by dots, no port, scheme, path or wildcard.
pub fn is_host_name(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

/// Why `network.allow` is refused: [`super::egress::validate_pattern`]'s
/// rule, without the item it names.
const NETWORK_ALLOW_RULE: &str = "an item is not a host name: give names such as docs.example.com, or *.example.com for every name one label under it (no scheme, port, path or address)";

/// PRD #2662 M5a: `git_hosts` as stored: host names, comma-separated, no
/// spaces, lowercase.
pub fn validate_hosts(value: &str) -> Result<String, String> {
    let hosts = parse_hosts(value);
    if hosts.is_empty() {
        return Err("give at least one host name, for example github.com".into());
    }
    // Review R11-6: each host becomes a rule of the agent's egress policy,
    // which matches DNS names with at least one dot, so an address or a
    // single-label name is refused here rather than by Substrate later.
    // MD1 fix round 2 (A2-1): the refusal does not name the item, because
    // git_hosts is withheld when it is not valid.
    if hosts.iter().any(|h| {
        !is_host_name(h)
            || !h.contains('.')
            || h.split('.').all(|l| l.bytes().all(|b| b.is_ascii_digit()))
    }) {
        return Err("an item is not a host name: give names only, such as github.com or gitlab.example.com, without a scheme, port, path, wildcard or address".into());
    }
    Ok(hosts.join(","))
}

/// How a person finds an image's digest, in the words every refusal of an
/// unpinned image ends with.
pub const IMAGE_DIGEST_HINT: &str =
    "find its digest with `docker buildx imagetools inspect <image>` or `crane digest <image>`";

/// An image reference pinned by digest, the form Substrate requires of an
/// actor's image: `name@sha256:` and 64 lowercase hex digits (a tag before
/// the `@` is allowed and ignored by the digest). A tag alone is refused,
/// because Substrate refuses it when the deck starts an agent.
pub fn validate_image(value: &str) -> Result<(), String> {
    if value.chars().any(char::is_whitespace) {
        return Err("an image reference has no spaces".into());
    }
    let Some((name, digest)) = value.rsplit_once('@') else {
        return Err(format!(
            "it is not pinned by digest: Substrate runs an image only by its digest, so give it as <image>@sha256:<digest>; {IMAGE_DIGEST_HINT}"
        ));
    };
    if name.is_empty() || name.contains('@') {
        return Err("it is not an image reference: give it as name@sha256:<digest>".into());
    }
    let hex = digest.strip_prefix("sha256:").unwrap_or("");
    if hex.len() != 64 || !hex.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) {
        return Err(format!(
            "its digest is not a sha256 digest: give sha256: and 64 lowercase hex digits; {IMAGE_DIGEST_HINT}"
        ));
    }
    Ok(())
}

/// PRD #2662 M9b: the form of a CPU amount, which the deck,
/// `cluster-deck prepare` and the chart's schema (`defaultSize.cpu`) all
/// follow; `substrate/install/013` checks that the three agree. Cores with up
/// to three decimals (`2`, `1.5`, `0.001`), or whole millicores (`500m`). The
/// pattern sets no number of digits: the deck counts CPU in millicores as a
/// signed 64-bit number, and [`parse_cpu_millicores`] refuses an amount that
/// does not fit there, in whichever form it is given. The chart cannot do
/// that arithmetic, so it renders such an amount and the deck refuses it at
/// its start.
pub const CPU_PATTERN: &str = r"^([0-9]+(\.[0-9]{1,3})?|[0-9]+m)$";
/// The amounts [`CPU_PATTERN`] matches that are zero, which nothing takes.
pub const CPU_ZERO_PATTERN: &str = r"^0+(\.0+)?m?$";
/// PRD #2662 M9b: the form of a memory amount, followed as [`CPU_PATTERN`]
/// is (`defaultSize.memory`): whole bytes, or an amount with a unit and up to
/// three decimals (`8Gi`, `1.5Gi`, `512Mi`, `4G`). No number of digits
/// either: [`parse_bytes`] refuses an amount whose bytes do not fit a signed
/// 64-bit number.
pub const MEMORY_PATTERN: &str = r"^([0-9]+|[0-9]+(\.[0-9]{1,3})?(Ki|K|k|Mi|M|Gi|G|Ti|T))$";
/// The amounts [`MEMORY_PATTERN`] matches that are zero.
pub const MEMORY_ZERO_PATTERN: &str = r"^0+(\.0+)?[A-Za-z]*$";

fn pattern(cell: &'static std::sync::OnceLock<regex::Regex>, text: &str) -> &'static regex::Regex {
    cell.get_or_init(|| regex::Regex::new(text).expect("a size pattern compiles"))
}

/// The number and the decimals of `value`, a decimal of ASCII digits.
fn whole_and_decimals(value: &str) -> (&str, &str) {
    value.split_once('.').unwrap_or((value, ""))
}

/// `digits`, ASCII digits, as a number; `None` when it does not fit an i128.
fn whole_number(digits: &str) -> Option<i128> {
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Some(0);
    }
    digits.parse().ok()
}

/// `whole` units and `decimals` thousandths of one more, in units of
/// `per_unit` each, rounded to whole units; `None` when any step overflows
/// an i128, which is too large for the deck however it is counted.
fn amount(whole: &str, decimals: &str, per_unit: i128) -> Option<i128> {
    whole_number(whole)?
        .checked_mul(per_unit)?
        .checked_add(thousandths(decimals, per_unit)?)
}

/// `decimals` (at most three digits) of one `unit`, rounded to whole units:
/// `5` of 1000 is 500.
fn thousandths(decimals: &str, unit: i128) -> Option<i128> {
    if decimals.is_empty() {
        return Some(0);
    }
    let scaled: i128 = format!("{decimals:0<3}").parse().ok()?;
    Some(scaled.checked_mul(unit)?.checked_add(500)? / 1000)
}

/// What the deck says of a CPU amount whose millicores do not fit the number
/// it counts them in.
const CPU_TOO_LARGE: &str =
    "it is too large: the deck counts CPU in millicores, up to 9223372036854775807m";

/// CPU as [`CPU_PATTERN`] defines it, in millicores, the unit Substrate's
/// API takes.
pub fn parse_cpu_millicores(value: &str) -> Result<i64, String> {
    static CPU: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static ZERO: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let refuse = || "it is not a CPU amount: give cores (2, 1.5) or millicores (500m)".to_string();
    if value.starts_with('-') {
        return Err("it is not more than zero".into());
    }
    if !pattern(&CPU, CPU_PATTERN).is_match(value) {
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let (whole, decimals) = whole_and_decimals(value);
        if digits(whole) && digits(decimals) && decimals.len() > 3 {
            return Err(
                "it has more than three decimals: give at most three (0.001), or millicores (1m)"
                    .into(),
            );
        }
        return Err(refuse());
    }
    if pattern(&ZERO, CPU_ZERO_PATTERN).is_match(value) {
        return Err("it is not more than zero".into());
    }
    let millicores = match value.strip_suffix('m') {
        Some(milli) => whole_number(milli),
        None => {
            let (whole, decimals) = whole_and_decimals(value);
            amount(whole, decimals, 1000)
        }
    };
    millicores
        .and_then(|m| i64::try_from(m).ok())
        .ok_or_else(|| CPU_TOO_LARGE.to_string())
}

/// What the deck says of a memory amount whose bytes do not fit the number it
/// counts them in.
const MEMORY_TOO_LARGE: &str =
    "it is too large: the deck counts memory in bytes, up to 9223372036854775807";

/// A size as [`MEMORY_PATTERN`] defines it, in bytes, the unit Substrate's
/// API takes.
pub fn parse_bytes(value: &str) -> Result<i64, String> {
    static MEMORY: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static ZERO: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let refuse = || "it is not a size: give it as 4Gi, 512Mi, 20Gi or similar".to_string();
    const UNITS: &[(&str, i128)] = &[
        ("Ki", 1 << 10),
        ("Mi", 1 << 20),
        ("Gi", 1 << 30),
        ("Ti", 1 << 40),
        ("K", 1_000),
        ("k", 1_000),
        ("M", 1_000_000),
        ("G", 1_000_000_000),
        ("T", 1_000_000_000_000),
    ];
    let (number, multiplier) = UNITS
        .iter()
        .find_map(|(suffix, m)| value.strip_suffix(suffix).map(|n| (n, *m)))
        .unwrap_or((value, 1));
    if !pattern(&MEMORY, MEMORY_PATTERN).is_match(value) {
        let (whole, decimals) = whole_and_decimals(number);
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if !digits(whole) || (number.contains('.') && !digits(decimals)) {
            return Err(refuse());
        }
        if number.contains('.') && multiplier == 1 {
            return Err("it is a fraction of a byte: give whole bytes, or a unit with at most three decimals (1.5Gi)".into());
        }
        if decimals.len() > 3 {
            return Err("it has more than three decimals: give at most three (1.5Gi), or a smaller unit (1088Mi)".into());
        }
        return Err(refuse());
    }
    if pattern(&ZERO, MEMORY_ZERO_PATTERN).is_match(value) {
        return Err("it is not a usable size".into());
    }
    let (whole, decimals) = whole_and_decimals(number);
    amount(whole, decimals, multiplier)
        .and_then(|bytes| i64::try_from(bytes).ok())
        .ok_or_else(|| MEMORY_TOO_LARGE.to_string())
}

/// Where the value a client sees for a key came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingSource {
    /// Stored in the file.
    Set,
    /// Not stored; the deck's default applies.
    Default,
    /// Not stored, and there is no default.
    Unset,
    /// Fixed when the deck was installed in its cluster
    /// ([`super::cluster_deck`]); a set refuses it.
    Installed,
}

/// One key as a client shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingEntry {
    pub key: String,
    /// The value in effect: the stored one, else the default. `None` when
    /// neither exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub source: SettingSource,
    pub description: String,
}

/// The settings as the daemon answers them to a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubstrateSettingsView {
    /// The settings file on the daemon's machine.
    pub file: String,
    pub entries: Vec<SettingEntry>,
    /// Stored values the daemon refuses, as `key: reason`, a file it could
    /// not read, sandboxes it could not delete, and the certificate-request
    /// warning (PRD #2662 M9b).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
}

impl SubstrateSettingsView {
    /// The entry for `key`.
    pub fn entry(&self, key: &str) -> Option<&SettingEntry> {
        self.entries.iter().find(|e| e.key == key)
    }
}

/// A change a client asks for: `value` empty clears the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubstrateSettingEdit {
    pub key: String,
    pub value: String,
}

/// The default a key takes when it is unset, on a deck installed as
/// `install` says.
fn default_for(key: &str, install: &Install) -> Option<String> {
    match key {
        "size.cpu" => Some(install.default_size.cpu.clone()),
        "size.memory" => Some(install.default_size.memory.clone()),
        "sleep_after" => Some(DEFAULT_SLEEP_AFTER.into()),
        "git_hosts" => Some(super::credentials::DEFAULT_GIT_HOST.into()),
        "network.defaults" => Some("on".into()),
        "claude_sign_in" => Some(claude_sign_in_word(ClaudeSignIn::ApiKey).into()),
        _ => None,
    }
}

/// The view a client is answered for `settings` stored in `file`, on a deck
/// installed as `install` says.
pub fn view(
    settings: &SubstrateSettings,
    file: &Path,
    install: &Install,
    mut problems: Vec<String>,
) -> SubstrateSettingsView {
    problems.extend(settings.problems());
    let installed = install.entries().map(|(key, value)| SettingEntry {
        key: key.to_string(),
        value: Some(value.to_string()),
        source: SettingSource::Installed,
        description: describe(key).to_string(),
    });
    let entries = installed
        .into_iter()
        .chain(KEYS.iter().map(|key| {
            let withheld = settings.withheld.iter().any(|(k, _)| k == key)
                || settings.get(key).is_some_and(|value| withholds(key, value));
            let (value, source) = match settings.get(key) {
                _ if withheld => (Some(WITHHELD_VALUE.to_string()), SettingSource::Set),
                Some(value) => (Some(value.to_string()), SettingSource::Set),
                None => match default_for(key, install) {
                    Some(value) => (Some(value), SettingSource::Default),
                    None => (None, SettingSource::Unset),
                },
            };
            SettingEntry {
                key: (*key).to_string(),
                value,
                source,
                description: describe(key).to_string(),
            }
        }))
        .collect();
    SubstrateSettingsView {
        file: file.display().to_string(),
        entries,
        problems,
    }
}

/// What an agent is placed with, every default applied, as the readiness
/// check and the Substrate backend use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub control_api: String,
    pub router: String,
    pub atespace: String,
    /// The `image` setting, or else the image the deck was installed with.
    pub image: String,
    pub cpu_millicores: i64,
    pub memory_bytes: i64,
}

/// `settings` on a deck installed as `install` says, with their defaults
/// applied. A stored value that does not validate is treated as unset here;
/// the check reports it through [`SubstrateSettings::problems`].
pub fn resolve(settings: &SubstrateSettings, install: &Install) -> Resolved {
    let valid = |key: &str| {
        settings
            .get(key)
            .filter(|v| validate_value(key, v).is_ok())
            .map(str::to_string)
    };
    // The installation's own values were checked when the deck loaded them
    // (`ClusterDeck::load`), so they parse.
    let cpu = valid("size.cpu").unwrap_or_else(|| install.default_size.cpu.clone());
    let memory = valid("size.memory").unwrap_or_else(|| install.default_size.memory.clone());
    Resolved {
        control_api: install.control_api.clone(),
        router: install.router.clone(),
        atespace: install.atespace.clone(),
        image: valid("image").unwrap_or_else(|| install.agent_image.clone()),
        cpu_millicores: parse_cpu_millicores(&cpu).unwrap_or_default(),
        memory_bytes: parse_bytes(&memory).unwrap_or_default(),
    }
}

/// The settings file of the daemon whose `config.toml` is
/// [`crate::config::user_config_path`]: beside it, so a sandbox that moves the
/// config (`DOT_AGENT_DECK_CONFIG`) moves this too.
pub fn settings_path() -> PathBuf {
    crate::config::user_config_path().with_file_name(SETTINGS_FILE)
}

/// Parse a settings file's text. Keys this build does not know are ignored
/// here (and kept by [`edit_at_checked`]).
pub fn parse(text: &str) -> Result<SubstrateSettings, String> {
    // MD1 fix round 2 (A2-2): the line and the setting, never the parser's
    // message, which can quote the value it could not read.
    let mut settings: SubstrateSettings =
        toml::from_str(text).map_err(|e| unreadable_file(text, e.span()))?;
    // MD1 fix rounds 1 to 3: a saved value that is not valid may hold a
    // credential, whatever the setting. It is left unset, so no reader can
    // use or repeat it, and only its key and why are remembered.
    let mut withheld = Vec::new();
    for key in KEYS {
        let Some(slot) = settings.slot(key) else {
            continue;
        };
        let Some(value) = slot.as_deref() else {
            continue;
        };
        if value.trim().is_empty() {
            *slot = None;
        } else if let Err(why) = validate_value(key, value) {
            *slot = None;
            withheld.push((key.to_string(), why));
        }
    }
    settings.withheld = withheld;
    Ok(settings)
}

/// PRD #2662 MD1 fix round 2 (audit A2-2): why the settings file `text` could
/// not be read, from where the parser stopped (`span`): the line, and the
/// setting on it when its name is one this build knows. Never the parser's
/// own message or the line's text, which can hold a value written there by
/// mistake, a credential among them.
fn unreadable_file(text: &str, span: Option<std::ops::Range<usize>>) -> String {
    const PREFIX: &str = "it is not a valid settings file";
    let Some(start) = span.map(|s| s.start.min(text.len())) else {
        return format!("{PREFIX}: fix it by hand");
    };
    let line = text.as_bytes()[..start]
        .iter()
        .filter(|b| **b == b'\n')
        .count()
        + 1;
    let named = text
        .lines()
        .nth(line - 1)
        .and_then(|l| l.split_once('='))
        .map(|(name, _)| name.trim())
        .filter(|name| known_name(name));
    match named {
        Some(name) => format!("{PREFIX}: {name} on line {line} cannot be read"),
        None => format!("{PREFIX}: line {line} cannot be read"),
    }
}

/// Whether `name` is a setting of [`KEYS`], one of its tables or a field in
/// one, so it can be named without repeating something written by mistake.
fn known_name(name: &str) -> bool {
    KEYS.iter().any(|key| {
        *key == name
            || key
                .split_once('.')
                .is_some_and(|(table, field)| table == name || field == name)
    })
}

/// Read the settings at `path`. A missing file is the empty settings.
pub fn load_from(path: &Path) -> Result<SubstrateSettings, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text).map_err(|why| format!("{}: {why}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SubstrateSettings::default()),
        Err(e) => Err(format!("{} could not be read: {e}", path.display())),
    }
}

/// Why an edit was not applied.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EditRefusal {
    /// The file as it stands cannot be edited (it is not valid settings).
    File(String),
    /// The edit itself was refused: an unknown key or a value that does not
    /// validate.
    Value(String),
}

/// `text` (a settings file, possibly empty) with `edit` applied, keeping
/// every other key and comment as it was.
fn apply_edit(text: &str, edit: &SubstrateSettingEdit) -> Result<String, EditRefusal> {
    let mut check = parse(text).map_err(EditRefusal::File)?;
    check
        .apply(&edit.key, &edit.value)
        .map_err(EditRefusal::Value)?;
    let file = |why: String| EditRefusal::File(why);
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| file(unreadable_file(text, e.span())))?;
    let new_value = check.get(&edit.key).map(str::to_string);
    let (table, field) = match edit.key.split_once('.') {
        Some((table, field)) => (Some(table), field),
        None => (None, edit.key.as_str()),
    };
    let target: &mut toml_edit::Table = match table {
        None => doc.as_table_mut(),
        Some(name) => {
            if !doc.contains_key(name) {
                doc.insert(name, toml_edit::Item::Table(toml_edit::Table::new()));
            }
            doc[name]
                .as_table_mut()
                .ok_or_else(|| file(format!("[{name}] in the settings file is not a table")))?
        }
    };
    match new_value {
        Some(value) => {
            target.insert(field, toml_edit::value(value));
        }
        None => {
            target.remove(field);
        }
    }
    if let Some(name) = table
        && doc
            .get(name)
            .and_then(toml_edit::Item::as_table)
            .is_some_and(toml_edit::Table::is_empty)
    {
        doc.remove(name);
    }
    Ok(doc.to_string())
}

/// Apply `edit` to the settings file at `path`: validated first, then under
/// the lock the daemon's other config writers take, written atomically.
/// `check` is handed the settings as the file has them and as they would be
/// saved, under that lock. A refused edit, or a refusal by `check`, writes
/// nothing.
pub fn edit_at_checked(
    path: &Path,
    edit: &SubstrateSettingEdit,
    check: impl FnOnce(&SubstrateSettings, &SubstrateSettings) -> Result<(), String>,
) -> Result<SubstrateSettings, String> {
    edit_at_with(
        path,
        |_| Ok(vec![edit.clone()]),
        check,
        crate::config::write_config_atomically,
    )
}

/// PRD #2662 M9b: on a cluster deck's start, save the installation's default
/// size as the deck's own setting, each number the settings file does not
/// hold yet. A number it holds is kept, a saved one that is not valid
/// included, so the chart's size seeds the deck's at its first start and a
/// later change to the chart changes no size a deck has saved (design
/// section 6). From then on the size changes through the deck's settings.
pub fn seed_default_size(path: &Path, install: &Install) -> Result<(), String> {
    noted(seed_default_size_with(
        path,
        install,
        crate::config::write_config_whole,
    ))
}

/// Why this process could not save the deck's default size, while it cannot
/// ([`seed_default_size`], [`size_saved_for_start`]).
static SIZE_NOT_SAVED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// `result` of saving the default size, noted for [`size_not_saved`].
fn noted(result: Result<(), String>) -> Result<(), String> {
    *SIZE_NOT_SAVED.lock().unwrap_or_else(|e| e.into_inner()) = result.as_ref().err().cloned();
    result
}

/// PRD #2662 M9b: the problem a cluster deck's settings name while its last
/// try to save its default size failed: no new agent starts until it is
/// saved. `None` once a seed succeeded or any save left both sizes stored,
/// and before any seed was tried.
pub fn size_not_saved() -> Option<String> {
    SIZE_NOT_SAVED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|why| {
            format!(
                "the deck's default size is not saved, so no new agent starts until it is: {why}"
            )
        })
}

/// [`seed_default_size`], saving through `write`. Every number the file does
/// not hold is saved in one write, under the settings' edit lock, and that
/// write ([`crate::config::write_config_whole`]) replaces the file whole or
/// refuses, never writing in place, so a failed save leaves the file as it
/// was rather than holding one number of the installation's size: a later
/// start then seeds both from one installation.
fn seed_default_size_with(
    path: &Path,
    install: &Install,
    write: impl FnMut(&Path, &[u8]) -> std::io::Result<()>,
) -> Result<(), String> {
    edit_at_with(
        path,
        |text| {
            let current = parse(text).map_err(|why| {
                format!(
                    "{} was not given the installation's size: {why}; fix it by hand first",
                    path.display()
                )
            })?;
            Ok([
                ("size.cpu", &install.default_size.cpu),
                ("size.memory", &install.default_size.memory),
            ]
            .into_iter()
            .filter(|(key, _)| {
                current.get(key).is_none() && !current.withheld.iter().any(|(k, _)| k == key)
            })
            .map(|(key, value)| SubstrateSettingEdit {
                key: key.to_string(),
                value: value.clone(),
            })
            .collect())
        },
        |_, _| Ok(()),
        write,
    )
    .map(|_| ())
}

/// PRD #2662 M9b: why a new agent cannot start on a cluster deck whose
/// default size is not saved yet, after saving it again
/// ([`seed_default_size`]): a deck whose first start could not save it would
/// otherwise start new agents on the installation's size of the moment, which
/// a later chart change moves. An agent the deck takes back, restarts in its
/// pane or wakes reuses its sandbox and is not asked.
pub fn size_saved_for_start(path: &Path, install: &Install) -> Result<(), String> {
    seed_default_size(path, install).map_err(start_refused)
}

/// [`size_saved_for_start`], saving through `write`.
#[cfg(test)]
fn size_saved_for_start_with(
    path: &Path,
    install: &Install,
    write: impl FnMut(&Path, &[u8]) -> std::io::Result<()>,
) -> Result<(), String> {
    seed_default_size_with(path, install, write).map_err(start_refused)
}

/// The refusal of a new agent's start while saving the size fails with `why`.
fn start_refused(why: String) -> String {
    format!(
        "the deck's default size is not saved yet, and saving it failed: {why}. Nothing was started."
    )
}

/// PRD #2662 M9b: why a cluster deck refuses `edit` whatever the file holds:
/// clearing its default size, which it always has once its first start
/// saved it ([`seed_default_size`]). A new value replaces it.
pub fn cluster_deck_edit_refusal(edit: &SubstrateSettingEdit) -> Option<String> {
    (matches!(edit.key.as_str(), "size.cpu" | "size.memory") && edit.value.trim().is_empty())
        .then(|| {
            format!(
                "{} is the deck's default size, which it always has: give it a new value instead of clearing it",
                edit.key
            )
        })
}

/// PRD #2662 M5a: add `host` (a host pattern) to `network.allow` in the
/// settings file at `path`, read and written under one lock so two allows at
/// once both land. A host the list already names changes nothing.
///
/// Audit A10-3: `check` is handed the settings as they would be saved, still
/// under the lock, and its refusal saves nothing: the deck-wide allow asks
/// there whether every running agent's policy would still fit. Nothing is
/// saved either while [`SubstrateSettings::access_refusal`] has a reason.
pub fn allow_at(
    path: &Path,
    host: &str,
    check: impl FnOnce(&SubstrateSettings) -> Result<(), String>,
) -> Result<SubstrateSettings, String> {
    let host = super::egress::validate_pattern(host)?;
    edit_at_with(
        path,
        |text| {
            let current = parse(text).map_err(|why| {
                format!(
                    "{} was not saved: {why}; fix it by hand first",
                    path.display()
                )
            })?;
            if let Some(why) = current.access_refusal() {
                return Err(format!("{host} was not allowed: {why}"));
            }
            let mut hosts =
                super::egress::parse_patterns(current.network.allow.as_deref().unwrap_or(""))?;
            if !hosts.contains(&host) {
                hosts.push(host.clone());
            }
            Ok(vec![SubstrateSettingEdit {
                key: "network.allow".to_string(),
                value: hosts.join(","),
            }])
        },
        |_, candidate| check(candidate),
        crate::config::write_config_atomically,
    )
}

/// [`edit_at_checked`] with the edit made from the file's text, read under the lock,
/// and `check` asked about the settings before it and those it makes before
/// they are written. No edit writes nothing; several are applied in order
/// and written once, so the file holds all of them or none.
fn edit_at_with(
    path: &Path,
    make: impl FnOnce(&str) -> Result<Vec<SubstrateSettingEdit>, String>,
    check: impl FnOnce(&SubstrateSettings, &SubstrateSettings) -> Result<(), String>,
    mut write: impl FnMut(&Path, &[u8]) -> std::io::Result<()>,
) -> Result<SubstrateSettings, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("{} could not be created: {e}", parent.display()))?;
    }
    let _locked = match crate::config::lock_config_edit(path, crate::config::CONFIG_LOCK_WAIT) {
        Ok(file) => Some(file),
        Err(
            crate::config::ConfigLockProblem::Busy(why)
            | crate::config::ConfigLockProblem::Unsafe(why),
        ) => return Err(format!("{} was not saved: {why}", path.display())),
        Err(crate::config::ConfigLockProblem::Unavailable(_)) => None,
    };
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{} could not be read: {e}", path.display())),
    };
    let edits = make(&text)?;
    if edits.is_empty() {
        return parse(&text);
    }
    let mut updated = text.clone();
    for edit in &edits {
        updated = apply_edit(&updated, edit).map_err(|refusal| match refusal {
            EditRefusal::Value(why) => why,
            EditRefusal::File(why) => format!(
                "{} was not saved: {why}; fix it by hand first",
                path.display()
            ),
        })?;
    }
    let settings = parse(&updated)?;
    check(&parse(&text).unwrap_or_default(), &settings)?;
    write(path, updated.as_bytes())
        .map_err(|e| format!("{} could not be written: {e}", path.display()))?;
    // A save that leaves both sizes stored, a person's included, means the
    // deck's default size is saved now, whatever an earlier seed met.
    if settings.get("size.cpu").is_some() && settings.get("size.memory").is_some() {
        noted(Ok(())).ok();
    }
    Ok(settings)
}

/// PRD #2662 M4: the delay before an idle agent in Substrate sleeps, as the
/// `sleep_after` key's default.
pub const DEFAULT_SLEEP_AFTER: &str = "5m";

/// PRD #2662 M4: the shortest `sleep_after`, so a typo cannot make the deck
/// suspend and resume agents over and over.
pub const MIN_SLEEP_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// PRD #2662 M4: a `sleep_after` value: `off` (`None`), or a duration with
/// unit `s`, `m` or `h` of at least [`MIN_SLEEP_AFTER`].
pub fn parse_sleep_after(value: &str) -> Result<Option<std::time::Duration>, String> {
    if value.eq_ignore_ascii_case("off") {
        return Ok(None);
    }
    let refuse = || "it is not a delay: give it as 90s, 5m or 1h (at least 1m), or off".to_string();
    // Review R5-3: every value this accepts is ASCII, and splitting off the
    // last byte of anything else could cut a character in two.
    if !value.is_ascii() {
        return Err(refuse());
    }
    let (number, unit) = value.split_at(value.len().saturating_sub(1));
    let seconds_per: u64 = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => return Err(refuse()),
    };
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return Err(refuse());
    }
    let seconds = number
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(seconds_per))
        .ok_or_else(refuse)?;
    let delay = std::time::Duration::from_secs(seconds);
    if delay < MIN_SLEEP_AFTER {
        return Err(
            "it is shorter than a minute: an agent that sleeps that soon would be suspended and woken over and over".into(),
        );
    }
    Ok(Some(delay))
}

/// PRD #2662 M4: the delay in effect: the stored `sleep_after`, else
/// [`DEFAULT_SLEEP_AFTER`]; `None` when sleep is off. A stored value that
/// does not parse is treated as unset, as [`resolve`] treats every key.
pub fn sleep_after(settings: &SubstrateSettings) -> Option<std::time::Duration> {
    settings
        .sleep_after
        .as_deref()
        .and_then(|value| parse_sleep_after(value).ok())
        .unwrap_or_else(|| parse_sleep_after(DEFAULT_SLEEP_AFTER).expect("the default parses"))
}

/// [`edit_at_checked`] with nothing to check.
#[cfg(test)]
fn edit_at(path: &Path, edit: &SubstrateSettingEdit) -> Result<SubstrateSettings, String> {
    edit_at_checked(path, edit, |_, _| Ok(()))
}

#[cfg(test)]
mod sleep_tests {
    use super::super::cluster_deck::fixture::install;
    use super::*;
    use spec::spec;
    use std::time::Duration;

    /// Scenario: Parse `sleep_after` values, read a settings file with none, set it through the same edit `substrate set` makes, and set it to `off`. The default is five minutes, durations in seconds, minutes and hours parse, anything under a minute or not a duration is refused with a reason, `off` turns sleep off, and the edited file shows and applies the new value.
    #[spec("substrate/sleep/007")]
    #[test]
    fn sleep_007_sleep_after_parses_defaults_and_round_trips() {
        assert_eq!(parse_sleep_after("off"), Ok(None));
        assert_eq!(parse_sleep_after("5m"), Ok(Some(Duration::from_secs(300))));
        assert_eq!(parse_sleep_after("90s"), Ok(Some(Duration::from_secs(90))));
        assert_eq!(parse_sleep_after("2h"), Ok(Some(Duration::from_secs(7200))));
        // Review R5-3: a value ending in a character wider than one byte is
        // refused, never a panic in the daemon's settings handler.
        for refused in [
            "30s",
            "0m",
            "5",
            "five minutes",
            "5d",
            "-5m",
            "",
            "5é",
            "—",
            "1µ",
            "５m",
        ] {
            let why = parse_sleep_after(refused).expect_err(refused);
            assert!(!why.is_empty(), "{refused}");
        }
        assert!(KEYS.contains(&"sleep_after"), "a key clients list");
        assert!(!describe("sleep_after").is_empty());

        let dir = crate::test_temp::tempdir().unwrap();
        let file = dir.path().join(SETTINGS_FILE);
        let empty = SubstrateSettings::default();
        assert_eq!(sleep_after(&empty), Some(Duration::from_secs(300)));
        let shown = view(&empty, &file, &install(), Vec::new());
        let entry = shown.entry("sleep_after").expect("listed");
        assert_eq!(entry.value.as_deref(), Some(DEFAULT_SLEEP_AFTER));
        assert_eq!(entry.source, SettingSource::Default);

        let mut refused = SubstrateSettings::default();
        assert!(refused.apply("sleep_after", "10s").is_err());
        assert_eq!(refused, SubstrateSettings::default());

        let set = edit_at(
            &file,
            &SubstrateSettingEdit {
                key: "sleep_after".into(),
                value: "10m".into(),
            },
        )
        .expect("set");
        assert_eq!(sleep_after(&set), Some(Duration::from_secs(600)));
        let reread = load_from(&file).expect("reads back");
        assert_eq!(reread.get("sleep_after"), Some("10m"));
        assert_eq!(
            view(&reread, &file, &install(), Vec::new())
                .entry("sleep_after")
                .map(|e| (e.value.as_deref(), e.source)),
            Some((Some("10m"), SettingSource::Set))
        );
        let off = edit_at(
            &file,
            &SubstrateSettingEdit {
                key: "sleep_after".into(),
                value: "off".into(),
            },
        )
        .expect("off");
        assert_eq!(sleep_after(&off), None);
        let bad = SubstrateSettings {
            sleep_after: Some("soon".into()),
            ..SubstrateSettings::default()
        };
        assert_eq!(
            sleep_after(&bad),
            Some(Duration::from_secs(300)),
            "a hand edit that does not parse falls back to the default"
        );
        assert!(
            bad.problems().iter().any(|p| p.starts_with("sleep_after:")),
            "and is reported"
        );
    }
}

#[cfg(test)]
mod credential_settings_tests {
    use super::super::cluster_deck::fixture::install;
    use super::*;
    use spec::spec;

    /// The settings that name a credential's Secret, or choose which
    /// credential Claude Code uses.
    const CREDENTIAL_KEYS: [&str; 5] = [
        "anthropic_key_secret",
        "claude_sign_in",
        "claude_token_secret",
        "openai_key_secret",
        "git_token_secret",
    ];

    /// A fabricated token, never a real one: shaped and as long as a Claude
    /// subscription token (MD1 fix round 3: the token check knows real
    /// lengths).
    const FAKE_TOKEN: &str = "sk-ant-oat01-FAKEtokenFAKEtokenFAKEtokenFAKEtokenFAKEtokenFAKEtokenFAKEtokenFAKEtokenFAKEtokenFAKEtoken0123AA";

    /// The one problem the deck reports for `key` in `settings`: it names the
    /// key, and holds none of `value`.
    fn assert_one_problem_naming(settings: &SubstrateSettings, key: &str, value: &str) {
        let problems = settings.problems();
        assert_eq!(problems.len(), 1, "{key}: {problems:?}");
        assert!(problems[0].starts_with(&format!("{key}: ")), "{problems:?}");
        assert!(
            !value.is_empty() && !problems[0].contains(value),
            "{key}: {problems:?}"
        );
    }

    /// Scenario: Write a fabricated token by hand into each credential setting of `substrate.toml`, as it is, with a line break after it, with a direction character in it and with spaces around it, then load the file. The token appears nowhere the deck answers with: not in the settings view clients read (as data or as JSON), not in the problems, the connection check's Settings line or a start's refusal. The view shows a fixed placeholder, and the problems and the refusal name the key and why its value is not valid.
    #[spec("substrate/creds/009")]
    #[test]
    fn creds_009_a_token_saved_by_hand_in_a_credential_setting_is_never_repeated() {
        let variants = [
            FAKE_TOKEN.to_string(),
            format!("{FAKE_TOKEN}\\n"),
            format!("{FAKE_TOKEN}\\u202e"),
            format!("  {FAKE_TOKEN}  "),
            format!("not a reference {FAKE_TOKEN}"),
        ];
        for key in CREDENTIAL_KEYS {
            for variant in &variants {
                let text = file_with(&format!("{key} = \"{variant}\"\n"));
                let settings = parse(&text).expect("the file parses");
                let shown = view(&settings, Path::new("/s.toml"), &install(), Vec::new());
                for (path, said) in every_outward_path(&settings) {
                    assert!(
                        !said.contains("FAKEtoken"),
                        "{key}: the {path} repeats the token"
                    );
                }
                let refusal = settings
                    .refusal()
                    .expect("an invalid credential setting refuses a start");
                let entry = shown
                    .entries
                    .iter()
                    .find(|e| e.key == key)
                    .expect("the key is listed");
                assert_eq!(entry.value.as_deref(), Some(WITHHELD_VALUE), "{key}");
                assert_one_problem_naming(&settings, key, "FAKEtoken");
                assert!(
                    refusal.contains(&settings.problems()[0]),
                    "{key}: {refusal}"
                );
                assert_eq!(
                    settings.get(key),
                    None,
                    "{key}: an invalid value is not used"
                );
            }
        }
    }

    /// Scenario: Type a fabricated token, and other words that are not a sign-in, into `claude_sign_in` from the CLI or a settings form. The refusal names the setting and the values it takes, and never repeats what was typed.
    #[spec("substrate/creds/010")]
    #[test]
    fn creds_010_a_refused_sign_in_never_repeats_what_was_typed() {
        for typed in [FAKE_TOKEN, "subscriptions", "API KEY please"] {
            let why = SubstrateSettings::default()
                .apply("claude_sign_in", typed)
                .unwrap_err();
            assert!(!why.contains(typed), "{why}");
            assert!(!why.contains("FAKEtoken"), "{why}");
            assert!(
                why.contains("api_key") && why.contains("subscription"),
                "{why}"
            );
            let why = parse_claude_sign_in(typed).unwrap_err();
            assert!(!why.contains(typed), "{why}");
        }
    }

    /// Everything the deck answers with about `settings`: the view (as JSON),
    /// the problems, the check's Settings piece and a start's refusal, each
    /// with the name of the path it came from.
    fn every_outward_path(settings: &SubstrateSettings) -> Vec<(&'static str, String)> {
        let shown = view(settings, Path::new("/s.toml"), &install(), Vec::new());
        vec![
            ("view", serde_json::to_string(&shown).expect("serializes")),
            ("problems", settings.problems().join("\n")),
            (
                "check",
                serde_json::to_string(&super::super::check::settings_piece(settings))
                    .expect("serializes"),
            ),
            ("start refusal", settings.refusal().unwrap_or_default()),
        ]
    }

    /// A file holding a valid image setting and `extra`.
    fn file_with(extra: &str) -> String {
        format!("image = \"r.example/a@sha256:{}\"\n{extra}", "0".repeat(64))
    }

    /// A file holding `key` (in its table, when it has one) set to `value`,
    /// as written into TOML's quotes, and a valid image setting when `key`
    /// is another.
    fn file_setting(key: &str, value: &str) -> String {
        let setting = match key.split_once('.') {
            Some((table, field)) => format!("[{table}]\n{field} = \"{value}\"\n"),
            None => format!("{key} = \"{value}\"\n"),
        };
        if key == "image" {
            setting
        } else {
            file_with(&setting)
        }
    }

    /// Scenario: Write a fabricated token by hand into every Substrate setting of `substrate.toml`, plain, with a line break, with a direction character, between spaces, inside other words and as the last part of a path, then load the file; then write other wrong values (a word where a size goes, an address where a host name goes). Whatever the setting, the wrong value appears nowhere the deck answers with, the view shows the fixed placeholder, and the problem names the setting and why, never the value; typing it into any setting is refused without repeating it, and a setting set again is no longer withheld.
    #[spec("substrate/creds/011")]
    #[test]
    fn creds_011_an_invalid_value_is_never_repeated_for_any_setting() {
        // A key this build does not know yet is withheld too.
        assert!(withholds("a_future_setting", "anything"));
        let variants = [
            FAKE_TOKEN.to_string(),
            format!("{FAKE_TOKEN}\\n"),
            format!("{FAKE_TOKEN}\\u202e"),
            format!("  {FAKE_TOKEN}  "),
            format!("not a value {FAKE_TOKEN}"),
            format!("/home/u/{FAKE_TOKEN}"),
            format!("~/{FAKE_TOKEN}"),
        ];
        for key in KEYS {
            for variant in &variants {
                let settings = parse(&file_setting(key, variant)).expect("the file parses");
                for (path, said) in every_outward_path(&settings) {
                    assert!(
                        !said.contains("FAKEtoken"),
                        "{key} = {variant:?}: the {path} repeats the token: {said}"
                    );
                }
                let shown = view(&settings, Path::new("/s.toml"), &install(), Vec::new());
                let entry = shown.entry(key).expect("listed");
                assert_eq!(
                    entry.value.as_deref(),
                    Some(WITHHELD_VALUE),
                    "{key} = {variant:?}"
                );
                assert_one_problem_naming(&settings, key, "FAKEtoken");
                assert_eq!(settings.get(key), None, "{key}: not used");
            }
            for typed in [FAKE_TOKEN.to_string(), format!("~/{FAKE_TOKEN}")] {
                let why = SubstrateSettings::default()
                    .apply(key, &typed)
                    .expect_err("a token is refused");
                assert!(!why.contains("FAKEtoken"), "{key}: {why}");
            }
        }
        // Withheld whatever refuses it, not only a credential's shape, and
        // whichever setting holds it (MD1 fix round 3).
        for (key, value) in [
            ("git_hosts", "1.2.3.4"),
            ("network.allow", "https://docs.example.com"),
            ("size.cpu", "lots"),
            ("size.memory", "lots"),
            ("network.defaults", "maybe"),
            ("sleep_after", "soonish"),
            ("image", "registry.example/agent:latest"),
        ] {
            let settings = parse(&file_setting(key, value)).unwrap();
            assert_one_problem_naming(&settings, key, value);
            for (path, said) in every_outward_path(&settings) {
                assert!(!said.contains(value), "{key}: the {path}: {said}");
            }
            let why = SubstrateSettings::default().apply(key, value).unwrap_err();
            assert!(!why.contains(value), "{key}: {why}");
        }
        let settings = parse(&file_setting("git_hosts", "git.example.com\\u001b[2J")).unwrap();
        assert_one_problem_naming(&settings, "git_hosts", "git.example.com");
        let mut applied = parse(&file_with("git_hosts = \"1.2.3.4\"\n")).unwrap();
        assert_eq!(applied.withheld.len(), 1);
        assert_eq!(applied.withheld[0].0, "git_hosts");
        applied.apply("git_hosts", "git.example.com").unwrap();
        assert!(
            applied.withheld.is_empty(),
            "a value set again is not withheld"
        );
        assert!(applied.problems().is_empty(), "{:?}", applied.problems());
    }

    /// Scenario: Write `substrate.toml` by hand so that a fabricated token is the wrong type for its setting (a string where the size or network table goes, a list or a table where a string goes) or breaks the file's syntax, then load it and try to save a setting into it. The deck refuses the file naming the file, the line and the setting when it knows it, and never the token or the line's text.
    #[spec("substrate/creds/012")]
    #[test]
    fn creds_012_an_unreadable_settings_file_is_reported_without_its_values() {
        let dir = crate::test_temp::tempdir().unwrap();
        let file = dir.path().join(SETTINGS_FILE);
        for (text, line, key) in [
            (format!("size = \"{FAKE_TOKEN}\"\n"), 2, Some("size")),
            (format!("network = \"{FAKE_TOKEN}\"\n"), 2, Some("network")),
            (
                format!("git_hosts = [\"{FAKE_TOKEN}\"]\n"),
                2,
                Some("git_hosts"),
            ),
            (
                format!("claude_token_secret = {{ v = \"{FAKE_TOKEN}\" }}\n"),
                2,
                Some("claude_token_secret"),
            ),
            (
                format!("[size]\ncpu = [\"{FAKE_TOKEN}\"]\n"),
                3,
                Some("cpu"),
            ),
            (format!("git_hosts = {FAKE_TOKEN}\n"), 2, Some("git_hosts")),
            (format!("{FAKE_TOKEN}\n"), 2, None),
            (format!("{FAKE_TOKEN} = \n"), 2, None),
            (
                format!("openai_key_secret = \"{FAKE_TOKEN}\n"),
                2,
                Some("openai_key_secret"),
            ),
        ] {
            let text = file_with(&text);
            let why = parse(&text).expect_err("the file is refused");
            assert!(!why.contains("FAKEtoken"), "{text:?}: {why}");
            assert!(why.contains(&format!("line {line}")), "{text:?}: {why}");
            if let Some(key) = key {
                assert!(why.contains(key), "{text:?}: {why}");
            }
            std::fs::write(&file, &text).unwrap();
            let why = load_from(&file).expect_err("the file is refused");
            assert!(!why.contains("FAKEtoken"), "{text:?}: {why}");
            assert!(why.contains(&file.display().to_string()), "{why}");
            let why = edit_at(
                &file,
                &SubstrateSettingEdit {
                    key: "size.cpu".into(),
                    value: "2".into(),
                },
            )
            .expect_err("an unreadable file is not edited");
            assert!(!why.contains("FAKEtoken"), "{text:?}: {why}");
            assert!(why.contains(&file.display().to_string()), "{why}");
        }
    }

    /// Scenario: Give each Secret-naming setting a reference whose Secret name or key is a fabricated token as long as a real one, typed into the setter and written into `substrate.toml` by hand. The setter refuses it without repeating it, the file's value is withheld, and no credential reference is made from it for an agent's policy; a namespace, a Secret or a key whose name only starts like a token, or mixes cases and digits, still passes.
    #[spec("substrate/creds/013")]
    #[test]
    fn creds_013_a_token_inside_a_secret_reference_is_refused() {
        let lower = FAKE_TOKEN.to_ascii_lowercase();
        let github = format!(
            "ghp_{}",
            "FAKEtoken0123456789abcdefghijklmnopq".get(..36).unwrap()
        );
        for key in [
            "anthropic_key_secret",
            "claude_token_secret",
            "openai_key_secret",
        ] {
            for (reference, token) in [
                (
                    format!("dad-secrets/anthropic/{FAKE_TOKEN}"),
                    FAKE_TOKEN.to_string(),
                ),
                (format!("dad-secrets/{lower}/api-key"), lower.clone()),
                (format!("dad-secrets/anthropic/{github}"), github.clone()),
            ] {
                let why = validate_value(key, &reference).expect_err("refused");
                assert!(why.contains("never the key itself"), "{reference}: {why}");
                assert!(!why.contains(&token), "{reference}: {why}");
                assert!(secret_ref_parts(&reference).is_none(), "{reference}");
                assert!(
                    crate::substrate::egress::credential_uri(&reference).is_none(),
                    "{reference}"
                );
                let why = SubstrateSettings::default()
                    .apply(key, &reference)
                    .unwrap_err();
                assert!(!why.contains(&token), "{reference}: {why}");
                let settings = parse(&file_setting(key, &reference)).unwrap();
                assert_eq!(settings.get(key), None, "{reference}");
                for (path, said) in every_outward_path(&settings) {
                    assert!(!said.contains(&token), "{reference}: the {path}: {said}");
                }
            }
        }
        // The git token's Secret, namespace/secret, by the same rule.
        let why = validate_value("git_token_secret", &format!("dad-secrets/{lower}")).unwrap_err();
        assert!(why.contains("never the token itself"), "{why}");
        let settings = parse(&file_setting(
            "git_token_secret",
            &format!("dad-secrets/{lower}"),
        ))
        .unwrap();
        assert_eq!(settings.get("git_token_secret"), None);
        // Names that only start like a token, or are too short to be one, and
        // keys that mix cases and digits, are names (review R3-1, R3-2).
        for ordinary in [
            "dad-secrets/anthropic/api-key",
            "dad-secrets/anthropic/ANTHROPIC_API_KEY",
            "dad-secrets/claude/claude-token",
            "dad-secrets/openai/api.key-1",
            "team-a/skeleton/task-key",
            "dad-secrets/anthropic/a-long-but-ordinary-secret-key-name-for-anthropic",
            "dad-secrets/anthropic/sk-proj-abc",
            "dad-secrets/anthropic/ghp_abc",
            "dad-secrets/anthropic/Q7wErTy9UiOp2AsDfGh4JkLzXcVb8NmQ1w",
        ] {
            assert!(
                validate_value("anthropic_key_secret", ordinary).is_ok(),
                "{ordinary}"
            );
            assert!(secret_ref_parts(ordinary).is_some(), "{ordinary}");
        }
        assert!(validate_value("git_token_secret", "dad-secrets/sk-team").is_ok());
    }

    /// Scenario: Set every setting to a legitimate value that starts with `sk-` or holds a long Secret key mixing cases and digits: Secret references with versioned or file-named keys, namespaces and Secrets named `sk-…`, an image under an `sk-` organisation and host names. Each is accepted by the setter and the file, used, and shown as it is stored.
    #[spec("substrate/creds/014")]
    #[test]
    fn creds_014_legitimate_names_that_look_a_little_like_tokens_are_accepted() {
        let digest = "0".repeat(64);
        let image = format!("ghcr.io/sk-platform-engineering/agent@sha256:{digest}");
        let accepted: Vec<(&str, String)> = vec![
            (
                "claude_token_secret",
                "dad-secrets/claude/CLAUDE_SUBSCRIPTION_TOKEN_v1.txt".into(),
            ),
            (
                "anthropic_key_secret",
                "dad-secrets/anthropic/ANTHROPIC_API_KEY_2026_12_15.txt".into(),
            ),
            (
                "openai_key_secret",
                "dad-secrets/openai/OpenAI_Service_Account_Key_v2.json".into(),
            ),
            (
                "anthropic_key_secret",
                "dad-secrets/anthropic/ANTHROPIC_API_KEY_v2_us_east_1_prod".into(),
            ),
            (
                "anthropic_key_secret",
                "dad-secrets/anthropic/AnthropicApiKey-v1-production-2026".into(),
            ),
            (
                "anthropic_key_secret",
                "dad-secrets/anthropic/org.example.AnthropicApiKey.v1.prod".into(),
            ),
            ("anthropic_key_secret", "sk-prod/anthropic/api-key".into()),
            ("openai_key_secret", "dad-secrets/sk-ai/api-key".into()),
            ("git_token_secret", "dad-secrets/sk-team".into()),
            (
                "git_token_secret",
                "dad-secrets/sk-credentials-7b9d4c8f2a".into(),
            ),
            ("image", image),
            ("git_hosts", "sk-git.internal.example.com,github.com".into()),
            (
                "network.allow",
                "sk-docs.internal.example.com,*.sk-tools.example.com".into(),
            ),
        ];
        for (key, value) in &accepted {
            assert_eq!(
                validate_value(key, value).as_deref(),
                Ok(value.as_str()),
                "{key}"
            );
            let mut settings = SubstrateSettings::default();
            settings
                .apply(key, value)
                .unwrap_or_else(|why| panic!("{key}: {why}"));
            assert_eq!(settings.get(key), Some(value.as_str()), "{key}");
            let settings = parse(&file_setting(key, value)).unwrap();
            assert_eq!(
                settings.get(key),
                Some(value.as_str()),
                "{key}: kept from the file"
            );
            assert!(
                settings.problems().is_empty(),
                "{key}: {:?}",
                settings.problems()
            );
            let shown = view(&settings, Path::new("/s.toml"), &install(), Vec::new());
            assert_eq!(
                shown.entry(key).and_then(|e| e.value.as_deref()),
                Some(value.as_str()),
                "{key}: shown as stored"
            );
        }
    }

    /// Scenario: Write values the token check does not take for a token into every setting — a 19-character word with a known prefix, a token split by a space or a `+`, a whole token run on from another word, and a long random string without a prefix — by hand and through the setter. A value the setting refuses is never repeated by the setter, the view, the problems, the connection check or a start's refusal.
    #[spec("substrate/creds/015")]
    #[test]
    fn creds_015_a_value_the_token_check_misses_is_still_never_repeated_when_refused() {
        let probes = [
            "ghp_FAKEtoken0123ab".to_string(),
            "ghp_FAKEtoken0123ab rest-of-the-FAKEtoken-value-0123456789".to_string(),
            "ghp_FAKEtoken0123ab+rest-of-the-FAKEtoken-value-0123456789".to_string(),
            format!("imagename{FAKE_TOKEN}"),
            "QkFTRTY0RkFLRXRva2VuRkFLRXRva2VuRkFLRXRva2VuRkFLRXRva2Vu".to_string(),
        ];
        for probe in &probes {
            assert!(
                !looks_like_credential(probe),
                "{probe}: the token check misses it"
            );
        }
        for key in KEYS {
            for probe in &probes {
                let settings = parse(&file_setting(key, probe)).expect("the file parses");
                for (path, said) in every_outward_path(&settings) {
                    assert!(
                        !said.contains(probe.as_str())
                            && !said.contains("FAKEtoken")
                            && !said.contains("QkFTRTY0"),
                        "{key} = {probe:?}: the {path} repeats it: {said}"
                    );
                }
                let why = SubstrateSettings::default().apply(key, probe).unwrap_err();
                assert!(
                    !why.contains("FAKEtoken") && !why.contains("QkFTRTY0"),
                    "{key}: {why}"
                );
            }
        }
    }

    /// Scenario: Check values against the token check: a whole token of each known kind at the minimum length `CREDENTIAL_TOKENS` sets for it (no longer than a real one), alone or as one `/`-separated part of a longer value, is taken for a token; the same one character shorter, one that only starts a longer part, a bare `sk-` name and a long random string are not.
    #[spec("substrate/creds/016")]
    #[test]
    fn creds_016_the_token_check_takes_only_whole_known_tokens() {
        for (prefix, min) in CREDENTIAL_TOKENS {
            let token = format!(
                "{prefix}{}",
                "a1B2".repeat(40).get(..min - prefix.len()).unwrap()
            );
            assert_eq!(token.len(), min);
            assert!(looks_like_credential(&token), "{token}");
            assert!(looks_like_credential(&format!("ns/{token}/key")), "{token}");
            assert!(
                looks_like_credential(&format!("/home/u/{token}")),
                "{token}"
            );
            let short = &token[..min - 1];
            assert!(!looks_like_credential(short), "{short}");
            for inside in [
                format!("x{token}"),
                format!("{token}.txt"),
                format!("{token} more"),
                format!("ns/{token}@sha256:00"),
            ] {
                assert!(!looks_like_credential(&inside), "{inside}");
            }
        }
        for name in [
            "sk-platform-engineering-and-other-teams-and-groups-of-people-2026",
            "sk-production-cluster-01",
            "Q7wErTy9UiOp2AsDfGh4JkLzXcVb8NmQ1wQ7wErTy9UiOp2AsDfGh4",
        ] {
            assert!(!looks_like_credential(name), "{name}");
        }
    }

    /// Scenario: Set the credential settings a person types into the Substrate form: an OpenAI key's Secret, a git token's Secret and the git hosts. Each takes a Secret's name, never a value, each refusal says what to give instead, `git_hosts` defaults to github.com and parses a comma-separated list, and every key is listed with a description.
    #[spec("substrate/creds/003")]
    #[test]
    fn creds_003_credential_settings_validate_and_describe() {
        for key in ["openai_key_secret", "git_token_secret", "git_hosts"] {
            assert!(KEYS.contains(&key), "{key} is a key clients list");
            assert!(!describe(key).is_empty(), "{key} is described");
        }
        assert_eq!(
            validate_value("openai_key_secret", "dad-secrets/openai/api-key").as_deref(),
            Ok("dad-secrets/openai/api-key")
        );
        // MD1 fix round 3: a short `sk-proj-` word is not a key, and is
        // refused as not a reference; a key the token check takes is refused
        // as a key. Neither refusal repeats it.
        let why = validate_value("openai_key_secret", "sk-proj-abc").unwrap_err();
        assert!(
            why.contains("namespace/secret/key") && !why.contains("sk-proj-abc"),
            "{why}"
        );
        let key = format!("sk-proj-{}", "a1B2".repeat(12));
        let why = validate_value("openai_key_secret", &key).unwrap_err();
        assert!(
            why.contains("never the key itself") && !why.contains(&key),
            "{why}"
        );
        assert!(validate_value("openai_key_secret", "dad-secrets/openai").is_err());

        // A git token's Secret is namespace/secret: the deck reads its two keys.
        assert_eq!(
            validate_value("git_token_secret", "dad-secrets/github").as_deref(),
            Ok("dad-secrets/github")
        );
        for refused in [
            "dad-secrets/github/token",
            "github",
            "ghp_abc123",
            "github_pat_abc",
            "a//b",
        ] {
            let why = validate_value("git_token_secret", refused).unwrap_err();
            assert!(!why.is_empty(), "{refused}");
        }
        assert!(describe("git_token_secret").contains("basic"));
        assert!(describe("git_token_secret").contains("token"));

        assert_eq!(
            validate_value("git_hosts", "github.com, gitlab.example.com").as_deref(),
            Ok("github.com,gitlab.example.com"),
            "stored normalized"
        );
        for refused in [
            "https://github.com",
            "github.com:443",
            "*.github.com",
            "git hub.com",
            ",",
            "github.com/x",
            // Review R11-6: Substrate's egress policy matches names, so an
            // address or a single-label name would be a rule it refuses.
            "1.2.3.4",
            "github.com,10.0.0.1",
            "localhost",
            "gitlab",
        ] {
            assert!(validate_value("git_hosts", refused).is_err(), "{refused}");
        }
        let why = validate_value("git_hosts", "1.2.3.4").unwrap_err();
        assert!(
            why.contains("not a host name") && why.contains("address"),
            "{why}"
        );
        let hand_edited = SubstrateSettings {
            git_hosts: Some("gitlab.example.com,localhost".into()),
            ..Default::default()
        };
        assert_eq!(
            super::super::credentials::git_hosts(&hand_edited),
            vec![super::super::credentials::DEFAULT_GIT_HOST.to_string()],
            "a hand-edited list Substrate would refuse never reaches a policy"
        );
        assert_eq!(
            parse_hosts("GitHub.com, ,gitlab.example.com"),
            vec!["github.com".to_string(), "gitlab.example.com".to_string()]
        );

        let dir = crate::test_temp::tempdir().unwrap();
        let file = dir.path().join(SETTINGS_FILE);
        let empty = SubstrateSettings::default();
        let shown = view(&empty, &file, &install(), Vec::new());
        let hosts = shown.entry("git_hosts").expect("listed");
        assert_eq!(hosts.value.as_deref(), Some("github.com"));
        assert_eq!(hosts.source, SettingSource::Default);
        assert_eq!(
            shown.entry("openai_key_secret").map(|e| e.source),
            Some(SettingSource::Unset)
        );

        let set = edit_at(
            &file,
            &SubstrateSettingEdit {
                key: "git_token_secret".into(),
                value: "dad-secrets/github".into(),
            },
        )
        .expect("set");
        assert_eq!(set.get("git_token_secret"), Some("dad-secrets/github"));
        assert_eq!(
            load_from(&file).unwrap().get("git_token_secret"),
            Some("dad-secrets/github")
        );
    }

    /// Scenario: name Secrets in the deck's settings with names Kubernetes cannot store (Qodo 4896924975): an uppercase or underscored namespace or Secret, one that starts or ends with a hyphen, a namespace with a dot or over 63 characters, a key that is `..`. Each is refused when it is set and makes no credential reference, while a key with uppercase letters, underscores and dots, which Kubernetes takes, is accepted.
    #[test]
    fn secret_settings_take_only_names_kubernetes_stores() {
        let long = "n".repeat(64);
        for (namespace, secret, key) in [
            ("Dad-Secrets", "openai", "api-key"),
            ("dad_secrets", "openai", "api-key"),
            ("dad.secrets", "openai", "api-key"),
            ("-dad", "openai", "api-key"),
            (long.as_str(), "openai", "api-key"),
            ("dad-secrets", "Open_AI", "api-key"),
            ("dad-secrets", "openai-", "api-key"),
            ("dad-secrets", "open..ai", "api-key"),
            ("dad-secrets", "openai", ".."),
            ("dad-secrets", "openai", "..key"),
            ("dad-secrets", "openai", "api key"),
        ] {
            let full = format!("{namespace}/{secret}/{key}");
            assert!(
                validate_value("openai_key_secret", &full).is_err(),
                "{full}"
            );
            assert_eq!(
                crate::substrate::egress::credential_uri(&full),
                None,
                "{full}"
            );
            if key == "api-key" {
                let name = format!("{namespace}/{secret}");
                assert!(validate_value("git_token_secret", &name).is_err(), "{name}");
            }
        }
        for full in [
            "dad-secrets/openai/API_KEY",
            "dad-secrets/open.ai/api.key-1",
            "1ns/2secret/k",
        ] {
            assert!(
                validate_value("anthropic_key_secret", full).is_ok(),
                "{full}"
            );
            assert!(
                crate::substrate::egress::credential_uri(full).is_some(),
                "{full}"
            );
        }
        assert!(validate_value("git_token_secret", "dad-secrets/git.hub").is_ok());
    }
}

#[cfg(test)]
mod seed_tests {
    use super::*;
    use spec::spec;

    fn install_sized(cpu: &str, memory: &str) -> Install {
        let mut install = super::super::cluster_deck::fixture::install();
        install.default_size = super::super::cluster_deck::InstallSize {
            cpu: cpu.into(),
            memory: memory.into(),
        };
        install
    }

    /// The saved size pair in `path`.
    fn saved(path: &Path) -> (Option<String>, Option<String>) {
        let settings = load_from(path).unwrap();
        (
            settings.get("size.cpu").map(str::to_string),
            settings.get("size.memory").map(str::to_string),
        )
    }

    /// Scenario: seed the installation's 2 CPU and 8Gi into an empty settings file while saving fails, once on the first write and once on the second, then seed again after the installation moved to 4 CPU and 16Gi. A failed seed saves neither number, a new agent start while the size cannot be saved is refused saying so, and every seed leaves both numbers from one installation, never 2 CPU with 16Gi.
    #[spec("substrate/settings/006")]
    #[test]
    fn settings_006_the_size_is_seeded_whole_or_not_at_all() {
        for fail_at in [1, 2] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("substrate.toml");
            let mut writes = 0;
            let result = seed_default_size_with(&path, &install_sized("2", "8Gi"), |p, bytes| {
                writes += 1;
                if writes == fail_at {
                    return Err(std::io::Error::other("the disk is full"));
                }
                crate::config::write_config_atomically(p, bytes)
            });
            let after_failure = saved(&path);
            assert!(
                after_failure == (None, None)
                    || after_failure == (Some("2".into()), Some("8Gi".into())),
                "failing write {fail_at}: {result:?} left {after_failure:?}"
            );
            if result.is_err() {
                assert_eq!(after_failure, (None, None), "failing write {fail_at}");
            }
            if result.is_err() {
                let why = size_saved_for_start_with(&path, &install_sized("2", "8Gi"), |_, _| {
                    Err(std::io::Error::other("the disk is full"))
                })
                .unwrap_err();
                assert!(
                    why.contains("default size is not saved")
                        && why.contains("Nothing was started"),
                    "{why}"
                );
                assert_eq!(saved(&path), (None, None));
            }
            seed_default_size(&path, &install_sized("4", "16Gi")).unwrap();
            let pair = saved(&path);
            assert!(
                pair == (Some("2".into()), Some("8Gi".into()))
                    || pair == (Some("4".into()), Some("16Gi".into())),
                "failing write {fail_at}, then a moved chart: {pair:?}"
            );
        }
    }

    /// Scenario: give the settings file a second hard link, so replacing it whole would split it from that link, and seed the installation's size. The seed is refused rather than written in place, the file's bytes are unchanged, and an agent start is refused until the size is saved.
    #[cfg(unix)]
    #[spec("substrate/settings/008")]
    #[test]
    fn settings_008_a_seed_that_cannot_replace_the_file_whole_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("substrate.toml");
        std::fs::write(&path, "sleep_after = \"10m\"\n").unwrap();
        std::fs::hard_link(&path, dir.path().join("second-name.toml")).unwrap();
        let before = std::fs::read(&path).unwrap();
        let install = install_sized("2", "8Gi");
        let why = seed_default_size(&path, &install).unwrap_err();
        assert!(why.contains("not saved whole"), "{why}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let why = size_saved_for_start(&path, &install).unwrap_err();
        assert!(why.contains("Nothing was started"), "{why}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    /// Scenario: make the seed fail on a hard-linked settings file, so the deck names the size as not saved, then save the CPU and afterwards the memory through the same edit a person's save makes. The problem stays while only the CPU is stored and is gone once both are.
    #[cfg(unix)]
    #[spec("substrate/settings/010")]
    #[test]
    fn settings_010_a_save_that_stores_both_sizes_clears_the_unsaved_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("substrate.toml");
        std::fs::write(&path, "sleep_after = \"10m\"\n").unwrap();
        std::fs::hard_link(&path, dir.path().join("second-name.toml")).unwrap();
        seed_default_size(&path, &install_sized("2", "8Gi")).unwrap_err();
        assert!(size_not_saved().is_some());
        let set = |key: &str, value: &str| {
            edit_at_checked(
                &path,
                &SubstrateSettingEdit {
                    key: key.into(),
                    value: value.into(),
                },
                |_, _| Ok(()),
            )
            .unwrap();
        };
        set("size.cpu", "4");
        assert!(size_not_saved().is_some(), "only the CPU is stored");
        set("size.memory", "16Gi");
        assert_eq!(size_not_saved(), None, "both sizes are stored");
    }
}
