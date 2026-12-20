//! PRD #2662 M9c: the credentials a deck gives its agents, fixed when the
//! deck is installed.
//!
//! The list is part of the deck's install file
//! ([`super::cluster_deck::Install::credentials`]), which its pod mounts
//! read-only. Each row says what a credential is for and which Kubernetes
//! Secret holds it, never the value:
//!
//! ```toml
//! credentials = [
//!   { for = "anthropic", secret = "deck-secrets/anthropic/api-key" },
//!   { for = "git:github.com", secret = "deck-secrets/github" },
//! ]
//! ```
//!
//! What each row reaches is [`super::credentials`]'s. Three places check a
//! row: the chart's schema, `cluster-deck prepare --credential` and the deck
//! when it starts; `substrate/creds/018` compares them. No refusal repeats a
//! reference, which may be a credential pasted by mistake.

use serde::Deserialize as _;

use super::credentials::{ANTHROPIC_HOST, GIT_BASIC_KEY, GIT_TOKEN_KEY, GITHUB_API_HOST};
use super::credentials::{GITHUB_HOST, OPENAI_HOST};
use super::settings::{hidden_characters_refused, validate_secret_ref};
use super::settings::{is_host_name, validate_secret_name};

/// The key under which a client shows the list, and the one the install file
/// and the chart's values hold it under.
pub const CREDENTIALS_KEY: &str = "credentials";

/// What a row is for, as it is written in the list.
const ANTHROPIC: &str = "anthropic";
const CLAUDE_SUBSCRIPTION: &str = "claude-subscription";
const OPENAI: &str = "openai";
const GIT_PREFIX: &str = "git:";

/// What a credential is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialFor {
    /// An Anthropic API key.
    Anthropic,
    /// A Claude subscription token.
    ClaudeSubscription,
    /// An OpenAI API key.
    OpenAi,
    /// A git token for this host, a lowercase DNS name.
    Git(String),
}

impl CredentialFor {
    /// `value` as a row's `for`, or why it is refused, without repeating it.
    fn parse(value: &str) -> Result<Self, String> {
        Ok(match value {
            ANTHROPIC => Self::Anthropic,
            CLAUDE_SUBSCRIPTION => Self::ClaudeSubscription,
            OPENAI => Self::OpenAi,
            _ => {
                let host = value.strip_prefix(GIT_PREFIX).ok_or_else(|| {
                    format!(
                        "it is for {ANTHROPIC}, {CLAUDE_SUBSCRIPTION}, {OPENAI} or {GIT_PREFIX}<host>, such as {GIT_PREFIX}{GITHUB_HOST}"
                    )
                })?;
                Self::Git(git_host(host)?)
            }
        })
    }
}

impl std::fmt::Display for CredentialFor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Anthropic => f.write_str(ANTHROPIC),
            Self::ClaudeSubscription => f.write_str(CLAUDE_SUBSCRIPTION),
            Self::OpenAi => f.write_str(OPENAI),
            Self::Git(host) => write!(f, "{GIT_PREFIX}{host}"),
        }
    }
}

/// `host` as a git row's, or why it is refused.
pub(super) fn git_host(host: &str) -> Result<String, String> {
    // Each host becomes a rule of the agent's egress policy, which matches
    // DNS names with at least one dot and no address.
    if !is_host_name(host)
        || host.bytes().any(|b| b.is_ascii_uppercase())
        || !host.contains('.')
        || host
            .split('.')
            .all(|l| l.bytes().all(|b| b.is_ascii_digit()))
        || super::repository::holds_credential(host)
    {
        return Err(format!(
            "after {GIT_PREFIX} give a host name in lowercase, such as {GITHUB_HOST} or gitlab.example.com, without a scheme, port, path, wildcard or address"
        ));
    }
    // These take another row's credential in the header git's would go in.
    if host == GITHUB_API_HOST {
        return Err(format!(
            "give {GIT_PREFIX}{GITHUB_HOST}, whose token is sent to {GITHUB_API_HOST} too"
        ));
    }
    if host == ANTHROPIC_HOST || host == OPENAI_HOST {
        return Err("that host is a model provider's, not a git host".into());
    }
    Ok(host.to_string())
}

/// One row of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialRow {
    pub purpose: CredentialFor,
    /// The Kubernetes Secret: `namespace/secret/key`, or `namespace/secret`
    /// for a git host, whose keys the deck knows.
    pub secret: String,
}

impl CredentialRow {
    /// The row for `purpose` and `secret`, or why it is refused: a reason
    /// that names the row once it is known what it is for.
    fn parse(purpose: &str, secret: &str) -> Result<Self, String> {
        let purpose = CredentialFor::parse(purpose)?;
        let checked = hidden_characters_refused(secret).and_then(|()| match &purpose {
            CredentialFor::Git(_) => validate_secret_name(secret),
            _ => validate_secret_ref(secret),
        });
        match checked {
            Ok(()) => Ok(Self {
                purpose,
                secret: secret.to_string(),
            }),
            Err(why) => Err(format!("{purpose}: {why}")),
        }
    }

    /// The namespace of the row's Secret.
    pub fn namespace(&self) -> &str {
        self.keys().0
    }

    /// The row's Secret as its namespace, its name and the keys the row
    /// needs in it.
    pub fn keys(&self) -> (&str, &str, Vec<&str>) {
        let mut parts = self.secret.splitn(3, '/');
        let mut part = || parts.next().unwrap_or_default();
        let (namespace, name, key) = (part(), part(), part());
        let keys = match &self.purpose {
            CredentialFor::Git(host) if host == GITHUB_HOST => vec![GIT_BASIC_KEY, GIT_TOKEN_KEY],
            CredentialFor::Git(_) => vec![GIT_BASIC_KEY],
            _ => vec![key],
        };
        (namespace, name, keys)
    }
}

/// The deck's credentials: any number of rows, at most one for each purpose.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CredentialList(Vec<CredentialRow>);

impl CredentialList {
    /// The list of `rows`, each what it is for and its Secret.
    fn parse<'a>(rows: impl IntoIterator<Item = (&'a str, &'a str)>) -> Result<Self, String> {
        let mut list = Self::default();
        for (i, (purpose, secret)) in rows.into_iter().enumerate() {
            let row = CredentialRow::parse(purpose, secret)
                .map_err(|why| format!("credential {}: {why}", i + 1))?;
            if list.secret(&row.purpose).is_some() {
                return Err(format!(
                    "credential {}: {} is listed twice: give it one Secret",
                    i + 1,
                    row.purpose
                ));
            }
            list.0.push(row);
        }
        Ok(list)
    }

    /// The list `cluster-deck prepare` is given, each row as `FOR=REF`, with
    /// FOR in either case.
    pub fn from_flags(flags: &[String]) -> Result<Self, String> {
        let rows = flags
            .iter()
            .enumerate()
            .map(|(i, flag)| {
                let row = flag.split_once('=');
                let row = row.map(|(purpose, secret)| (purpose.to_ascii_lowercase(), secret));
                row.ok_or_else(|| {
                    format!(
                        "credential {}: give it as FOR=REF, such as {ANTHROPIC}=deck-secrets/anthropic/api-key or {GIT_PREFIX}{GITHUB_HOST}=deck-secrets/github",
                        i + 1
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Self::parse(
            rows.iter()
                .map(|(purpose, secret)| (purpose.as_str(), *secret)),
        )
    }

    /// The list an install file (`install.toml`) holds, for a client that
    /// read the file from the deck's install ConfigMap. Why it cannot be read
    /// repeats nothing of the file.
    pub fn from_install_file(text: &str) -> Result<Self, String> {
        let file: toml::Table =
            toml::from_str(text).map_err(|_| "it is not a valid install file".to_string())?;
        file.get(CREDENTIALS_KEY)
            .map_or_else(|| Ok(Self::default()), from_value)
    }

    /// The rows, in the order they were listed.
    pub fn rows(&self) -> &[CredentialRow] {
        &self.0
    }

    /// The Secret listed for `purpose`.
    pub fn secret(&self, purpose: &CredentialFor) -> Option<&str> {
        self.0
            .iter()
            .find(|row| row.purpose == *purpose)
            .map(|row| row.secret.as_str())
    }

    /// The namespaces of the listed Secrets, each once, in the list's order:
    /// the ones the deck's atespace needs a grant for.
    pub fn namespaces(&self) -> Vec<String> {
        let mut namespaces: Vec<String> = Vec::new();
        for row in &self.0 {
            if !namespaces.iter().any(|n| n == row.namespace()) {
                namespaces.push(row.namespace().to_string());
            }
        }
        namespaces
    }

    /// Who the credential for `purpose` serves. With both Claude rows,
    /// Claude Code uses the subscription and leaves the key to OpenCode.
    pub fn serves(&self, purpose: &CredentialFor) -> &'static str {
        match purpose {
            CredentialFor::Anthropic
                if self.secret(&CredentialFor::ClaudeSubscription).is_some() =>
            {
                "OpenCode"
            }
            CredentialFor::Anthropic => "Claude Code and OpenCode",
            CredentialFor::ClaudeSubscription => "Claude Code",
            CredentialFor::OpenAi => "Codex and OpenCode",
            CredentialFor::Git(host) if host == GITHUB_HOST => "every agent's git and gh",
            CredentialFor::Git(_) => "every agent's git",
        }
    }

    /// A row in words: what it is for, its Secret and whose it is.
    pub fn describe(&self, row: &CredentialRow) -> String {
        format!(
            "{} ({}) serves {}",
            row.purpose,
            row.secret,
            self.serves(&row.purpose)
        )
    }

    /// The list as a client shows it: for each row a key, its Secret and what
    /// the row does; one line that says so when there is none.
    pub fn entries(&self) -> Vec<(String, String, String)> {
        if self.0.is_empty() {
            return vec![(
                CREDENTIALS_KEY.into(),
                "none".into(),
                "The deck gives its agents no model key and no git token.".into(),
            )];
        }
        self.0
            .iter()
            .map(|row| {
                let what = match &row.purpose {
                    CredentialFor::Anthropic => {
                        format!("an Anthropic API key, sent only to {ANTHROPIC_HOST}")
                    }
                    CredentialFor::ClaudeSubscription => format!(
                        "a Claude subscription token made with claude setup-token, sent only to {ANTHROPIC_HOST}"
                    ),
                    CredentialFor::OpenAi => {
                        format!("an OpenAI API key, sent only to {OPENAI_HOST}")
                    }
                    CredentialFor::Git(host) if host == GITHUB_HOST => format!(
                        "a git token: its key {GIT_BASIC_KEY} is sent only to {host}, and its key {GIT_TOKEN_KEY} only to {GITHUB_API_HOST}"
                    ),
                    CredentialFor::Git(host) => {
                        format!("a git token: its key {GIT_BASIC_KEY} is sent only to {host}")
                    }
                };
                (
                    format!("{CREDENTIALS_KEY}.{}", row.purpose),
                    row.secret.clone(),
                    format!(
                        "The Kubernetes Secret {} holds {what}, for {}. Substrate's gateway adds it to the agent's requests; the agent itself never holds it.",
                        row.secret,
                        self.serves(&row.purpose)
                    ),
                )
            })
            .collect()
    }
}

/// Reads the list for [`super::cluster_deck::Install`]. By hand, because
/// serde's own errors quote the value they could not use.
pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<CredentialList, D::Error> {
    from_value(&toml::Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
}

fn from_value(value: &toml::Value) -> Result<CredentialList, String> {
    let rows = value
        .as_array()
        .ok_or_else(|| format!("{CREDENTIALS_KEY} is not a list"))?;
    let rows = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let row = row.as_table().filter(|row| row.len() == 2);
            let text = |key: &str| row.and_then(|row| row.get(key)?.as_str());
            text("for").zip(text("secret")).ok_or_else(|| {
                format!(
                    "credential {}: it holds what it is for and its Secret, and nothing else",
                    i + 1
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    CredentialList::parse(rows)
}

/// The list of `rows`, for tests: what each is for and its Secret.
#[cfg(test)]
pub(crate) fn listed(rows: &[(&str, &str)]) -> CredentialList {
    CredentialList::parse(rows.iter().copied()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::super::settings::CREDENTIAL_TOKENS;
    use super::*;
    use spec::spec;

    /// A fabricated token of each kind the deck knows, never a real one.
    fn tokens() -> Vec<String> {
        CREDENTIAL_TOKENS
            .iter()
            .map(|(prefix, min)| format!("{prefix}{}", "fake0token1".repeat(min / 11 + 1)))
            .collect()
    }

    /// The same rows given to `prepare` and written in an install file.
    fn both_ways(purpose: &str, secret: &str) -> [Result<CredentialList, String>; 2] {
        let quoted = |text: &str| serde_json::to_string(text).unwrap();
        [
            CredentialList::from_flags(&[format!("{purpose}={secret}")]),
            CredentialList::from_install_file(&format!(
                "credentials = [{{ for = {}, secret = {} }}]",
                quoted(purpose),
                quoted(secret)
            )),
        ]
    }

    /// Scenario: Put a made-up token of every kind the deck knows where each part of a credential goes: in place of what it is for, as a git host, as the whole reference, and as its namespace, Secret and key, both as a `prepare --credential` and in the install file. Each is refused, and no reason holds the token.
    #[spec("substrate/creds/013")]
    #[test]
    fn creds_013_a_token_in_a_credential_is_refused_and_not_repeated() {
        for token in tokens() {
            for (purpose, secret) in [
                (token.clone(), "ns/secret/key".to_string()),
                (format!("git:{token}"), "ns/secret".into()),
                (format!("git:{token}.example.com"), "ns/secret".into()),
                ("anthropic".into(), token.clone()),
                ("claude-subscription".into(), format!("ns/secret/{token}")),
                ("openai".into(), format!("ns/{token}/key")),
                ("openai".into(), format!("{token}/secret/key")),
                ("git:github.com".into(), token.clone()),
                ("git:github.com".into(), format!("ns/{token}")),
                ("git:github.com".into(), format!("ns/secret/{token}")),
                ("anthropic".into(), format!("ns/secret/key {token}")),
                ("anthropic".into(), format!("ns/secret/key\u{202e}{token}")),
            ] {
                for refused in both_ways(&purpose, &secret) {
                    let why = refused.expect_err("refused");
                    assert!(why.starts_with("credential 1: "), "{why}");
                    assert!(!why.contains("fake0token1"), "{why}");
                }
            }
            for file in [
                format!("credentials = \"{token}\""),
                format!("credentials = [\"{token}\"]"),
                format!("credentials = [{{ for = \"openai\", \"{token}\" = \"a/b/c\" }}]"),
                format!(
                    "credentials = [{{ for = \"openai\", secret = \"a/b/c\", value = \"{token}\" }}]"
                ),
                format!("credentials = [{{ for = \"openai\", secret = [\"{token}\"] }}]"),
                format!("credentials = [{token}]"),
            ] {
                let why = CredentialList::from_install_file(&file).expect_err("refused");
                assert!(!why.contains("fake0token1"), "{why}");
            }
            let why = CredentialList::from_flags(std::slice::from_ref(&token)).unwrap_err();
            assert!(
                why.contains("FOR=REF") && !why.contains("fake0token1"),
                "{why}"
            );
        }
    }

    /// Scenario: Give rows of each kind, and wrong ones: a row for something unknown, git hosts that are addresses, single names, wildcards, URLs, in uppercase or another row's, references with too few or too many parts or names Kubernetes cannot store, and a purpose listed twice. The right rows are kept in order, in either way of giving them; each wrong one is refused naming the row and saying what to give.
    #[spec("substrate/creds/003")]
    #[test]
    fn creds_003_each_row_is_checked_and_the_list_keeps_its_order() {
        let flags = [
            "Git:GitHub.com=dad-secrets/git.hub",
            "anthropic=dad-secrets/anthropic/ANTHROPIC_API_KEY_v2_us_east_1_prod",
            "openai=1ns/sk-ai/api.key-1",
            "claude-subscription=dad-secrets/claude/CLAUDE_TOKEN_v1.txt",
            "git:sk-git.internal.example.com=sk-prod/git",
        ]
        .map(String::from);
        let list = CredentialList::from_flags(&flags).unwrap();
        let purposes: Vec<String> = list.rows().iter().map(|r| r.purpose.to_string()).collect();
        assert_eq!(
            purposes,
            [
                "git:github.com",
                "anthropic",
                "openai",
                "claude-subscription",
                "git:sk-git.internal.example.com"
            ]
        );
        assert_eq!(list.namespaces(), ["dad-secrets", "1ns", "sk-prod"]);
        assert_eq!(
            list.secret(&CredentialFor::OpenAi),
            Some("1ns/sk-ai/api.key-1")
        );

        for (purpose, says) in [
            (
                "gemini",
                "anthropic, claude-subscription, openai or git:<host>",
            ),
            ("", "anthropic, claude-subscription, openai or git:<host>"),
            ("git:", "give a host name"),
            ("git:github", "give a host name"),
            ("git:1.2.3.4", "give a host name"),
            ("git:*.example.com", "give a host name"),
            ("git:https://github.com", "give a host name"),
            ("git:github.com:443", "give a host name"),
            ("git:api.github.com", "give git:github.com"),
            ("git:api.anthropic.com", "model provider's"),
            ("git:api.openai.com", "model provider's"),
        ] {
            for refused in both_ways(purpose, "ns/secret") {
                let why = refused.expect_err(purpose);
                assert!(why.contains(says), "{purpose}: {why}");
            }
        }
        // prepare takes FOR in either case; what the install file holds is
        // as prepare wrote it.
        assert!(both_ways("git:GitHub.com", "ns/secret")[1].is_err());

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
            ("dad-secrets", "openai", "key/more"),
        ] {
            let full = format!("{namespace}/{secret}/{key}");
            for refused in both_ways("openai", &full) {
                let why = refused.expect_err(&full);
                assert!(
                    why.contains("credential 1: openai: ") && why.contains("namespace/secret/key"),
                    "{full}: {why}"
                );
            }
            assert_eq!(super::super::egress::credential_uri(&full), None, "{full}");
            if key == "api-key" {
                for refused in both_ways("git:github.com", &format!("{namespace}/{secret}")) {
                    refused.expect_err(&full);
                }
            }
        }
        for refused in both_ways("anthropic", "dad-secrets/anthropic") {
            refused.expect_err("a model key's reference names its key");
        }
        for refused in both_ways("git:github.com", "dad-secrets/github/token") {
            refused.expect_err("a git row's keys are the deck's to know");
        }

        let twice =
            CredentialList::from_flags(&["git:github.com=a/b".into(), "git:GITHUB.com=a/c".into()]);
        let why = twice.unwrap_err();
        assert!(why.contains("git:github.com is listed twice"), "{why}");
    }

    /// Scenario: Show the list of a deck with no credentials, and of one with a row of each kind. The first is one line saying `none`; the second is one line per row, with the Secret's name, which agents it serves and the only hosts it is sent to, and with both Claude rows the key serves OpenCode alone.
    #[spec("substrate/creds/021")]
    #[test]
    fn creds_021_the_list_is_shown_row_by_row_with_what_each_reaches() {
        let none = CredentialList::default().entries();
        assert_eq!(none.len(), 1);
        assert_eq!(
            (none[0].0.as_str(), none[0].1.as_str()),
            ("credentials", "none")
        );

        let list = listed(&[
            ("anthropic", "s/anthropic/api-key"),
            ("claude-subscription", "s/claude/token"),
            ("openai", "s/openai/api-key"),
            ("git:github.com", "s/github"),
            ("git:gitlab.example.com", "s/gitlab"),
        ]);
        let entries = list.entries();
        for (key, secret, says) in [
            (
                "credentials.anthropic",
                "s/anthropic/api-key",
                ["only to api.anthropic.com", "for OpenCode."].as_slice(),
            ),
            (
                "credentials.claude-subscription",
                "s/claude/token",
                &["only to api.anthropic.com", "for Claude Code."],
            ),
            (
                "credentials.openai",
                "s/openai/api-key",
                &["only to api.openai.com", "for Codex and OpenCode."],
            ),
            (
                "credentials.git:github.com",
                "s/github",
                &[
                    "basic is sent only to github.com",
                    "token only to api.github.com",
                ],
            ),
            (
                "credentials.git:gitlab.example.com",
                "s/gitlab",
                &["basic is sent only to gitlab.example.com"],
            ),
        ] {
            let (_, value, what) = entries.iter().find(|(k, ..)| k == key).expect(key);
            assert_eq!(value, secret);
            for said in says {
                assert!(what.contains(said), "{key}: {what}");
            }
        }
        assert_eq!(entries.len(), 5);
        let key_alone = listed(&[("anthropic", "s/anthropic/api-key")]);
        assert!(
            key_alone.entries()[0]
                .2
                .contains("for Claude Code and OpenCode.")
        );
    }
}
