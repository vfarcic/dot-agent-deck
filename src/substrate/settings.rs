//! PRD #2662: the deck's connection to Agent Substrate, as the daemon stores
//! it in `substrate.toml` beside its own `config.toml`.
//!
//! The file belongs to the daemon: clients read and change it through the
//! attach protocol ([`crate::daemon_protocol::AttachRequest::GetSubstrateSettings`]
//! and [`crate::daemon_protocol::AttachRequest::SetSubstrateSetting`]), never by
//! editing it, so a deck on another machine is configured the same way as the
//! local one. It holds addresses, names and paths: **never key material**. The
//! cluster credentials stay in the kubeconfig the `kubeconfig` key points at
//! (and the optional `token_file`), on the daemon's host.
//!
//! ```toml
//! control_api = "172.18.0.2:30443"
//! router = "172.18.0.2:30844"
//! kubeconfig = "/home/me/.kube/config"
//! context = "kind-dad-substrate-2662"
//! atespace = "dot-agent-deck-abcdefgh"
//! image = "registry.example.com/deck-agent@sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
//! default_runs_in = "substrate"
//!
//! [size]
//! cpu = "2"
//! memory = "4Gi"
//! disk = "20Gi"
//!
//! [checkout]
//! max_bundle = "1Gi"
//! import_memory = "4Gi"
//! ```
//!
//! One atespace holds one deck's actors (the design agreed on 2026-12-08), so
//! the default atespace is named from the deck's own id ([`default_atespace`]).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::daemon_protocol::RunsIn;

/// The file's name, beside the daemon's `config.toml`.
pub const SETTINGS_FILE: &str = "substrate.toml";

/// The default CPU of an agent's actor.
pub const DEFAULT_CPU: &str = "2";
/// The default memory of an agent's actor.
pub const DEFAULT_MEMORY: &str = "4Gi";
/// The default disk of an agent's actor.
pub const DEFAULT_DISK: &str = "20Gi";
/// PRD #2662 M5b: the default of `checkout.max_bundle`
/// ([`super::work::DEFAULT_MAX_BUNDLE`]).
pub const DEFAULT_MAX_BUNDLE: &str = "256Mi";
/// PRD #2662 M5b (audit A25-2): the default of `checkout.import_memory`.
pub const DEFAULT_IMPORT_MEMORY: &str = "2Gi";

/// The prefix of a deck's default atespace; the deck id follows it.
pub const ATESPACE_PREFIX: &str = "dot-agent-deck-";

/// Every key a client may read or set, in the order `substrate show` prints
/// them.
pub const KEYS: &[&str] = &[
    "control_api",
    "router",
    "kubeconfig",
    "context",
    "token_file",
    "atespace",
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
    "size.disk",
    "checkout.max_bundle",
    "checkout.import_memory",
    "sleep_after",
    "default_runs_in",
];

/// The keys a connection needs before the check can pass. `image` is among
/// them: nothing can start in Substrate without one, and the deck ships no
/// default image yet.
pub const REQUIRED: &[&str] = &["control_api", "router", "image"];

/// One sentence per key, for `substrate show` and the clients' forms.
pub fn describe(key: &str) -> &'static str {
    match key {
        "control_api" => {
            "The address (host:port) of Substrate's control API, as this deck's daemon reaches it."
        }
        "router" => {
            "The address (host:port) of Substrate's router (its CONNECT-TLS listener), as this deck's daemon reaches it."
        }
        "kubeconfig" => {
            "The kubeconfig file on the daemon's machine that holds the cluster's credentials. Default: the daemon's KUBECONFIG, then ~/.kube/config."
        }
        "context" => "The kubeconfig context to use. Default: the kubeconfig's current context.",
        "token_file" => {
            "A file on the daemon's machine holding a control API token with the editor role on the atespace. Default: a token minted through the kubeconfig for Substrate's ate-client service account."
        }
        "atespace" => {
            "The atespace that holds this deck's agents, one per deck. Default: named from the deck's id."
        }
        "image" => {
            "The container image an agent runs in by default, pinned by digest (name@sha256:…), as Substrate requires."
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
            "Hosts every agent in Substrate may reach, comma-separated, beside the package registries: docs.example.com, *.internal.example.com (a * replaces one leftmost label). A role adds its own with network = [...] in .dot-agent-deck.toml."
        }
        "network.defaults" => {
            "on lets every agent reach the common package registries and code hosts (npm, PyPI, crates.io, the Go proxy, GitHub, ghcr.io, Debian); off leaves only the credential and git hosts and network.allow. Default: on."
        }
        "size.cpu" => "The CPU of each agent by default, in cores (2) or millicores (500m).",
        "size.memory" => "The memory of each agent by default (4Gi).",
        "size.disk" => {
            "The disk of each agent by default (20Gi). Not applied yet: Substrate 1.0.1 cannot size an agent's durable disk, so each agent gets the cluster's default."
        }
        "sleep_after" => {
            "How long an idle agent in Substrate waits, with nobody viewing it and no work queued for it, before the deck puts it to sleep (90s, 5m, 1h; at least 1m), or off to keep agents awake. Mail, typing in its pane or opening it wakes it."
        }
        "checkout.max_bundle" => {
            "The most an agent's project may add for commits its git remote does not have, when it starts in Substrate and when its work comes back (256Mi, 1Gi). A start past it is refused; push the commits or raise it."
        }
        "default_runs_in" => {
            "Where this deck's New agent starts an agent unless you choose otherwise: local (this machine) or substrate. Orchestration roles keep their own runs_in. Default: local."
        }
        "checkout.import_memory" => {
            "The memory at which the deck stops the git processes that read an agent's work back into your repository, counted together on the deck's machine (2Gi), or 0 for no limit; the save is then refused. It is a stop threshold, not a ceiling: git can use more before the deck sees it, more so on a busy machine."
        }
        _ => "",
    }
}

/// What the file holds. Every field is optional; [`Resolved`] applies the
/// defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubstrateSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_api: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub router: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kubeconfig: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atespace: Option<String>,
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
    /// PRD #2662 M5b: the `[checkout]` table.
    #[serde(default, skip_serializing_if = "CheckoutSettings::is_empty")]
    pub checkout: CheckoutSettings,
    /// PRD #2662 M5c: the place New agent's **Run in** starts on, `local` or
    /// `substrate` ([`default_runs_in`]). A start that names no place still
    /// runs on the deck's machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_runs_in: Option<String>,
}

/// PRD #2662 M5b: the `[checkout]` table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutSettings {
    /// The largest bundle of commits sent to an agent, or taken back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bundle: Option<String>,
    /// The most memory git may use to read a return back (audit A25-2):
    /// a size, or `0` for no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_memory: Option<String>,
}

impl CheckoutSettings {
    fn is_empty(&self) -> bool {
        self.max_bundle.is_none() && self.import_memory.is_none()
    }
}

/// The `[size]` table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SizeSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<String>,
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
        self.cpu.is_none() && self.memory.is_none() && self.disk.is_none()
    }
}

impl SubstrateSettings {
    /// The stored value of `key`, or `None` when it is unset or not a key.
    pub fn get(&self, key: &str) -> Option<&str> {
        match key {
            "control_api" => self.control_api.as_deref(),
            "router" => self.router.as_deref(),
            "kubeconfig" => self.kubeconfig.as_deref(),
            "context" => self.context.as_deref(),
            "token_file" => self.token_file.as_deref(),
            "atespace" => self.atespace.as_deref(),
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
            "size.disk" => self.size.disk.as_deref(),
            "sleep_after" => self.sleep_after.as_deref(),
            "checkout.max_bundle" => self.checkout.max_bundle.as_deref(),
            "checkout.import_memory" => self.checkout.import_memory.as_deref(),
            "default_runs_in" => self.default_runs_in.as_deref(),
            _ => None,
        }
    }

    fn slot(&mut self, key: &str) -> Option<&mut Option<String>> {
        Some(match key {
            "control_api" => &mut self.control_api,
            "router" => &mut self.router,
            "kubeconfig" => &mut self.kubeconfig,
            "context" => &mut self.context,
            "token_file" => &mut self.token_file,
            "atespace" => &mut self.atespace,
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
            "size.disk" => &mut self.size.disk,
            "sleep_after" => &mut self.sleep_after,
            "checkout.max_bundle" => &mut self.checkout.max_bundle,
            "checkout.import_memory" => &mut self.checkout.import_memory,
            "default_runs_in" => &mut self.default_runs_in,
            _ => return None,
        })
    }

    /// Set `key` to `value` after [`validate_value`], or clear it when
    /// `value` is empty or only spaces. Answers why it was refused. A
    /// control or direction character is refused in the value as given,
    /// before anything trims it (PRD #2662 M5c fix round 4, A4-1): trimmed, a
    /// context `prod\n` would be saved as another context, `prod`. An
    /// [`IDENTIFIER_KEYS`] value is judged as given, spaces included (fix
    /// round 5, A5-3): ` prod ` is refused, not saved as `prod`. Other
    /// values are trimmed.
    pub fn apply(&mut self, key: &str, value: &str) -> Result<(), String> {
        hidden_characters_refused(value)?;
        let normalized = if value.trim().is_empty() {
            None
        } else if IDENTIFIER_KEYS.contains(&key) {
            Some(validate_value(key, value)?)
        } else {
            Some(validate_value(key, value.trim())?)
        };
        let slot = self.slot(key).ok_or_else(|| unknown_key(key))?;
        *slot = normalized;
        // Review R2-L1: a value set again is the one the key holds now.
        self.withheld.retain(|(k, _)| k != key);
        Ok(())
    }

    /// PRD #2662 M5b: `checkout.max_bundle` in bytes; its default when unset
    /// or not a size.
    pub fn max_bundle(&self) -> u64 {
        self.checkout
            .max_bundle
            .as_deref()
            .and_then(|v| parse_bytes(v).ok())
            .and_then(|bytes| u64::try_from(bytes).ok())
            .unwrap_or(super::work::DEFAULT_MAX_BUNDLE)
    }

    /// PRD #2662 M5b (audit A25-2): `checkout.import_memory` in bytes, its
    /// default when unset or not a size, and `None` for `0`, no limit.
    pub fn import_memory(&self) -> Option<u64> {
        let default = || {
            parse_bytes(DEFAULT_IMPORT_MEMORY)
                .ok()
                .and_then(|bytes| u64::try_from(bytes).ok())
        };
        match self.checkout.import_memory.as_deref().map(str::trim) {
            Some("0") => None,
            Some(value) => parse_bytes(value)
                .ok()
                .and_then(|bytes| u64::try_from(bytes).ok())
                .or_else(default),
            None => default(),
        }
    }

    /// The required keys that are not set, in [`REQUIRED`]'s order. A key
    /// whose saved value is withheld is set, and [`Self::problems`] says why
    /// it is not valid (MD1 fix round 3).
    pub fn missing_required(&self) -> Vec<&'static str> {
        REQUIRED
            .iter()
            .copied()
            .filter(|key| self.get(key).is_none() && !self.withheld.iter().any(|(k, _)| k == key))
            .collect()
    }

    /// Each saved value that [`validate_value`] refuses (a hand edit, or a
    /// newer deck's format), as `key: reason`. The reason never repeats the
    /// value, for any setting (MD1 fix round 3): a value that is not valid may
    /// be a credential typed into the wrong place.
    pub fn problems(&self) -> Vec<String> {
        let withheld = self
            .withheld
            .iter()
            .map(|(key, why)| format!("{key}: {why}"));
        let stored = KEYS.iter().filter_map(|key| {
            let value = self.get(key)?;
            if let Err(why) = validate_value(key, value) {
                return Some(format!("{key}: {why}"));
            }
            // A valid value a guide would not offer: only an empty
            // identifier is both (fix rounds 4 and 5, A4-2, R5-2).
            (IDENTIFIER_KEYS.contains(key) && !super::discovery::offerable(value))
                .then(|| super::discovery::saved_not_offered(key, value))
        });
        withheld.chain(stored).collect()
    }
}

fn unknown_key(key: &str) -> String {
    format!(
        "unknown Substrate setting {key:?}; the settings are: {}",
        KEYS.join(", ")
    )
}

/// PRD #2662 MD1 fix round 1 (audit A1-1, A1-2): the settings that name a
/// credential's Secret, or choose which credential Claude Code uses. Since
/// fix round 3 the rule that withholds a value is not a list of settings:
/// every setting's invalid value is withheld ([`withholds`]).
pub const CREDENTIAL_KEYS: [&str; 5] = [
    "anthropic_key_secret",
    "claude_sign_in",
    "claude_token_secret",
    "openai_key_secret",
    "git_token_secret",
];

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

/// Whether `text` is, as a whole, a token of a kind [`CREDENTIAL_TOKENS`]
/// knows: it begins with one of its prefixes, is at least that prefix's
/// minimum length, and holds only the letters, digits, `-` and `_` tokens are made of.
fn is_credential_token(text: &str) -> bool {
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

/// PRD #2662 M5c: `value` as a place, or why it is refused.
pub fn parse_runs_in(value: &str) -> Result<RunsIn, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "local" => Ok(RunsIn::Local),
        "substrate" => Ok(RunsIn::Substrate),
        _ => Err("it is not local or substrate".into()),
    }
}

/// The word `default_runs_in` stores for `place`.
pub fn runs_in_word(place: RunsIn) -> &'static str {
    match place {
        RunsIn::Local => "local",
        RunsIn::Substrate => "substrate",
    }
}

/// PRD #2662 M5c: the place New agent's **Run in** starts on, by
/// `default_runs_in`: [`RunsIn::Local`] when it is unset or not valid.
pub fn default_runs_in(settings: &SubstrateSettings) -> RunsIn {
    settings
        .default_runs_in
        .as_deref()
        .and_then(|v| parse_runs_in(v).ok())
        .unwrap_or_default()
}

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

/// The default atespace of the deck whose id is `deck_id`.
pub fn default_atespace(deck_id: &str) -> String {
    format!("{ATESPACE_PREFIX}{deck_id}")
}

/// PRD #2662 M5c fix round 5 (R5-2, A5-3): the settings that name a
/// kubeconfig, a context or an address. Their values are judged by
/// [`super::discovery::offerable`] as written, by the daemon: one with
/// spaces at either end is refused rather than trimmed into another name,
/// and one already stored is treated as unset by [`resolve`].
pub const IDENTIFIER_KEYS: [&str; 4] = ["kubeconfig", "context", "control_api", "router"];

/// Why `value` is refused for holding a character the deck does not save
/// ([`super::discovery::holds_hidden_characters`]).
pub(crate) fn hidden_characters_refused(value: &str) -> Result<(), String> {
    if value.chars().any(char::is_control) {
        return Err("it contains a control character or a line break".into());
    }
    if super::discovery::holds_hidden_characters(value) {
        return Err("it contains a character that changes the direction of text".into());
    }
    Ok(())
}

/// `value` as `key` stores it, or why it is refused. Values other than
/// [`IDENTIFIER_KEYS`] are trimmed by the caller; this refuses anything with a control or direction character
/// (PRD #2662 M5c fix round 4, A4-2), which also keeps a pasted kubeconfig
/// (its newlines) out of the `kubeconfig` key. A stored value it refuses is
/// treated as unset by [`resolve`].
pub fn validate_value(key: &str, value: &str) -> Result<String, String> {
    hidden_characters_refused(value)?;
    if IDENTIFIER_KEYS.contains(&key) && value.trim() != value {
        return Err("it has spaces at either end, which would make it name another value".into());
    }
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
        "control_api" | "router" => validate_address(value).map(|()| value.to_string()),
        "kubeconfig" | "token_file" => validate_path(value).map(|()| value.to_string()),
        "context" => Ok(value.to_string()),
        "atespace" => validate_atespace(value).map(|()| value.to_string()),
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
        "size.memory" | "size.disk" | "checkout.max_bundle" => {
            parse_bytes(value).map(|_| value.to_string())
        }
        "checkout.import_memory" if value == "0" => Ok(value.to_string()),
        "checkout.import_memory" => parse_bytes(value).map(|_| value.to_string()),
        "sleep_after" => parse_sleep_after(value).map(|_| value.to_string()),
        "default_runs_in" => parse_runs_in(value).map(|place| runs_in_word(place).to_string()),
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

/// `host:port`, with an IPv6 host in brackets. A scheme is refused rather
/// than guessed at: both endpoints are TLS, and the deck adds it.
pub fn validate_address(value: &str) -> Result<(), String> {
    if value.contains("://") {
        return Err("give host:port, without a scheme such as https://".into());
    }
    let (host, port) = if let Some(rest) = value.strip_prefix('[') {
        let (host, rest) = rest
            .split_once(']')
            .ok_or("an IPv6 address needs its closing ]")?;
        let port = rest.strip_prefix(':').ok_or("give host:port")?;
        (host, port)
    } else {
        value.rsplit_once(':').ok_or("give host:port")?
    };
    // Unbracketed, a host holds no `:` (an IPv6 address goes in brackets)
    // and none of the characters a URL would read as something else.
    let bad = |c: char| c.is_whitespace() || matches!(c, '/' | '@' | '?' | '#' | '[' | ']');
    let bracketed = value.starts_with('[');
    if host.is_empty() || host.contains(bad) || (!bracketed && host.contains(':')) {
        return Err("the host part is missing or not a host name".into());
    }
    match port.parse::<u16>() {
        Ok(port) if port > 0 => Ok(()),
        _ => Err("the part after the last : is not a port (1-65535)".into()),
    }
}

/// `value`, a path setting, with its home prefix ([`home_relative`])
/// resolved against `home`.
pub fn expand_home(value: &str, home: Option<&Path>) -> PathBuf {
    match (home_relative(value), home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(value),
    }
}

/// The rest of `value` after a home prefix: `~/`, or on Windows `~\` too.
fn home_relative(value: &str) -> Option<&str> {
    value
        .strip_prefix("~/")
        .or_else(|| cfg!(windows).then(|| value.strip_prefix("~\\")).flatten())
}

/// An absolute path, or one starting at the daemon user's home (`~/`, and
/// `~\` on Windows). A relative path would be read against wherever the
/// daemon happened to start.
pub fn validate_path(value: &str) -> Result<(), String> {
    if home_relative(value).is_some() || Path::new(value).is_absolute() {
        Ok(())
    } else {
        Err("give an absolute path, or one starting with ~/".into())
    }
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

/// A Kubernetes short name, the form Substrate requires of an atespace:
/// lowercase letters, digits and `-`, starting and ending with a letter or
/// digit, at most 63 characters.
pub fn validate_atespace(value: &str) -> Result<(), String> {
    let ok_char = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let bytes = value.chars();
    if value.is_empty() || value.len() > 63 {
        return Err("an atespace name has 1 to 63 characters".into());
    }
    if !bytes.clone().all(|c| ok_char(c) || c == '-')
        || !value.starts_with(ok_char)
        || !value.ends_with(ok_char)
    {
        return Err(
            "an atespace name has only lowercase letters, digits and -, and starts and ends with a letter or digit"
                .into(),
        );
    }
    Ok(())
}

/// CPU as Kubernetes writes it — cores (`2`, `1.5`) or millicores (`500m`) —
/// in millicores, the unit Substrate's API takes.
pub fn parse_cpu_millicores(value: &str) -> Result<i64, String> {
    let refuse = || "it is not a CPU amount: give cores (2, 1.5) or millicores (500m)".to_string();
    let millicores = if let Some(milli) = value.strip_suffix('m') {
        milli.parse::<i64>().map_err(|_| refuse())?
    } else {
        let cores = value.parse::<f64>().map_err(|_| refuse())?;
        if !cores.is_finite() {
            return Err(refuse());
        }
        let millicores = (cores * 1000.0).round();
        if millicores >= i64::MAX as f64 {
            return Err("it is more CPU than a size can hold".into());
        }
        millicores as i64
    };
    if millicores <= 0 {
        return Err("it is not more than zero".into());
    }
    Ok(millicores)
}

/// Memory or disk as Kubernetes writes it (`4Gi`, `512Mi`, `1G`, or plain
/// bytes), in bytes, the unit Substrate's API takes.
pub fn parse_bytes(value: &str) -> Result<i64, String> {
    let refuse = || "it is not a size: give it as 4Gi, 512Mi, 20Gi or similar".to_string();
    const UNITS: &[(&str, i64)] = &[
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
    let amount = number.parse::<f64>().map_err(|_| refuse())?;
    if !amount.is_finite() {
        return Err(refuse());
    }
    let bytes = amount * multiplier as f64;
    if bytes < 1.0 || bytes > i64::MAX as f64 {
        return Err("it is not a usable size".into());
    }
    Ok(bytes.round() as i64)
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
    /// neither exists, or when the default is decided at connection time (the
    /// kubeconfig's lookup, the kubeconfig's current context, a minted token).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub source: SettingSource,
    pub required: bool,
    pub description: String,
    /// PRD #2662 M5c: the step of the **Set up Substrate…** guide that asks
    /// for this key ([`step_of`]), so both clients group and order the guide
    /// the same way. Absent for a key the guide does not ask for (sizes,
    /// network, checkout, sleep), which only the settings form shows, and
    /// from a daemon predating the guide. Additive and optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<SetupStep>,
}

/// PRD #2662 M5c: one step of the **Set up Substrate…** guide, as the daemon
/// serves it. `order` counts from 1 in the order the guide shows the steps;
/// `title` is the word both clients show for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupStep {
    pub order: u32,
    pub title: String,
}

/// PRD #2662 M5c: one step of the guide with the sentence that introduces it,
/// as [`SubstrateSettingsView::steps`] lists them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupStepInfo {
    pub order: u32,
    pub title: String,
    /// What the step asks, in one sentence.
    pub intro: String,
}

/// The guide's steps, in order: each one's title and what it asks. The last
/// one asks for no setting: it runs the connection check.
pub const SETUP_STEPS: &[(&str, &str)] = &[
    (
        "Cluster",
        "Which kubeconfig and context on the deck's machine reach the cluster that runs Substrate.",
    ),
    (
        "Addresses",
        "Where the deck's daemon reaches Substrate's control API and router; the deck proposes what it finds in the cluster.",
    ),
    (
        "Atespace",
        "The atespace that holds this deck's agents; the default is named from the deck.",
    ),
    (
        "Image",
        "The container image an agent runs in, pinned by digest (name@sha256:…).",
    ),
    (
        "Credentials",
        "The Kubernetes Secrets that hold the agents' model and git keys, and how Claude Code signs in. Each Secret is optional; an agent whose key is not named here cannot reach its provider.",
    ),
    (
        "Where agents run",
        "Where does New agent start this deck's agents by default?",
    ),
    (
        "Test connection",
        "Check the connection from the deck's machine. Finish once the check passes, or save without testing.",
    ),
];

/// The guide step that asks for `key`, or `None` for a key it does not ask
/// for.
pub fn step_of(key: &str) -> Option<SetupStep> {
    let order = match key {
        "kubeconfig" | "context" | "token_file" => 1,
        "control_api" | "router" => 2,
        "atespace" => 3,
        "image" => 4,
        "anthropic_key_secret"
        | "claude_sign_in"
        | "claude_token_secret"
        | "openai_key_secret"
        | "git_token_secret"
        | "git_hosts" => 5,
        "default_runs_in" => 6,
        _ => return None,
    };
    Some(step(order))
}

fn step(order: u32) -> SetupStep {
    let (title, _) = SETUP_STEPS[(order - 1) as usize];
    SetupStep {
        order,
        title: title.to_string(),
    }
}

/// [`SETUP_STEPS`] as the view lists them.
pub fn setup_steps() -> Vec<SetupStepInfo> {
    SETUP_STEPS
        .iter()
        .zip(1u32..)
        .map(|((title, intro), order)| SetupStepInfo {
            order,
            title: (*title).to_string(),
            intro: (*intro).to_string(),
        })
        .collect()
}

/// The settings as the daemon answers them to a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubstrateSettingsView {
    /// The settings file on the daemon's machine.
    pub file: String,
    pub entries: Vec<SettingEntry>,
    /// Stored values the daemon refuses, as `key: reason`, and a file it
    /// could not read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
    /// PRD #2662 M5c: the steps of the **Set up Substrate…** guide, in
    /// order ([`SETUP_STEPS`]). Empty from a daemon predating the guide.
    /// Additive and optional.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<SetupStepInfo>,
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

/// The default a key takes when it is unset, where the deck knows it before
/// connecting.
fn default_for(key: &str, deck_id: &str) -> Option<String> {
    match key {
        "atespace" => Some(default_atespace(deck_id)),
        "size.cpu" => Some(DEFAULT_CPU.into()),
        "size.memory" => Some(DEFAULT_MEMORY.into()),
        "size.disk" => Some(DEFAULT_DISK.into()),
        "sleep_after" => Some(DEFAULT_SLEEP_AFTER.into()),
        "checkout.max_bundle" => Some(DEFAULT_MAX_BUNDLE.into()),
        "checkout.import_memory" => Some(DEFAULT_IMPORT_MEMORY.into()),
        "git_hosts" => Some(super::credentials::DEFAULT_GIT_HOST.into()),
        "network.defaults" => Some("on".into()),
        "default_runs_in" => Some(runs_in_word(RunsIn::Local).into()),
        "claude_sign_in" => Some(claude_sign_in_word(ClaudeSignIn::ApiKey).into()),
        _ => None,
    }
}

/// Whether an unset `key` still has a default, decided by the deck either
/// now ([`default_for`]) or when it connects (the kubeconfig lookup, its
/// current context, a minted token).
fn has_default(key: &str) -> bool {
    matches!(
        key,
        "kubeconfig"
            | "context"
            | "token_file"
            | "atespace"
            | "size.cpu"
            | "size.memory"
            | "size.disk"
            | "sleep_after"
            | "checkout.max_bundle"
            | "checkout.import_memory"
            | "git_hosts"
            | "network.defaults"
            | "default_runs_in"
            | "claude_sign_in"
    )
}

/// The view a client is answered for `settings` stored in `file`.
pub fn view(
    settings: &SubstrateSettings,
    file: &Path,
    deck_id: &str,
    mut problems: Vec<String>,
) -> SubstrateSettingsView {
    problems.extend(settings.problems());
    let entries = KEYS
        .iter()
        .map(|key| {
            let withheld = settings.withheld.iter().any(|(k, _)| k == key)
                || settings.get(key).is_some_and(|value| withholds(key, value));
            let (value, source) = match settings.get(key) {
                _ if withheld => (Some(WITHHELD_VALUE.to_string()), SettingSource::Set),
                Some(value) => (Some(value.to_string()), SettingSource::Set),
                None if has_default(key) => (default_for(key, deck_id), SettingSource::Default),
                None => (None, SettingSource::Unset),
            };
            SettingEntry {
                key: (*key).to_string(),
                value,
                source,
                required: REQUIRED.contains(key),
                description: describe(key).to_string(),
                step: step_of(key),
            }
        })
        .collect();
    SubstrateSettingsView {
        file: file.display().to_string(),
        entries,
        problems,
        steps: setup_steps(),
    }
}

/// The settings with every default applied, as the connection check and
/// (later) the Substrate backend use them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub control_api: Option<String>,
    pub router: Option<String>,
    /// `None`: the standard lookup (the daemon's `KUBECONFIG`, then
    /// `~/.kube/config`).
    pub kubeconfig: Option<PathBuf>,
    pub context: Option<String>,
    pub token_file: Option<PathBuf>,
    pub atespace: String,
    pub image: Option<String>,
    pub cpu_millicores: i64,
    pub memory_bytes: i64,
    pub disk_bytes: i64,
}

/// `settings` with its defaults applied, `~/` expanded against `home`. A
/// stored value that does not validate is treated as unset here; the check
/// reports it through [`SubstrateSettings::problems`].
pub fn resolve(settings: &SubstrateSettings, deck_id: &str, home: Option<&Path>) -> Resolved {
    let valid = |key: &str| {
        settings
            .get(key)
            .filter(|v| validate_value(key, v).is_ok())
            .map(str::to_string)
    };
    let expand = |value: String| expand_home(&value, home);
    let cpu = valid("size.cpu").unwrap_or_else(|| DEFAULT_CPU.into());
    let memory = valid("size.memory").unwrap_or_else(|| DEFAULT_MEMORY.into());
    let disk = valid("size.disk").unwrap_or_else(|| DEFAULT_DISK.into());
    Resolved {
        control_api: valid("control_api"),
        router: valid("router"),
        kubeconfig: valid("kubeconfig").map(expand),
        context: valid("context"),
        token_file: valid("token_file").map(expand),
        atespace: valid("atespace").unwrap_or_else(|| default_atespace(deck_id)),
        image: valid("image"),
        cpu_millicores: parse_cpu_millicores(&cpu).unwrap_or(2000),
        memory_bytes: parse_bytes(&memory).unwrap_or(4 << 30),
        disk_bytes: parse_bytes(&disk).unwrap_or(20 << 30),
    }
}

/// The settings file of the daemon whose `config.toml` is
/// [`crate::config::user_config_path`]: beside it, so a sandbox that moves the
/// config (`DOT_AGENT_DECK_CONFIG`) moves this too.
pub fn settings_path() -> PathBuf {
    crate::config::user_config_path().with_file_name(SETTINGS_FILE)
}

/// Parse a settings file's text. Keys this build does not know are ignored
/// here (and kept by [`edit_at`]).
///
/// A kubeconfig, context or address written empty in the file is unset here
/// (PRD #2662 M5c fix round 6, A6-4), as clearing it through a setter
/// leaves it: an empty `context` is never a context's name, and every reader
/// ([`resolve`], [`SubstrateSettings::problems`], the guides' view) takes
/// the settings from here.
pub fn parse(text: &str) -> Result<SubstrateSettings, String> {
    // MD1 fix round 2 (A2-2): the line and the setting, never the parser's
    // message, which can quote the value it could not read.
    let mut settings: SubstrateSettings =
        toml::from_str(text).map_err(|e| unreadable_file(text, e.span()))?;
    for key in IDENTIFIER_KEYS {
        if let Some(slot) = settings.slot(key)
            && slot.as_deref() == Some("")
        {
            *slot = None;
        }
    }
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
/// every other key and comment as it was. Pure: [`edit_at`] does the I/O.
pub fn apply_edit_to_text(text: &str, edit: &SubstrateSettingEdit) -> Result<String, String> {
    apply_edit(text, edit).map_err(|refusal| match refusal {
        EditRefusal::File(why) | EditRefusal::Value(why) => why,
    })
}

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
/// Nothing is written when the edit is refused.
pub fn edit_at(path: &Path, edit: &SubstrateSettingEdit) -> Result<SubstrateSettings, String> {
    edit_at_checked(path, edit, |_, _| Ok(()))
}

/// [`edit_at`], with `check` handed the settings as the file has them and as
/// they would be saved, under the file's lock; its refusal saves nothing.
pub fn edit_at_checked(
    path: &Path,
    edit: &SubstrateSettingEdit,
    check: impl FnOnce(&SubstrateSettings, &SubstrateSettings) -> Result<(), String>,
) -> Result<SubstrateSettings, String> {
    edit_at_with(path, |_| Ok(edit.clone()), check)
}

/// PRD #2662 M5a: add `host` (a host pattern) to `network.allow` in the
/// settings file at `path`, read and written under one lock so two allows at
/// once both land. A host the list already names changes nothing.
///
/// Audit A10-3: `check` is handed the settings as they would be saved, still
/// under the lock, and its refusal saves nothing: the deck-wide allow asks
/// there whether every running agent's policy would still fit.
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
            let mut hosts =
                super::egress::parse_patterns(current.network.allow.as_deref().unwrap_or(""))?;
            if !hosts.contains(&host) {
                hosts.push(host.clone());
            }
            Ok(SubstrateSettingEdit {
                key: "network.allow".to_string(),
                value: hosts.join(","),
            })
        },
        |_, candidate| check(candidate),
    )
}

/// [`edit_at`] with the edit made from the file's text, read under the lock,
/// and `check` asked about the settings before it and those it makes before
/// they are written.
fn edit_at_with(
    path: &Path,
    make: impl FnOnce(&str) -> Result<SubstrateSettingEdit, String>,
    check: impl FnOnce(&SubstrateSettings, &SubstrateSettings) -> Result<(), String>,
) -> Result<SubstrateSettings, String> {
    edit_many_at_with(path, |text| make(text).map(|edit| vec![edit]), check)
}

/// PRD #2662 M5c fix round 6: [`edit_at_checked`] for several `edits`,
/// applied in order and written in one go, or none of them: the guides save
/// a kubeconfig and its context as one choice.
pub fn edit_many_at_checked(
    path: &Path,
    edits: &[SubstrateSettingEdit],
    check: impl FnOnce(&SubstrateSettings, &SubstrateSettings) -> Result<(), String>,
) -> Result<SubstrateSettings, String> {
    edit_many_at_with(path, |_| Ok(edits.to_vec()), check)
}

/// [`edit_at_with`] for the edits `make` answers, applied in order.
fn edit_many_at_with(
    path: &Path,
    make: impl FnOnce(&str) -> Result<Vec<SubstrateSettingEdit>, String>,
    check: impl FnOnce(&SubstrateSettings, &SubstrateSettings) -> Result<(), String>,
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
    let mut updated = text.clone();
    for edit in make(&text)? {
        updated = apply_edit(&updated, &edit).map_err(|refusal| match refusal {
            EditRefusal::Value(why) => why,
            EditRefusal::File(why) => format!(
                "{} was not saved: {why}; fix it by hand first",
                path.display()
            ),
        })?;
    }
    let settings = parse(&updated)?;
    check(&parse(&text).unwrap_or_default(), &settings)?;
    crate::config::write_config_atomically(path, updated.as_bytes())
        .map_err(|e| format!("{} could not be written: {e}", path.display()))?;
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

#[cfg(test)]
mod sleep_tests {
    use super::*;
    use spec::spec;
    use std::time::Duration;

    /// The delays the desktop's `set_agent_sleep` voice row offers
    /// (`SLEEP_DELAYS` in `desktop/src-tauri/src/voice/outcome.rs`, whose own
    /// test pins it to this list), with the duration each one means.
    const VOICE_SLEEP_DELAYS: [(&str, Option<u64>); 7] = [
        ("off", None),
        ("1m", Some(60)),
        ("5m", Some(300)),
        ("10m", Some(600)),
        ("15m", Some(900)),
        ("30m", Some(1800)),
        ("1h", Some(3600)),
    ];

    /// Scenario: Take each delay the desktop's "let agents sleep after…"
    /// voice command can save, as the Substrate section saves it, and set it
    /// as `sleep_after`. Every one is accepted as written and means the
    /// delay its spoken name says, so a spoken choice never reaches the deck
    /// as a value it refuses.
    #[spec("substrate/sleep/012")]
    #[test]
    fn sleep_012_every_spoken_delay_is_a_sleep_after_the_deck_accepts() {
        for (value, secs) in VOICE_SLEEP_DELAYS {
            assert_eq!(
                validate_value("sleep_after", value).as_deref(),
                Ok(value),
                "{value}"
            );
            assert_eq!(
                parse_sleep_after(value),
                Ok(secs.map(Duration::from_secs)),
                "{value}"
            );
        }
    }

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
        let shown = view(&empty, &file, "deck", Vec::new());
        let entry = shown.entry("sleep_after").expect("listed");
        assert_eq!(entry.value.as_deref(), Some(DEFAULT_SLEEP_AFTER));
        assert_eq!(entry.source, SettingSource::Default);
        assert!(!entry.required);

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
            view(&reread, &file, "deck", Vec::new())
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
    use super::*;
    use spec::spec;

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

    /// Scenario: Write a fabricated token by hand into each credential setting of `substrate.toml`, as it is, with a line break after it, with a direction character in it and with spaces around it, then load the file. The token appears nowhere the deck answers with: not in the settings view clients read (as data or as JSON), not in the problems, the connection check's Settings line, the setup state New agent reads or a start's refusal. The view shows a fixed placeholder, the problems and the refusal name the key and why its value is not valid, and the setup state names only the key.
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
                let text = format!(
                    "control_api = \"10.0.0.1:443\"\nrouter = \"10.0.0.1:30844\"\nimage = \"r.example/a@sha256:{}\"\n{key} = \"{variant}\"\n",
                    "0".repeat(64)
                );
                let settings = parse(&text).expect("the file parses");
                let shown = view(&settings, Path::new("/s.toml"), "deck0", Vec::new());
                let json = serde_json::to_string(&shown).expect("the view serializes");
                let check = serde_json::to_string(&super::super::check::settings_piece(&settings))
                    .expect("the piece serializes");
                let setup = format!("{:?}", super::super::placement::setup_state(&settings));
                let refusal = super::super::placement::settings_refusal(&settings)
                    .expect("an invalid credential setting refuses a start");
                for (path, said) in [
                    ("view", &json),
                    ("problems", &settings.problems().join("\n")),
                    ("check", &check),
                    ("setup state", &setup),
                    ("start refusal", &refusal),
                ] {
                    assert!(
                        !said.contains("FAKEtoken"),
                        "{key}: the {path} repeats the token"
                    );
                }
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
                assert!(setup.contains(key), "{key}: setup names the key: {setup}");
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
    /// the problems, the check's Settings piece, the setup state and a
    /// start's refusal, each with the name of the path it came from.
    fn every_outward_path(settings: &SubstrateSettings) -> Vec<(&'static str, String)> {
        let shown = view(settings, Path::new("/s.toml"), "deck0", Vec::new());
        vec![
            ("view", serde_json::to_string(&shown).expect("serializes")),
            ("problems", settings.problems().join("\n")),
            (
                "check",
                serde_json::to_string(&super::super::check::settings_piece(settings))
                    .expect("serializes"),
            ),
            (
                "setup state",
                format!("{:?}", super::super::placement::setup_state(settings)),
            ),
            (
                "start refusal",
                super::super::placement::settings_refusal(settings).unwrap_or_default(),
            ),
        ]
    }

    /// A file holding the three required settings and `extra`.
    fn file_with(extra: &str) -> String {
        format!(
            "control_api = \"10.0.0.1:443\"\nrouter = \"10.0.0.1:30844\"\nimage = \"r.example/a@sha256:{}\"\n{extra}",
            "0".repeat(64)
        )
    }

    /// A file holding `key` (in its table, when it has one) set to `value`,
    /// as written into TOML's quotes, and the required settings other than
    /// `key`.
    fn file_setting(key: &str, value: &str) -> String {
        let required = [
            ("control_api", "\"10.0.0.1:443\"".to_string()),
            ("router", "\"10.0.0.1:30844\"".to_string()),
            (
                "image",
                format!("\"r.example/a@sha256:{}\"", "0".repeat(64)),
            ),
        ];
        let mut text: String = required
            .iter()
            .filter(|(k, _)| *k != key)
            .map(|(k, v)| format!("{k} = {v}\n"))
            .collect();
        match key.split_once('.') {
            Some((table, field)) => text.push_str(&format!("[{table}]\n{field} = \"{value}\"\n")),
            None => text.push_str(&format!("{key} = \"{value}\"\n")),
        }
        text
    }

    /// Scenario: Write a fabricated token by hand into every Substrate setting of `substrate.toml`, plain, with a line break, with a direction character, between spaces, inside other words and as the last part of a path, then load the file; then write other wrong values (a word where a size goes, a relative path, an address where a host name goes). Whatever the setting, the wrong value appears nowhere the deck answers with, the view shows the fixed placeholder, and the problem names the setting and why, never the value; typing it into any setting is refused without repeating it, and a setting set again is no longer withheld.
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
                if settings.withheld.is_empty() {
                    // A context may be any name, so a token inside a longer
                    // one is a valid context, kept and shown as stored: the
                    // limitation docs/develop/agent-link.md records.
                    assert_eq!(
                        (*key, variant.as_str()),
                        ("context", format!("not a value {FAKE_TOKEN}").as_str()),
                        "only that value is valid"
                    );
                    continue;
                }
                for (path, said) in every_outward_path(&settings) {
                    assert!(
                        !said.contains("FAKEtoken"),
                        "{key} = {variant:?}: the {path} repeats the token: {said}"
                    );
                }
                let shown = view(&settings, Path::new("/s.toml"), "deck0", Vec::new());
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
            ("token_file", "relative/path"),
            ("kubeconfig", "relative/kube"),
            ("git_hosts", "1.2.3.4"),
            ("network.allow", "https://docs.example.com"),
            ("size.cpu", "lots"),
            ("size.memory", "lots"),
            ("checkout.import_memory", "lots"),
            ("network.defaults", "maybe"),
            ("sleep_after", "soonish"),
            ("default_runs_in", "elsewhere"),
            ("image", "registry.example/agent:latest"),
            ("control_api", "control.example:http"),
            ("atespace", "Not_An_Atespace"),
        ] {
            let settings = parse(&file_setting(key, value)).unwrap();
            assert_one_problem_naming(&settings, key, value);
            for (path, said) in every_outward_path(&settings) {
                assert!(!said.contains(value), "{key}: the {path}: {said}");
            }
            let why = SubstrateSettings::default().apply(key, value).unwrap_err();
            assert!(!why.contains(value), "{key}: {why}");
        }
        let settings = parse(&file_setting("kubeconfig", "/k/x\\u001b[2J")).unwrap();
        assert_one_problem_naming(&settings, "kubeconfig", "/k/x");
        // A required setting whose value is withheld is reported once, as
        // not valid, not also as not set.
        let settings = parse(&file_setting("image", "registry.example/agent:latest")).unwrap();
        assert!(settings.missing_required().is_empty(), "{settings:?}");
        let mut applied = parse(&file_with("token_file = \"relative/path\"\n")).unwrap();
        assert_eq!(applied.withheld.len(), 1);
        assert_eq!(applied.withheld[0].0, "token_file");
        applied.apply("token_file", "/run/token").unwrap();
        assert!(
            applied.withheld.is_empty(),
            "a value set again is not withheld"
        );
        assert!(applied.problems().is_empty(), "{:?}", applied.problems());
    }

    /// Scenario: Write `substrate.toml` by hand so that a fabricated token is the wrong type for its setting (a string where the size, network or checkout table goes, a list or a table where a string goes) or breaks the file's syntax, then load it and try to save a setting into it. The deck refuses the file naming the file, the line and the setting when it knows it, and never the token or the line's text.
    #[spec("substrate/creds/012")]
    #[test]
    fn creds_012_an_unreadable_settings_file_is_reported_without_its_values() {
        let dir = crate::test_temp::tempdir().unwrap();
        let file = dir.path().join(SETTINGS_FILE);
        for (text, line, key) in [
            (format!("size = \"{FAKE_TOKEN}\"\n"), 4, Some("size")),
            (format!("network = \"{FAKE_TOKEN}\"\n"), 4, Some("network")),
            (
                format!("checkout = \"{FAKE_TOKEN}\"\n"),
                4,
                Some("checkout"),
            ),
            (
                format!("token_file = [\"{FAKE_TOKEN}\"]\n"),
                4,
                Some("token_file"),
            ),
            (
                format!("claude_token_secret = {{ v = \"{FAKE_TOKEN}\" }}\n"),
                4,
                Some("claude_token_secret"),
            ),
            (
                format!("[size]\ncpu = [\"{FAKE_TOKEN}\"]\n"),
                5,
                Some("cpu"),
            ),
            (
                format!("token_file = {FAKE_TOKEN}\n"),
                4,
                Some("token_file"),
            ),
            (format!("{FAKE_TOKEN}\n"), 4, None),
            (format!("{FAKE_TOKEN} = \n"), 4, None),
            (format!("context = \"{FAKE_TOKEN}\n"), 4, Some("context")),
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
            let why = apply_edit_to_text(
                &text,
                &SubstrateSettingEdit {
                    key: "size.cpu".into(),
                    value: "2".into(),
                },
            )
            .expect_err("an unreadable file is not edited");
            assert!(!why.contains("FAKEtoken"), "{text:?}: {why}");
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

    /// Scenario: Set every setting to a legitimate value that starts with `sk-` or holds a long Secret key mixing cases and digits: Secret references with versioned or file-named keys, namespaces and Secrets named `sk-…`, an image under an `sk-` organisation, an EKS context, an atespace, kubeconfig paths and host names. Each is accepted by the setter and the file, used, and shown as it is stored.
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
            (
                "context",
                "arn:aws:eks:eu-central-1:123456789012:cluster/sk-production-cluster-01".into(),
            ),
            ("atespace", "sk-agent-substrate-prod".into()),
            (
                "kubeconfig",
                "/home/user/.kube/sk-production-kubeconfig".into(),
            ),
            ("token_file", "/home/user/.kube/sk-production-token".into()),
            (
                "control_api",
                "sk-substrate-control-api.internal.example.com:443".into(),
            ),
            (
                "router",
                "sk-substrate-router.internal.example.com:30844".into(),
            ),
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
            let shown = view(&settings, Path::new("/s.toml"), "deck0", Vec::new());
            assert_eq!(
                shown.entry(key).and_then(|e| e.value.as_deref()),
                Some(value.as_str()),
                "{key}: shown as stored"
            );
        }
    }

    /// Scenario: Write values the token check does not take for a token into every setting — a 19-character word with a known prefix, a token split by a space or a `+`, a whole token run on from another word, and a long random string without a prefix — by hand and through the setter. A value the setting refuses is never repeated by the setter, the view, the problems, the connection check, the setup state or a start's refusal; a value the setting accepts (a context may be any name) is kept and shown as stored, and a context the kubeconfig saved with it does not offer is refused by the Cluster save without being repeated.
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
        let mut refused_keys = Vec::new();
        for key in KEYS {
            for probe in &probes {
                let settings = parse(&file_setting(key, probe)).expect("the file parses");
                match validate_value(key, probe) {
                    Err(_) => {
                        refused_keys.push(*key);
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
                    Ok(_) => {
                        let shown = view(&settings, Path::new("/s.toml"), "deck0", Vec::new());
                        assert_eq!(
                            shown.entry(key).and_then(|e| e.value.as_deref()),
                            Some(probe.as_str()),
                            "{key}: a valid value is shown as stored"
                        );
                    }
                }
            }
        }
        for key in [
            "image",
            "size.cpu",
            "size.memory",
            "network.defaults",
            "default_runs_in",
        ] {
            assert!(refused_keys.contains(&key), "{key} refuses the probes");
        }
        // MD1 fix round 4 (R4-1): a context any name may be is still refused
        // when the kubeconfig saved with it does not offer it, by
        // `context_offered_by` and the daemon's `SetSubstrateCluster`, and
        // neither repeats it.
        let dir = tempfile::tempdir().unwrap();
        let kubeconfig = dir.path().join("kubeconfig");
        std::fs::write(
            &kubeconfig,
            "contexts:\n- name: dev\n  context: {cluster: c}\ncurrent-context: dev\n",
        )
        .unwrap();
        let found = super::super::discovery::kube_contexts(std::slice::from_ref(&kubeconfig));
        let settings_path = dir.path().join("substrate.toml");
        let env = super::super::check::CheckEnv {
            home: Some(dir.path().to_path_buf()),
            kubeconfig_env: None,
            cluster: None,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for probe in &probes {
            let said = super::super::discovery::context_offered_by(probe, &found).unwrap_err();
            let cluster = runtime
                .block_on(super::super::discovery::cluster_pair_in_effect(
                    Some(kubeconfig.display().to_string()),
                    probe.clone(),
                    settings_path.clone(),
                    &env,
                ))
                .unwrap_err();
            for said in [said, cluster] {
                assert!(
                    !said.contains(probe.as_str())
                        && !said.contains("FAKEtoken")
                        && !said.contains("QkFTRTY0"),
                    "context = {probe:?}: the Cluster save repeats it: {said}"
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

    /// Scenario: Point the deck at a kubeconfig with a context `dev`, a context named like a GitHub token, the same name with a line break, and a `current-context` named like a GitLab token that no context has, then list its contexts, offer them in the guide, save a context it does not offer and run the connection check. Only `dev` is listed and offered, the guide says three contexts are not shown, and no reply, refusal or check output repeats either token.
    #[spec("substrate/creds/017")]
    #[test]
    fn creds_017_a_kubeconfig_context_named_like_a_token_is_never_shown_or_used() {
        use super::super::{check, cli, discovery};
        let token = format!("ghp_{}", "FAKEtoken0".repeat(4).get(..36).unwrap());
        let missing = format!("glpat-{}", "FAKEtoken0".repeat(2).get(..20).unwrap());
        assert!(looks_like_credential(&token) && looks_like_credential(&missing));
        let never = |path: &str, said: &str| {
            assert!(
                !said.contains("FAKEtoken"),
                "the {path} repeats a context named like a token: {said}"
            );
        };
        let dir = tempfile::tempdir().unwrap();
        let kubeconfig = dir.path().join("kubeconfig");
        let write = |current: &str| {
            std::fs::write(
                &kubeconfig,
                format!(
                    "apiVersion: v1\nkind: Config\ncurrent-context: {current}\ncontexts:\n- name: dev\n  context: {{cluster: c, user: u}}\n- name: {token}\n  context: {{cluster: c, user: u}}\n- name: \"{token}\\n\"\n  context: {{cluster: c, user: u}}\nclusters:\n- name: c\n  cluster:\n    server: https://k.invalid:6443\nusers:\n- name: u\n  user:\n    token: fabricated\n"
                ),
            )
            .unwrap();
        };
        write(&missing);

        // The daemon's `ListKubeContexts` reply: only `dev`, and a count.
        let found = discovery::kube_contexts(std::slice::from_ref(&kubeconfig));
        assert_eq!(found.contexts, ["dev"]);
        assert_eq!(found.current, None);
        assert_eq!(found.withheld, 3);
        never(
            "ListKubeContexts reply",
            &serde_json::to_string(&found).unwrap(),
        );

        // The offer every client's guide reads, from that reply and from an
        // older daemon's reply that carries every name.
        let offer = found.offer();
        assert_eq!(offer.contexts, ["dev"]);
        assert_eq!(offer.current, None);
        assert_eq!(offer.not_offered, [discovery::contexts_not_offered(3)]);
        never("guide's offer", &format!("{offer:?}"));
        let raw = discovery::KubeContexts {
            files: found.files.clone(),
            contexts: vec!["dev".into(), token.clone(), format!("{token}\n")],
            current: Some(missing.clone()),
            problems: vec![],
            withheld: 0,
        };
        assert_eq!(raw.offer(), offer);

        // A refused context save lists only what it offers.
        let env = super::super::check::CheckEnv {
            home: Some(dir.path().to_path_buf()),
            kubeconfig_env: None,
            cluster: None,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for found in [&found, &raw] {
            let refused = discovery::context_offered_by("other", found).unwrap_err();
            assert!(refused.contains("(it offers dev)"), "{refused}");
            never("refused context save", &refused);
        }
        for context in ["other", token.as_str()] {
            let refused = runtime
                .block_on(discovery::cluster_pair_in_effect(
                    Some(kubeconfig.display().to_string()),
                    context.to_string(),
                    dir.path().join("substrate.toml"),
                    &env,
                ))
                .unwrap_err();
            never("daemon's refused cluster save", &refused);
        }

        // The connection check's Kubeconfig piece, through its current-context:
        // one that no context has, then one that names the token.
        let mut settings = SubstrateSettings::default();
        settings
            .apply("kubeconfig", &kubeconfig.display().to_string())
            .unwrap();
        for current in [missing.as_str(), token.as_str()] {
            write(current);
            let report = runtime.block_on(check::run(&settings, "deck0", &env));
            let piece = report
                .pieces
                .iter()
                .find(|p| p.id == check::PieceId::Kubeconfig)
                .expect("a Kubeconfig piece");
            assert_eq!(piece.state, check::PieceState::Fail, "{piece:?}");
            assert!(piece.message.contains("current-context"), "{piece:?}");
            never("check report", &serde_json::to_string(&report).unwrap());
            never("substrate test output", &cli::render_report(&report));
        }
    }

    /// Scenario: Set the credential settings a person types into the Substrate form: an OpenAI key's Secret, a git token's Secret and the git hosts. Each takes a Secret's name, never a value, each refusal says what to give instead, `git_hosts` defaults to github.com and parses a comma-separated list, and every key is listed with a description.
    #[spec("substrate/creds/003")]
    #[test]
    fn creds_003_credential_settings_validate_and_describe() {
        for key in ["openai_key_secret", "git_token_secret", "git_hosts"] {
            assert!(KEYS.contains(&key), "{key} is a key clients list");
            assert!(!describe(key).is_empty(), "{key} is described");
            assert!(!REQUIRED.contains(&key), "{key} is optional");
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
        let shown = view(&empty, &file, "deck", Vec::new());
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
mod checkout_settings_tests {
    use super::*;
    use spec::spec;

    /// Scenario: The memory git may use to read an agent's work back is a setting clients list and describe. Unset, it is 2 GiB; a size sets it, 0 turns the limit off, and a value that is not a size is refused with why.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_the_memory_for_reading_work_back_is_a_setting_with_a_default_and_an_off() {
        assert!(
            KEYS.contains(&"checkout.import_memory"),
            "a key clients list"
        );
        assert!(!describe("checkout.import_memory").is_empty());
        let mut settings = SubstrateSettings::default();
        assert_eq!(settings.import_memory(), Some(2 << 30));
        settings.apply("checkout.import_memory", "512Mi").unwrap();
        assert_eq!(settings.import_memory(), Some(512 << 20));
        settings.apply("checkout.import_memory", "0").unwrap();
        assert_eq!(settings.import_memory(), None);
        assert_eq!(settings.get("checkout.import_memory"), Some("0"));
        let why = settings
            .apply("checkout.import_memory", "lots")
            .unwrap_err();
        assert!(why.contains("not a size"), "{why}");
        settings.apply("checkout.import_memory", "").unwrap();
        assert_eq!(settings.import_memory(), Some(2 << 30));
    }
}

#[cfg(test)]
mod identifier_tests {
    use super::*;

    /// PRD #2662 M5c fix round 5 (R5-2, A5-3): a kubeconfig, context or
    /// address is judged as written. Typed with spaces at either end it is
    /// refused rather than trimmed into another name; stored that way (a
    /// hand edit) it is reported as not used, and the deck treats it as
    /// unset. A value that only clears, and other settings, are trimmed.
    #[test]
    fn an_identifier_is_judged_as_written_and_never_trimmed_into_another() {
        let mut settings = SubstrateSettings::default();
        for (key, padded) in [
            ("context", " prod "),
            ("context", "prod "),
            ("kubeconfig", " /k/config"),
            ("control_api", "10.0.0.1:443 "),
            ("router", " 10.0.0.2:4443"),
        ] {
            let why = settings.apply(key, padded).unwrap_err();
            assert!(why.contains("spaces at either end"), "{key}: {why}");
            assert_eq!(settings.get(key), None, "{key} was saved");
        }
        settings.apply("context", "prod").unwrap();
        settings.apply("context", "   ").unwrap();
        assert_eq!(settings.get("context"), None, "only spaces clears");
        settings.apply("size.cpu", " 2 ").unwrap();
        assert_eq!(settings.get("size.cpu"), Some("2"));

        let stored = parse("context = \" prod \"\nrouter = \"10.0.0.2:4443 \"\n").unwrap();
        assert_eq!(resolve(&stored, "", None).context, None);
        assert_eq!(resolve(&stored, "", None).router, None);
        // MD1 fix round 3: reported by the setting and why, never the value.
        let problems = stored.problems();
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(
            problems
                .iter()
                .any(|p| p.starts_with("context: ") && p.contains("spaces at either end")),
            "{problems:?}"
        );
        assert!(
            !problems.iter().any(|p| p.contains(" prod ")),
            "{problems:?}"
        );
    }

    /// PRD #2662 M5c fix round 6 (A6-4): a kubeconfig or context written
    /// empty in the file is unset, as clearing it through a setter leaves
    /// it: the connection uses the kubeconfig's current-context, never a
    /// context named "".
    #[test]
    fn an_empty_identifier_in_the_file_is_unset() {
        let settings = parse("context = \"\"\nkubeconfig = \"\"\nimage = \"\"\n").unwrap();
        assert_eq!(settings.get("context"), None);
        assert_eq!(settings.get("kubeconfig"), None);
        let resolved = resolve(&settings, "", None);
        assert_eq!(resolved.context, None);
        assert_eq!(resolved.kubeconfig, None);
        assert!(
            settings
                .problems()
                .iter()
                .all(|p| !p.starts_with("The saved context")),
            "{:?}",
            settings.problems()
        );
    }

    /// PRD #2662 M5c fix round 6: two edits are written together, or neither
    /// is when the check refuses them.
    #[test]
    fn edits_saved_together_are_written_together_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("substrate.toml");
        std::fs::write(&path, "context = \"old\"\n").unwrap();
        let pair = [
            SubstrateSettingEdit {
                key: "kubeconfig".into(),
                value: "/k/B".into(),
            },
            SubstrateSettingEdit {
                key: "context".into(),
                value: "b1".into(),
            },
        ];
        let refused = edit_many_at_checked(&path, &pair, |_, _| Err("no".into()));
        assert_eq!(refused.unwrap_err(), "no");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "context = \"old\"\n"
        );
        let saved = edit_many_at_checked(&path, &pair, |before, after| {
            assert_eq!(before.get("context"), Some("old"));
            assert_eq!(
                (after.get("kubeconfig"), after.get("context")),
                (Some("/k/B"), Some("b1"))
            );
            Ok(())
        })
        .unwrap();
        assert_eq!(saved.get("context"), Some("b1"));
        let read = load_from(&path).unwrap();
        assert_eq!(
            (read.get("kubeconfig"), read.get("context")),
            (Some("/k/B"), Some("b1"))
        );
        // A refused value refuses the pair: nothing of it is written.
        let bad = [
            SubstrateSettingEdit {
                key: "kubeconfig".into(),
                value: "/k/C".into(),
            },
            SubstrateSettingEdit {
                key: "context".into(),
                value: " c1 ".into(),
            },
        ];
        assert!(edit_many_at_checked(&path, &bad, |_, _| Ok(())).is_err());
        assert_eq!(load_from(&path).unwrap().get("kubeconfig"), Some("/k/B"));
    }
}
