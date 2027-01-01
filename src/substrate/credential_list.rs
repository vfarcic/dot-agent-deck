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
//!   { for = "custom:openrouter.ai", secret = "deck-secrets/openrouter/api-key", env = "OPENROUTER_API_KEY" },
//! ]
//! ```
//!
//! What each row reaches is [`super::credentials`]'s. Three places check a
//! row: the chart's schema, `cluster-deck prepare --credential` and the deck
//! when it starts; `substrate/creds/018` compares them. No refusal repeats a
//! reference, which may be a credential pasted by mistake.

use serde::Deserialize as _;

use super::credentials::{ANTHROPIC_HOST, GIT_BASIC_KEY, GIT_TOKEN_KEY, GITHUB_API_HOST};
use super::credentials::{GITHUB_HOST, OPENAI_HOST, all_vars, sent};
use super::repository::holds_credential;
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
const CUSTOM_PREFIX: &str = "custom:";

/// The header and the text before the key a custom row sends unless it names
/// others.
const DEFAULT_HEADER: &str = "authorization";
const DEFAULT_PREFIX: &str = "Bearer ";

/// The most credentials one host gets: Substrate's limit on the headers its
/// gateway replaces for a host.
const MAX_PER_HOST: usize = 16;

/// The longest prefix a custom row takes.
const MAX_PREFIX: usize = 64;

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
    /// Any other key sent to this host, a lowercase DNS name.
    Custom(String, Custom),
}

impl CredentialFor {
    /// `value` as a row's `for`, or why it is refused, without repeating it.
    /// A custom row's `sent` is not checked here.
    fn parse(value: &str, sent: Custom) -> Result<Self, String> {
        if let Some(host) = value.strip_prefix(CUSTOM_PREFIX) {
            return Ok(Self::Custom(one_host(CUSTOM_PREFIX, host)?, sent));
        }
        Ok(match value {
            ANTHROPIC => Self::Anthropic,
            CLAUDE_SUBSCRIPTION => Self::ClaudeSubscription,
            OPENAI => Self::OpenAi,
            _ => {
                let host = value.strip_prefix(GIT_PREFIX).ok_or_else(|| {
                    format!(
                        "it is for {ANTHROPIC}, {CLAUDE_SUBSCRIPTION}, {OPENAI}, {GIT_PREFIX}<host> or {CUSTOM_PREFIX}<host>, such as {GIT_PREFIX}{GITHUB_HOST}"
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
            Self::Custom(host, _) => write!(f, "{CUSTOM_PREFIX}{host}"),
        }
    }
}

/// How a custom row's key is sent.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct Custom {
    /// The variable the agent reads, which holds a placeholder.
    pub env: String,
    /// The header the gateway replaces, lowercase.
    pub header: String,
    /// What the gateway writes before the Secret's value.
    pub prefix: String,
}

impl Custom {
    /// The fields a row gives, with the defaults for those it leaves out. The
    /// header is kept in lowercase.
    fn given(env: Option<&str>, header: Option<&str>, prefix: Option<&str>) -> Self {
        Self {
            env: env.unwrap_or_default().into(),
            header: lowercase(header.unwrap_or(DEFAULT_HEADER)),
            prefix: prefix.unwrap_or(DEFAULT_PREFIX).into(),
        }
    }

    /// Why a field cannot be used, without repeating it.
    pub(super) fn check(&self) -> Result<(), String> {
        let Self {
            env,
            header,
            prefix,
        } = self;
        if [env, header, prefix]
            .into_iter()
            .any(|v| holds_credential(v))
        {
            return Err(
                "env, header or prefix looks like a key: the key goes in the Secret".into(),
            );
        }
        if env.is_empty() {
            return Err(
                "give env, the variable the agent reads the key from, such as OPENROUTER_API_KEY"
                    .into(),
            );
        }
        let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        if env.len() > 128 || !env.bytes().all(word) || env.as_bytes()[0].is_ascii_digit() {
            return Err(
                "env is not a variable name: use letters, digits and _, not starting with a digit"
                    .into(),
            );
        }
        if super::actor_env::is_decks_own(env) {
            return Err(format!(
                "env is {env}, which the deck itself sets: name the variable your agent reads the key from"
            ));
        }
        // The loader acts on these before the agent starts, whatever they hold.
        if env.starts_with("LD_") {
            return Err(format!(
                "env is {env}, and names starting with LD_ change how programs start: name the variable your agent reads the key from"
            ));
        }
        if header.is_empty() || header.len() > 128 || !header.bytes().all(|b| word(b) || b == b'-')
        {
            return Err("header is not a header name: use letters, digits, - and _".into());
        }
        if RESERVED_HEADERS.contains(&header.as_str()) {
            return Err(format!(
                "header is {header}, which HTTP needs for itself: name the header the key is sent in"
            ));
        }
        if prefix.len() > MAX_PREFIX
            || prefix.starts_with(' ')
            || !prefix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" ._=:/-".contains(&b))
        {
            return Err(format!(
                "prefix has a character it cannot hold: use up to {MAX_PREFIX} letters, digits, spaces and . _ = : / -, not starting with a space"
            ));
        }
        Ok(())
    }
}

/// The headers no key goes in: the gateway refuses to change `host`, and the
/// others say how the request itself is carried.
const RESERVED_HEADERS: [&str; 15] = [
    "host",
    "connection",
    "content-encoding",
    "content-length",
    "content-type",
    "expect",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "via",
];

/// `host` as the one a row starting `kind` names, or why it is refused.
pub(super) fn one_host(kind: &str, host: &str) -> Result<String, String> {
    // Each host becomes a rule of the agent's egress policy, which matches
    // DNS names with at least one dot and no address.
    if !is_host_name(host)
        || host.bytes().any(|b| b.is_ascii_uppercase())
        || !host.contains('.')
        || host
            .split('.')
            .all(|l| l.bytes().all(|b| b.is_ascii_digit()))
        || holds_credential(host)
    {
        return Err(format!(
            "after {kind} give a host name in lowercase, such as {GITHUB_HOST} or gitlab.example.com, without a scheme, port, path, wildcard or address"
        ));
    }
    Ok(host.to_string())
}

/// `host` as a git row's, or why it is refused.
pub(super) fn git_host(host: &str) -> Result<String, String> {
    let host = one_host(GIT_PREFIX, host)?;
    // These take another row's credential in the header git's would go in.
    if host == GITHUB_API_HOST {
        return Err(format!(
            "give {GIT_PREFIX}{GITHUB_HOST}, whose token is sent to {GITHUB_API_HOST} too"
        ));
    }
    if host == ANTHROPIC_HOST || host == OPENAI_HOST {
        return Err("that host is a model provider's, not a git host".into());
    }
    Ok(host)
}

/// `text` in lowercase, unless it holds a credential, which would no longer be
/// known as one and is refused as it is.
fn lowercase(text: &str) -> String {
    match holds_credential(text) {
        true => text.to_string(),
        false => text.to_ascii_lowercase(),
    }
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
    fn parse(purpose: &str, secret: &str, sent: Custom) -> Result<Self, String> {
        let purpose = CredentialFor::parse(purpose, sent)?;
        let checked = hidden_characters_refused(secret).and_then(|()| match &purpose {
            CredentialFor::Git(_) => validate_secret_name(secret),
            CredentialFor::Custom(_, sent) => {
                validate_secret_ref(secret).and_then(|()| sent.check())
            }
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

    /// The row's fields and their values, as the chart's values and the
    /// install file name them; a custom row's defaults are left out.
    pub fn fields(&self) -> Vec<(&'static str, String)> {
        let mut fields = vec![
            ("for", self.purpose.to_string()),
            ("secret", self.secret.clone()),
        ];
        fields.extend(self.options());
        fields
    }

    /// The fields only a custom row has. `env` is last, so that the row
    /// written as one text never ends in a prefix's space.
    fn options(&self) -> Vec<(&'static str, String)> {
        let CredentialFor::Custom(_, sent) = &self.purpose else {
            return Vec::new();
        };
        let mut options = Vec::new();
        if sent.header != DEFAULT_HEADER {
            options.push(("header", sent.header.clone()));
        }
        if sent.prefix != DEFAULT_PREFIX {
            options.push(("prefix", sent.prefix.clone()));
        }
        options.push(("env", sent.env.clone()));
        options
    }

    /// The row's REF in `--credential FOR=REF`: its Secret, and a custom
    /// row's other fields after it. [`CredentialList::from_flags`] reads it
    /// back as the same row.
    pub fn reference(&self) -> String {
        let options = self.options();
        let options = options.iter().map(|(key, value)| format!(",{key}={value}"));
        std::iter::once(self.secret.clone())
            .chain(options)
            .collect()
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

/// A REF a person typed, without the blanks and line breaks around it. The
/// spaces that end a custom row's prefix (`prefix=Key `) are part of it: the
/// gateway writes the key right after them.
pub fn typed_reference(text: &str) -> &str {
    let text = text.trim_start();
    let cut = text.trim_end();
    let last = cut.rsplit(',').next().and_then(|last| last.split_once('='));
    if last.is_none_or(|(key, value)| key.trim() != "prefix" || value.is_empty()) {
        return cut;
    }
    let after = &text[cut.len()..];
    let spaces = after.len() - after.trim_start_matches(' ').len();
    &text[..cut.len() + spaces]
}

/// `reference`, a custom row's REF, as its Secret and how its key is sent. A
/// refusal repeats nothing of it.
fn custom_reference(reference: &str) -> Result<(&str, Custom), String> {
    let mut parts = reference.split(',');
    let secret = parts.next().unwrap_or_default();
    let (mut env, mut header, mut prefix) = (None, None, None);
    for part in parts {
        let known = part.split_once('=').and_then(|(key, value)| {
            let field = match key.trim() {
                "env" => &mut env,
                "header" => &mut header,
                "prefix" => &mut prefix,
                _ => return None,
            };
            field.replace(value).is_none().then_some(())
        });
        known.ok_or(
            "after the Secret give env=NAME, and header=NAME or prefix=TEXT when they are not the defaults, each once, separated by commas",
        )?;
    }
    Ok((secret, Custom::given(env, header, prefix)))
}

/// The deck's credentials: any number of rows, at most one for each purpose,
/// for each header of a host and for each variable.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CredentialList(Vec<CredentialRow>);

impl CredentialList {
    /// The list of `rows`, each checked on its own or why it was refused.
    fn of(rows: impl IntoIterator<Item = Result<CredentialRow, String>>) -> Result<Self, String> {
        let mut list = Self::default();
        for (i, row) in rows.into_iter().enumerate() {
            let row = row.map_err(|why| format!("credential {}: {why}", i + 1))?;
            if list.secret(&row.purpose).is_some() {
                return Err(format!(
                    "credential {}: {} is listed twice: give it one Secret",
                    i + 1,
                    row.purpose
                ));
            }
            if let Some(why) = list.0.iter().find_map(|other| clash(&row, other)) {
                return Err(format!("credential {}: {}: {why}", i + 1, row.purpose));
            }
            let hosts = list.0.iter().flat_map(|other| sent(&other.purpose));
            let hosts: Vec<String> = hosts.map(|(_, host)| host).collect();
            let full = |host: &str| hosts.iter().filter(|h| *h == host).count() == MAX_PER_HOST;
            if let Some((_, host)) = sent(&row.purpose).iter().find(|(_, host)| full(host)) {
                return Err(format!(
                    "credential {}: {}: {host} already has {MAX_PER_HOST} credentials, the most Substrate takes for one host",
                    i + 1,
                    row.purpose
                ));
            }
            list.0.push(row);
        }
        Ok(list)
    }

    /// The list of `rows`, each a FOR and its REF as `--credential` takes
    /// them.
    fn parse<'a>(rows: impl IntoIterator<Item = (&'a str, &'a str)>) -> Result<Self, String> {
        Self::of(rows.into_iter().map(|(purpose, reference)| {
            let (secret, sent) = if purpose.starts_with(CUSTOM_PREFIX) {
                custom_reference(reference)?
            } else {
                (reference, Custom::given(None, None, None))
            };
            CredentialRow::parse(purpose, secret, sent)
        }))
    }

    /// The list `cluster-deck prepare` is given, each row as `FOR=REF`, with
    /// FOR in either case.
    pub fn from_flags(flags: &[String]) -> Result<Self, String> {
        let rows = flags
            .iter()
            .enumerate()
            .map(|(i, flag)| {
                let row = flag.split_once('=');
                let row = row.map(|(purpose, secret)| (lowercase(purpose), secret));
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

    /// Its rows for git hosts alone.
    pub fn for_git(&self) -> Self {
        let git = |row: &&CredentialRow| matches!(row.purpose, CredentialFor::Git(_));
        Self(self.0.iter().filter(git).cloned().collect())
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
    /// Claude Code uses the subscription and leaves the key to OpenCode
    /// and Pi.
    pub fn serves(&self, purpose: &CredentialFor) -> &'static str {
        match purpose {
            CredentialFor::Anthropic
                if self.secret(&CredentialFor::ClaudeSubscription).is_some() =>
            {
                "OpenCode and Pi"
            }
            CredentialFor::Anthropic => "Claude Code, OpenCode and Pi",
            CredentialFor::ClaudeSubscription => "Claude Code",
            CredentialFor::OpenAi => "Codex, OpenCode and Pi",
            CredentialFor::Git(host) if host == GITHUB_HOST => "every agent's git and gh",
            CredentialFor::Git(_) => "every agent's git",
            CredentialFor::Custom(..) => "every agent",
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

    /// The list as a client shows it: for each row a key, its REF
    /// ([`CredentialRow::reference`]) and what the row does; one line that
    /// says so when there is none.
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
                    CredentialFor::Custom(host, sent) => format!(
                        "a key that agents read from {}, sent only to {host} in the header {}",
                        sent.env, sent.header
                    ),
                };
                (
                    format!("{CREDENTIALS_KEY}.{}", row.purpose),
                    row.reference(),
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
    CredentialList::of(rows.iter().map(|row| {
        let text = |key: &str| row.get(key).and_then(toml::Value::as_str);
        let purpose = text("for").unwrap_or_default();
        let (known, holds): (&[&str], &str) = if purpose.starts_with(CUSTOM_PREFIX) {
            let known = &["for", "secret", "env", "header", "prefix"];
            (known, "what it is for, its Secret, env, header and prefix")
        } else {
            (&["for", "secret"], "what it is for and its Secret")
        };
        let secret = text("secret")
            .filter(|_| text("for").is_some())
            .filter(|_| {
                row.as_table().is_some_and(|row| {
                    row.iter()
                        .all(|(key, value)| known.contains(&key.as_str()) && value.is_str())
                })
            })
            .ok_or_else(|| format!("it holds {holds}, and nothing else"))?;
        let sent = Custom::given(text("env"), text("header"), text("prefix"));
        CredentialRow::parse(purpose, secret, sent)
    }))
}

/// Why `row` cannot stand beside `other`: both set one header of a host, so
/// the gateway could send one key only, or both give the agent one variable.
fn clash(row: &CredentialRow, other: &CredentialRow) -> Option<String> {
    let others = sent(&other.purpose);
    sent(&row.purpose).iter().find_map(|(credential, host)| {
        others.iter().find_map(|(taken, at)| {
            if host == at && credential.header() == taken.header() {
                return Some(format!(
                    "{} already sets the header {} for {host}: list one of them",
                    other.purpose,
                    credential.header()
                ));
            }
            let vars = all_vars(taken);
            let var = all_vars(credential)
                .into_iter()
                .find(|v| vars.contains(v))?;
            Some(format!(
                "{} already gives the agent {var}: name another variable",
                other.purpose
            ))
        })
    })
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
                "anthropic, claude-subscription, openai, git:<host> or custom:<host>",
            ),
            (
                "",
                "anthropic, claude-subscription, openai, git:<host> or custom:<host>",
            ),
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

    /// A typed REF loses the blanks around it, but not those of its prefix.
    #[test]
    fn a_typed_prefix_keeps_its_last_space() {
        for (typed, kept) in [
            (" a/b/c,env=K,prefix=Key ", "a/b/c,env=K,prefix=Key "),
            ("a/b/c,env=K, prefix=Key \r\n ", "a/b/c,env=K, prefix=Key "),
            ("a/b/c,prefix=Key ,env=K \n", "a/b/c,prefix=Key ,env=K"),
            ("a/b/c,env=K,prefix= ", "a/b/c,env=K,prefix="),
            ("\ta/b/c \n", "a/b/c"),
            ("  ", ""),
        ] {
            assert_eq!(typed_reference(typed), kept, "{typed:?}");
        }
    }

    /// Scenario: Give custom rows as a `prepare --credential`: with only a host, a Secret and a variable, and with a header and a prefix of its own, an empty one among them. The first gets `authorization` and `Bearer `, each row written out again is the same row, and the install file's fields make the same list. Wrong hosts, variables, headers and prefixes, fields given twice or unknown, a made-up token in any of them, and rows that take another's header or variable are each refused, saying why.
    #[spec("substrate/creds/023")]
    #[test]
    fn creds_023_a_custom_row_is_checked_and_reads_back_the_same() {
        let flags = [
            "Custom:OpenRouter.ai=s/openrouter/key,env=OPENROUTER_API_KEY",
            "custom:me.openai.azure.com=s/azure/key,header=Api-Key,prefix=,env=AZURE_OPENAI_API_KEY",
            "custom:models.example.com=s/own/key,env=MODELS_KEY,prefix=Token ",
            "custom:models.example.com=s/own/tenant,header=x-tenant,prefix=,env=TENANT_KEY",
        ]
        .map(String::from);
        let list = CredentialList::from_flags(&flags).unwrap();
        let sent: Vec<&Custom> = list
            .rows()
            .iter()
            .map(|row| match &row.purpose {
                CredentialFor::Custom(_, sent) => sent,
                other => panic!("{other}"),
            })
            .collect();
        let custom = |env: &str, header: &str, prefix: &str| Custom {
            env: env.into(),
            header: header.into(),
            prefix: prefix.into(),
        };
        assert_eq!(
            sent,
            [
                &custom("OPENROUTER_API_KEY", "authorization", "Bearer "),
                &custom("AZURE_OPENAI_API_KEY", "api-key", ""),
                &custom("MODELS_KEY", "authorization", "Token "),
                &custom("TENANT_KEY", "x-tenant", ""),
            ]
        );
        // What a client holds of each row, trimmed as an edit trims it, is
        // the row again, and so are the fields of the install file.
        let again: Vec<String> = list
            .entries()
            .iter()
            .map(|(key, value, _)| format!("{}={}", &key["credentials.".len()..], value.trim()))
            .collect();
        assert_eq!(CredentialList::from_flags(&again).unwrap(), list);
        assert_eq!(
            again[2],
            "custom:models.example.com=s/own/key,prefix=Token ,env=MODELS_KEY"
        );
        let rows: Vec<String> = list
            .rows()
            .iter()
            .map(|row| {
                let fields: Vec<String> = row
                    .fields()
                    .iter()
                    .map(|(key, value)| format!("{key} = {value:?}"))
                    .collect();
                format!("{{ {} }}", fields.join(", "))
            })
            .collect();
        let file = format!("credentials = [{}]", rows.join(", "));
        assert_eq!(CredentialList::from_install_file(&file).unwrap(), list);
        let (_, _, what) = &list.entries()[1];
        assert!(
            what.contains("only to me.openai.azure.com in the header api-key")
                && what.contains("AZURE_OPENAI_API_KEY")
                && what.contains("for every agent."),
            "{what}"
        );

        let long = "P".repeat(MAX_PREFIX + 1);
        for (row, says) in [
            ("custom:=a/b/c,env=K", "after custom: give a host name"),
            ("custom:gateway=a/b/c,env=K", "give a host name"),
            ("custom:*.example.com=a/b/c,env=K", "give a host name"),
            ("custom:10.0.0.1=a/b/c,env=K", "give a host name"),
            (
                "custom:https://x.example.com=a/b/c,env=K",
                "give a host name",
            ),
            ("custom:x.example.com:8443=a/b/c,env=K", "give a host name"),
            ("custom:x.example.com=a/b,env=K", "namespace/secret/key"),
            ("custom:x.example.com=a/b/c", "give env"),
            ("custom:x.example.com=a/b/c,env=", "give env"),
            ("custom:x.example.com=a/b/c,env=1K", "not a variable name"),
            (
                "custom:x.example.com=a/b/c,env=MY-KEY",
                "not a variable name",
            ),
            (
                "custom:x.example.com=a/b/c,env=PATH",
                "the deck itself sets",
            ),
            (
                "custom:x.example.com=a/b/c,env=DOT_AGENT_DECK_PANE_ID",
                "the deck itself sets",
            ),
            (
                "custom:x.example.com=a/b/c,env=GIT_CONFIG_COUNT",
                "the deck itself sets",
            ),
            (
                "custom:x.example.com=a/b/c,env=LD_TRACE_LOADED_OBJECTS",
                "names starting with LD_ change how programs start",
            ),
            (
                "custom:x.example.com=a/b/c,env=K,header=",
                "not a header name",
            ),
            (
                "custom:x.example.com=a/b/c,env=K,header=x key",
                "not a header name",
            ),
            ("custom:x.example.com=a/b/c,env=K,header=Host", "HTTP needs"),
            (
                "custom:x.example.com=a/b/c,env=K,header=content-length",
                "HTTP needs",
            ),
            (
                "custom:x.example.com=a/b/c,env=K,prefix= x",
                "prefix has a character",
            ),
            (
                "custom:x.example.com=a/b/c,env=K,prefix=\"x",
                "prefix has a character",
            ),
            (
                &format!("custom:x.example.com=a/b/c,env=K,prefix={long}"),
                "prefix has a character",
            ),
            ("custom:x.example.com=a/b/c,env=K,env=L", "each once"),
            ("custom:x.example.com=a/b/c,env=K,port=1", "each once"),
            ("custom:x.example.com=a/b/c,env=K,", "each once"),
            ("openai=a/b/c,env=K", "namespace/secret/key"),
        ] {
            let why = CredentialList::from_flags(&[row.to_string()]).expect_err(row);
            assert!(why.contains(says), "{row}: {why}");
        }
        for file in [
            "{ for = \"custom:x.example.com\", secret = \"a/b/c\", env = \"K\", port = \"1\" }",
            "{ for = \"custom:x.example.com\", secret = \"a/b/c\", env = 1 }",
            "{ for = \"openai\", secret = \"a/b/c\", env = \"K\" }",
        ] {
            let why = CredentialList::from_install_file(&format!("credentials = [{file}]"));
            assert!(why.unwrap_err().contains("and nothing else"), "{file}");
        }

        for token in tokens() {
            for row in [
                format!("custom:{token}.example.com=a/b/c,env=K"),
                format!("custom:x.example.com={token}"),
                format!("custom:x.example.com=a/b/{token},env=K"),
                format!("custom:x.example.com=a/b/c,env={token}"),
                format!("custom:x.example.com=a/b/c,env=K,header={token}"),
                format!("custom:x.example.com=a/b/c,env=K,prefix=Bearer {token}"),
                format!("custom:x.example.com=a/b/c,env=K,{token}"),
            ] {
                let why = CredentialList::from_flags(&[row]).expect_err("refused");
                assert!(!why.contains("fake0token1"), "{why}");
            }
            let why = CredentialList::from_flags(&[format!("custom:x.example.com={token}")]);
            assert!(why.unwrap_err().contains("never the key itself"));
        }

        // One header of a host and one variable belong to one row, whichever
        // is listed first and however the header is written.
        for (one, other, says) in [
            (
                "anthropic=a/b/c",
                "custom:api.anthropic.com=a/b/d,header=X-API-Key,prefix=,env=K",
                "header x-api-key for api.anthropic.com",
            ),
            (
                "claude-subscription=a/b/c",
                "custom:api.anthropic.com=a/b/d,env=K",
                "header authorization for api.anthropic.com",
            ),
            (
                "openai=a/b/c",
                "custom:API.openai.com=a/b/d,header=Authorization,env=K",
                "header authorization for api.openai.com",
            ),
            (
                "git:github.com=a/b",
                "custom:api.github.com=a/b/d,env=K",
                "header authorization for api.github.com",
            ),
            (
                "git:gitlab.example.com=a/b",
                "custom:gitlab.example.com=a/b/d,env=K",
                "header authorization for gitlab.example.com",
            ),
            (
                "custom:x.example.com=a/b/c,env=K",
                "custom:x.example.com=a/b/d,env=L,prefix=",
                "header authorization for x.example.com",
            ),
            (
                "openai=a/b/c",
                "custom:x.example.com=a/b/d,env=CODEX_API_KEY",
                "already gives the agent CODEX_API_KEY",
            ),
            (
                "git:github.com=a/b",
                "custom:x.example.com=a/b/d,env=GH_TOKEN",
                "already gives the agent GH_TOKEN",
            ),
            (
                "custom:x.example.com=a/b/c,env=K",
                "custom:y.example.com=a/b/d,env=K",
                "already gives the agent K",
            ),
        ] {
            for rows in [[one, other], [other, one]] {
                let why = CredentialList::from_flags(&rows.map(String::from)).expect_err(other);
                assert!(
                    why.starts_with("credential 2: ") && why.contains(says),
                    "{rows:?}: {why}"
                );
            }
        }
        CredentialList::from_flags(&["anthropic=a/b/c".into(), "claude-subscription=a/b/d".into()])
            .expect("both Anthropic kinds are still one list");
    }

    /// Scenario: Show the list of a deck with no credentials, and of one with a row of each kind. The first is one line saying `none`; the second is one line per row, with the Secret's name, which agents it serves and the only hosts it is sent to, and with both Claude rows the key serves OpenCode and Pi, not Claude Code.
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
                ["only to api.anthropic.com", "for OpenCode and Pi."].as_slice(),
            ),
            (
                "credentials.claude-subscription",
                "s/claude/token",
                &["only to api.anthropic.com", "for Claude Code."],
            ),
            (
                "credentials.openai",
                "s/openai/api-key",
                &["only to api.openai.com", "for Codex, OpenCode and Pi."],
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
                .contains("for Claude Code, OpenCode and Pi.")
        );
    }
}
