//! PRD #2662 M9a: the repository an agent on a cluster deck starts from, and
//! how big its sandbox is.
//!
//! An agent in a sandbox has none of a person's files, so a start names a git
//! repository in place of a directory ([`RepositorySource`]). The agent's host
//! clones it over HTTPS, the one way through the gateway, which adds the git
//! host's credential where the deck has one. The deck itself runs no git: it
//! checks what the person typed and tells the host what to clone
//! ([`prepare`]).

// The deck places agents in a sandbox only on Unix; on Windows the checks
// are compiled for their tests alone.
#![cfg_attr(not(unix), allow(dead_code))]

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::settings::{SizeSettings, hidden_characters_refused};
use super::sizes::{AgentSize, Given};
use super::team_branches::Team;
use crate::agent_link::frame::{Checkout, NewBranches};
use crate::agent_pty::SpawnOptions;
use crate::project_config::BranchPatterns;
use crate::untrusted_text::visible;

/// How long the deck reads a repository at most, the wait for its turn and
/// the start of a sandbox included.
pub(crate) const READING_LIMIT: Duration = Duration::from_secs(10 * 60);

/// How long a client waits for the reading: the deck answers before, with
/// why. The rest is for deleting the sandbox.
pub const READING_CLIENT_LIMIT: Duration = READING_LIMIT.saturating_add(Duration::from_secs(300));

/// The repository a start names
/// ([`crate::daemon_protocol::AttachRequest::StartAgent`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositorySource {
    /// As a person types or pastes it; [`clone_url`] reads it.
    pub url: String,
    /// The repository's default branch when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The folder of the repository the agent starts in; its top when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdirectory: Option<String>,
    /// PRD #2662 M9f: the start the deck prepared for it
    /// ([`PreparedRepositoryStart::prepared`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared: Option<String>,
    /// The commit the deck pinned the start to. Never on the wire: the deck
    /// takes it from what it prepared.
    #[serde(skip)]
    pub commit: Option<String>,
    /// The branches the agent's host creates first. Never on the wire, as the
    /// commit.
    #[serde(skip)]
    pub new_branches: Option<NewBranches>,
}

/// PRD #2662 M9f: what starting from a repository would run, at its branch's
/// newest commit ([`crate::daemon_protocol::AttachRequest::ResolveRepository`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedRepository {
    /// Its canonical URL, which trust in it is kept under.
    pub url: String,
    #[serde(default)]
    pub branch: Option<String>,
    pub commit: String,
    /// Each team of its project file, or the one agent that was asked about.
    #[serde(default)]
    pub starts: Vec<RepositoryStart>,
}

/// One thing a repository can start.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryStart {
    /// The team's name; absent for a single agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestration: Option<String>,
    /// The folder of the repository its agents start in; its top when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub on_demand: bool,
    pub roles: Vec<RepositoryRole>,
    /// How its branches are named; absent for a single agent, which has none
    /// of the deck's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branches: Option<BranchPatterns>,
    /// The size it is given for the sandbox of each of its agents
    /// ([`crate::substrate::repository_review::all_with_size`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<SizeSettings>,
    pub trust: RepositoryTrust,
    /// What names everything above at this commit: a preparation gives it
    /// back, and is refused when the deck works out another one.
    pub digest: String,
    /// The state of the deck's approvals `trust` was read from: a person's
    /// approval of what is shown names it, and counts only while no trust in
    /// the repository was taken back since.
    #[serde(default)]
    pub revision: u64,
}

/// One role of a [`RepositoryStart`], and what decides what it may do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryRole {
    /// Empty for a single agent.
    pub name: String,
    /// Whether it is the orchestrator.
    #[serde(default)]
    pub start: bool,
    /// Its agent's name; empty for one the deck does not know.
    pub agent: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Each credential the deck signs it in with: where, how, and the Secret
    /// that holds it, never its value.
    #[serde(default)]
    pub credentials: Vec<String>,
    /// The repository's files its agent takes permissions from.
    #[serde(default)]
    pub files: Vec<String>,
    /// Why any change to the repository asks again; absent when only a change
    /// to one of its files does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub any_change: Option<String>,
    /// Its sandbox's, and who named it.
    #[serde(default)]
    pub size: AgentSize,
    /// The image the project file names for it, which an approval of the
    /// start grants, whatever image this start runs. Absent when it names
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_image: Option<String>,
}

impl RepositoryStart {
    /// Give each of its agents the size `given`.
    pub(crate) fn give(&mut self, given: Option<&Given>) {
        let Some(given) = given else { return };
        for role in &mut self.roles {
            role.size.over(&given.size, given.by);
        }
        self.size = Some(given.size.clone());
    }

    /// What its branches are named after; `None` for a single agent.
    pub fn team(&self) -> Option<Team<'_>> {
        let workers = self.roles.iter().filter(|role| !role.start);
        Some(Team {
            name: self.orchestration.as_deref()?,
            workers: workers.map(|role| role.name.as_str()).collect(),
            on_demand: self.on_demand,
        })
    }
}

/// Whether the deck starts it with nobody asked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RepositoryTrust {
    /// Yes; with what its roles are told that changed since the last start.
    Trusted {
        #[serde(default)]
        news: Vec<String>,
    },
    /// No person started it on this deck, or its trust was taken back.
    #[default]
    New,
    /// What decides what its roles may do changed since a person did.
    Changed {
        #[serde(default)]
        changes: Vec<String>,
    },
    /// A state a newer deck names: read as one that asks.
    #[serde(other)]
    Unknown,
}

/// PRD #2662 M9f: a start the deck keeps, pinned to its commit
/// ([`crate::daemon_protocol::AttachRequest::PrepareRepositoryOrchestration`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedRepositoryStart {
    /// What each agent's start names it by ([`RepositorySource::prepared`]).
    pub prepared: String,
    /// The team's directory on the deck: its orchestration's
    /// `orchestration_cwd`.
    pub project_dir: String,
    /// What its roles are told that changed since the last start.
    #[serde(default)]
    pub news: Vec<String>,
}

/// PRD #2662 M9h: why an agent that did start, or that no person started,
/// is not started again.
pub(crate) const NOT_AGAIN: &str = "that agent cannot be started again: close it, and start it \
     from the New agent form. Nothing was started.";

/// PRD #2662 M9h: what a start that failed was given, or (M9i) the start of an
/// agent that was stopped at its memory limit, for a person to start it
/// again from the form ([`crate::daemon_protocol::AttachRequest::ReadStart`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartAgain {
    pub repository: RepositorySource,
    /// The team's name; absent for a single agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestration: Option<String>,
    /// The single agent's, as it was typed; absent for a team.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dispatcher: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// How its branches were named, when not as its project file says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branches: Option<BranchPatterns>,
    /// The size a person gave each of its agents; after [`Self::stopped_at`],
    /// with the memory suggested instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<SizeSettings>,
    /// PRD #2662 M9i: the memory of an agent that used more than it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_at: Option<String>,
}

impl StartAgain {
    /// PRD #2662 M9i: what both clients say above the form that starts an
    /// agent again that was stopped at its memory limit.
    pub fn stopped_note(&self) -> Option<String> {
        let had = visible(self.stopped_at.as_ref()?);
        let memory = visible(self.size.as_ref()?.memory.as_ref()?);
        let note = super::repository_review::STOPPED_NOTE;
        Some(note.replace("{had}", &had).replace("{memory}", &memory))
    }
}

/// PRD #2662 M9f: the branches a team's run has in its repository, which stay
/// when it is closed. They are known by name alone: one that was deleted, or
/// that a failed start may not have created, is among them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftBranches {
    pub url: String,
    /// The team's base branch first; a single dispatched agent's one.
    pub branches: Vec<String>,
}

impl LeftBranches {
    /// What a close says about them, before [`Self::delete_command`].
    pub fn note(&self) -> String {
        let base = self.branches.first().map(|base| visible(base));
        if self.branches.len() == 1 {
            return format!(
                "The branch {} may still be in {}. Take the finished work from it first. This then \
                 deletes it, run in a clone:",
                base.unwrap_or_default(),
                visible(&self.url)
            );
        }
        format!(
            "The team's branches may still be in {}. Take the finished work from {} first. This then \
             deletes them, run in a clone:",
            visible(&self.url),
            base.unwrap_or_default()
        )
    }

    /// The command that deletes them, a line for each. Full names, so that
    /// one that is gone already stops nothing.
    pub fn delete_command(&self) -> Vec<String> {
        let quoted = |word: &str| crate::platform::paths::shell_quote_if_needed(&visible(word));
        let mut lines = vec![format!("git push {} --delete", quoted(&self.url))];
        for branch in &self.branches {
            if let Some(last) = lines.last_mut() {
                last.push_str(" \\");
            }
            lines.push(format!("  {}", quoted(&format!("refs/heads/{branch}"))));
        }
        lines
    }
}

/// What came of a person's start ([`RepositoryStart`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepositoryAnswer {
    Prepared(PreparedRepositoryStart),
    /// Nothing: the deck does not trust it as it was reviewed. This is the
    /// start as it stands now, to be reviewed again.
    Asks(ResolvedRepository),
}

/// What a start is compared with: what is started, and in which folder of
/// the repository, since the agent reads its settings from there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started {
    pub launch: Launch,
    /// The repository's top when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

/// The team of one name, or a single agent of one kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Launch {
    Team(String),
    Agent(String),
}

#[cfg(test)]
impl Started {
    pub(crate) fn team(name: &str, folder: Option<&str>) -> Self {
        Self {
            launch: Launch::Team(name.into()),
            folder: folder.map(String::from),
        }
    }

    pub(crate) fn agent(kind: &str, folder: Option<&str>) -> Self {
        Self {
            launch: Launch::Agent(kind.into()),
            folder: folder.map(String::from),
        }
    }
}

/// What a running agent was approved as, kept with it in the actor map: a new
/// run of it in the sandbox it has starts only while that approval is there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovedStart {
    /// The repository's canonical URL.
    pub url: String,
    pub started: Started,
    /// The agent it runs, and the credentials the deck signed it in with
    /// ([`super::repository_trust::credentials_of`]).
    #[serde(default)]
    pub agent: Option<crate::event::AgentType>,
    #[serde(default)]
    pub credentials: Vec<String>,
}

/// The longest repository URL the deck takes.
const MAX_URL_BYTES: usize = 2048;

const NEEDS_A_REPOSITORY: &str = "this deck runs its agents in sandboxes in its cluster, so it \
     starts agents from a git repository, not from a directory. Nothing was started.";

pub(super) const NOT_FOR_SHELLS: &str = "this deck runs agents, not shells: give the command that starts an \
     agent, such as claude. Nothing was started.";

/// Why a client that does not know starts from a repository cannot review one.
pub(crate) const NEEDS_A_NEWER_CLIENT: &str = "this start is from a repository, which this \
     version of DOT Deck cannot show: upgrade it to review the start.";

/// Why an answer to a start that waits changes nothing.
pub(crate) const ANSWERED: &str = "that start no longer waits: it was answered in another \
     client, or another request took its place. Your answer changed nothing.";

/// Why a deck on a machine refuses a start that names a repository, a size or
/// an image.
pub const ONLY_ON_A_CLUSTER_DECK: &str = "only a deck in a cluster starts agents from a \
     repository or takes a size or an image: this deck starts them in a directory of its own machine. \
     Nothing was started.";

/// It never repeats the value, which may hold a token.
const NOT_A_REPOSITORY: &str = "the repository must be an HTTPS URL such as \
     https://github.com/acme/widgets, with no password, query or trailing slash. Nothing was \
     started.";

const NOT_A_BRANCH: &str = "the branch is not a name git takes for one. Nothing was started.";

const NOT_A_SUBDIRECTORY: &str = "the subdirectory must be a folder inside the repository, such \
     as packages/app. Nothing was started.";

/// PRD #2662 M9a audit 1: why a repository, branch or subdirectory shaped
/// like a credential is refused. Never the value.
const LOOKS_LIKE_A_CREDENTIAL: &str = "the repository, branch or subdirectory looks like a \
     credential (a token or a key), which is never typed into a start: the deck's git credential \
     reaches the repository through the credentials list it was installed with. Nothing was \
     started.";

/// PRD #2662 M9a audit 1, part-2 audit 1: whether `value` holds a known
/// token ([`super::settings::is_credential_token`]) as one of its runs of the
/// letters, digits, `-` and `_` tokens are made of. Every other character
/// ends a run, so a token followed by `.git`, `/`, `.git/`, `@sha256:` or
/// anything else a token cannot hold is found as a bare one is. A terminal's
/// colour code or a line break written as `\n` beside it ends a run too.
/// Percent-escapes are decoded and the value read again, up to
/// [`ESCAPE_ROUNDS`] times, and a value still holding escapes after that
/// counts as one.
///
/// It is the deck's one token check (M9c re-audit R1): every Substrate
/// setting, credential reference and repository field is refused with it
/// where it is accepted, and the cluster commands check typed values,
/// registered decks and the cluster's own words with it
/// ([`crate::cluster_deck_cli::outside_text`]).
pub fn holds_credential(value: &str) -> bool {
    static BESIDE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\x1b\[[0-9;]*[A-Za-z]|\\[nrt]").expect("the pattern is valid")
    });
    let token = |text: &str| {
        text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .any(super::settings::is_credential_token)
    };
    decoded_holds(&BESIDE.replace_all(value, " "), token)
}

/// Whether `text` holds an address that says who signs in, with whatever
/// stands before its `@`, a quote included, percent-escaped or not.
fn names_who_signs_in(text: &str) -> bool {
    static ADDRESS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        // In one that is escaped whole, `%2f` also stands between the parts of
        // its path, so an `@` that is escaped as well is found once decoded.
        regex::Regex::new(r"(?i)(?://|/%2f|%2f/)[^/?#\s]*(?:@|%40)|%2f%2f[^/?#\s]*@")
            .expect("the pattern is valid")
    });
    decoded_holds(text, |text| ADDRESS.is_match(text))
}

/// Whether `found` finds something in `text`, or in it with its
/// percent-escapes decoded up to [`ESCAPE_ROUNDS`] times. One that still
/// holds escapes after that counts as found.
fn decoded_holds(text: &str, found: impl Fn(&str) -> bool) -> bool {
    let mut text = std::borrow::Cow::Borrowed(text);
    for _ in 0..=ESCAPE_ROUNDS {
        if found(&text) {
            return true;
        }
        match percent_decoded(&text) {
            Some(decoded) => text = std::borrow::Cow::Owned(decoded),
            None => return false,
        }
    }
    true
}

/// What stands for what [`guarded`] hides.
pub const HIDDEN: &str = "(a value that looks like a credential)";

/// `text` with each word that looks like a credential ([`holds_credential`])
/// replaced by [`HIDDEN`], and all of it when it holds an address that says
/// who signs in, since a password may hold any character. The deck refuses
/// such a URL, branch or subdirectory before it is sent, and the host checks
/// again what it prints.
pub fn guarded(text: &str) -> String {
    if names_who_signs_in(text) {
        return HIDDEN.to_string();
    }
    let token =
        |c: char| c.is_ascii_graphic() && !matches!(c, '\'' | '"' | '`' | '(' | ')' | '<' | '>');
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(token) {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.find(|c: char| !token(c)).unwrap_or(rest.len());
        let word = &rest[..end];
        if holds_credential(word) {
            out.push_str(HIDDEN);
        } else {
            out.push_str(word);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// How many times [`decoded_holds`] decodes a text's percent-escapes.
const ESCAPE_ROUNDS: usize = 3;

/// `text` with each `%` and two hex digits replaced by the byte they name,
/// read as UTF-8; `None` when it holds no such escape.
fn percent_decoded(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(bytes.len());
    let mut changed = false;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(hi), Some(lo)) = (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            )
        {
            out.push(hi << 4 | lo);
            changed = true;
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    changed.then(|| String::from_utf8_lossy(&out).into_owned())
}

/// The checkout that the host of the start `opts` makes on a cluster deck, or
/// why it is refused. Every start on a cluster deck comes through here,
/// whoever asks for it.
pub(crate) fn prepare(opts: &SpawnOptions<'_>) -> Result<Checkout, String> {
    if opts
        .command
        .is_none_or(crate::dispatch::opens_an_interactive_shell)
    {
        return Err(NOT_FOR_SHELLS.into());
    }
    let (None, Some(repository)) = (opts.cwd, &opts.repository) else {
        return Err(NEEDS_A_REPOSITORY.into());
    };
    repository.checkout()
}

/// `checkout`, whose host the agent's network list `allow` covers, with its
/// URL as the sandbox reaches it.
pub(crate) fn reachable(mut checkout: Checkout, allow: &[String]) -> Result<Checkout, String> {
    let host = host_of(&checkout.url);
    if !super::egress::allowed_by(allow, host) {
        return Err(format!(
            "the repository is on {host}, which this agent cannot reach: add it to network.allow \
             in the Substrate settings. An agent signs in there only when the deck was installed \
             with a git credential for that host. Nothing was started."
        ));
    }
    // In e2e builds only, and only when the test names a stub.
    if let Some(stub) = super::egress::e2e_stub()
        && let Some(url) = super::egress::stub_url(&checkout.url, &stub)
    {
        checkout.url = url;
    }
    Ok(checkout)
}

/// `value` without the spaces around it; `None` when nothing is left.
fn given(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

impl RepositorySource {
    pub(super) fn checkout(&self) -> Result<Checkout, String> {
        // First, so a token goes nowhere: not into the name, not to the host.
        if self.holds_credential() {
            return Err(LOOKS_LIKE_A_CREDENTIAL.into());
        }
        let short = self.url.len() <= MAX_URL_BYTES;
        let url = clone_url(&self.url)
            .filter(|_| short)
            .ok_or(NOT_A_REPOSITORY)?;
        let branch = given(&self.branch);
        if branch.is_some_and(|branch| !is_branch(branch)) {
            return Err(NOT_A_BRANCH.into());
        }
        let subdir = given(&self.subdirectory).map(|dir| dir.trim_end_matches('/'));
        if subdir.is_some_and(|dir| !is_folder_inside(dir)) {
            return Err(NOT_A_SUBDIRECTORY.into());
        }
        Ok(Checkout {
            name: folder(&url),
            url,
            branch: branch.map(str::to_string),
            subdir: subdir.map(str::to_string),
            commit: self.commit.clone(),
            new_branches: self.new_branches.clone(),
        })
    }

    /// The URL trust in it is kept under ([`canonical_url`]).
    pub(crate) fn canonical(&self) -> Option<String> {
        canonical_url(&self.url)
    }

    /// The name of the folder the repository is cloned into, which is also
    /// what its agent is called when the start names nothing; `None` for a
    /// URL the deck does not take.
    pub fn name(&self) -> Option<String> {
        if self.holds_credential() {
            return None;
        }
        // The folder is checked too (review of M9a part 2, finding 6): it
        // is what becomes the agent's default name, shown and sent.
        clone_url(&self.url)
            .map(|url| folder(&url))
            .filter(|name| !holds_credential(name))
    }

    /// Whether any of its fields looks like a credential
    /// ([`holds_credential`]), or its branch or subdirectory holds an address
    /// that says who signs in. [`clone_url`] refuses a URL that does.
    fn holds_credential(&self) -> bool {
        holds_credential(&self.url)
            || [&self.branch, &self.subdirectory]
                .into_iter()
                .flatten()
                .any(|value| holds_credential(value) || names_who_signs_in(value))
    }
}

/// The hosts that take a repository's path in any case, with or without
/// `.git`, so every spelling of it there is one repository. A clone asks for
/// `<path>.git`: GitLab redirects any other spelling to it, and the agent's
/// host follows no redirect.
const ONE_REPOSITORY_ANY_SPELLING: [&str; 3] = ["github.com", "gitlab.com", "bitbucket.org"];

/// The HTTPS URL `url` is cloned from: its [`canonical_url`], with `.git` on
/// the hosts of [`ONE_REPOSITORY_ANY_SPELLING`].
fn clone_url(url: &str) -> Option<String> {
    let canonical = canonical_url(url)?;
    let suffix = if any_spelling(&canonical) { ".git" } else { "" };
    Some(canonical + suffix)
}

/// Whether `url` is on one of the hosts of [`ONE_REPOSITORY_ANY_SPELLING`],
/// on HTTPS's own port.
fn any_spelling(url: &str) -> bool {
    url.strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(authority, _)| ONE_REPOSITORY_ANY_SPELLING.contains(&authority))
}

/// The one URL that names the repository at `url`, however it was written,
/// and what trust in it is kept under; `None` when the deck does not take
/// it. The two SSH spellings people copy, `git@host:path` and
/// `ssh://host/path`, name the same repository over HTTPS, which is what a
/// sandbox can reach. A credential in the URL is refused rather than dropped:
/// the gateway adds the deck's own, and a token is not to be typed here. On a
/// host that is not one of [`ONE_REPOSITORY_ANY_SPELLING`] the path is kept
/// byte for byte, since two spellings can be two repositories there.
pub(crate) fn canonical_url(url: &str) -> Option<String> {
    // Graphic ASCII without what would start a query, a fragment or an
    // escape, or stand for a slash.
    let plain = |c: char| c.is_ascii_graphic() && !matches!(c, '?' | '#' | '%' | '\\');
    let url = url.trim();
    if !url.chars().all(plain) {
        return None;
    }
    let (authority, path) = match url.split_once("://") {
        Some((scheme, rest)) => {
            let (authority, path) = rest.split_once('/')?;
            if scheme.eq_ignore_ascii_case("https") {
                (https_authority(authority)?, path)
            } else if scheme.eq_ignore_ascii_case("ssh") {
                (ssh_host(authority)?, path)
            } else {
                return None;
            }
        }
        None => {
            let (authority, path) = url.split_once(':')?;
            (ssh_host(authority.strip_prefix("git@")?)?, path)
        }
    };
    if path
        .split('/')
        .any(|part| matches!(part, "" | "." | ".." | ".git"))
    {
        return None;
    }
    let url = format!("https://{authority}/{path}");
    if !any_spelling(&url) {
        return Some(url);
    }
    let url = url.to_ascii_lowercase();
    let url = url.trim_end_matches(".git");
    (!url.ends_with('/')).then(|| url.to_string())
}

/// `host[:port]` of an HTTPS URL, the port HTTPS has anyway left out.
fn https_authority(authority: &str) -> Option<String> {
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let host = host_name(host)?;
    let Some(port) = port else {
        return Some(host);
    };
    if !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match port.parse::<u16>().ok()? {
        0 => None,
        443 => Some(host),
        port => Some(format!("{host}:{port}")),
    }
}

/// The host of an SSH remote. One on a port of its own is refused: nothing
/// says where its HTTPS is.
fn ssh_host(authority: &str) -> Option<String> {
    host_name(authority.strip_prefix("git@").unwrap_or(authority))
}

/// `host` in lower case when it is a DNS name. An address is refused: the
/// agent's network is a list of names. Its last part starts with a digit,
/// which no name's does.
fn host_name(host: &str) -> Option<String> {
    let host = host.to_ascii_lowercase();
    let label = |label: &str| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let last = host.rsplit('.').next().unwrap_or_default();
    (host.split('.').all(label) && !last.starts_with(|c: char| c.is_ascii_digit())).then_some(host)
}

/// The host name of a URL [`clone_url`] made.
pub(super) fn host_of(url: &str) -> &str {
    let rest = url.strip_prefix("https://").unwrap_or(url);
    rest.split(['/', ':']).next().unwrap_or_default()
}

/// The folder a clone of `url` goes into: its last part without `.git`, kept
/// to letters, digits, `.`, `_` and `-`, and never hidden or read as an
/// option.
fn folder(url: &str) -> String {
    let last = url.rsplit('/').next().unwrap_or_default();
    let name: String = last
        .strip_suffix(".git")
        .unwrap_or(last)
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(100)
        .collect();
    match name.trim_start_matches(['.', '-']) {
        "" => "project".to_string(),
        name => name.to_string(),
    }
}

/// Whether git takes `name` for a branch (`git check-ref-format --branch`).
pub(super) fn is_branch(name: &str) -> bool {
    let part = |part: &str| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock");
    name.len() <= 255
        && name != "@"
        && !name.starts_with('-')
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("@{")
        && !name.contains(|c: char| {
            c.is_control() || matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        })
        && name.split('/').all(part)
        && hidden_characters_refused(name).is_ok()
}

/// Whether `dir` is the path of a folder below the one it is read from.
fn is_folder_inside(dir: &str) -> bool {
    dir.len() <= 1024
        && !dir.contains('\\')
        && dir.split('/').all(|part| !matches!(part, "" | "." | ".."))
        && hidden_characters_refused(dir).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    fn source(url: &str) -> RepositorySource {
        RepositorySource {
            url: url.into(),
            ..Default::default()
        }
    }

    fn start(repository: Option<RepositorySource>) -> SpawnOptions<'static> {
        SpawnOptions {
            command: Some("widget-agent"),
            repository,
            ..Default::default()
        }
    }

    fn prepared(opts: &SpawnOptions<'_>) -> Result<Checkout, String> {
        prepare(opts)
    }

    /// Scenario: A person pastes a repository the ways they have it: the address of its page, the clone URL, either SSH spelling, upper case in the host, port 443 and spaces around it. Each becomes the HTTPS URL that host serves the repository at, with no redirect on the way.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_repository_is_cloned_over_https_however_it_is_written() {
        let widgets = "https://github.com/acme/widgets.git";
        for (typed, cloned) in [
            ("https://github.com/acme/Widgets", widgets),
            (" https://github.com/acme/Widgets.git ", widgets),
            ("HTTPS://GitHub.com:443/acme/Widgets", widgets),
            ("git@github.com:acme/Widgets.git", widgets),
            ("ssh://git@github.com/acme/Widgets", widgets),
            (
                "https://gitlab.com/group/sub/app",
                "https://gitlab.com/group/sub/app.git",
            ),
            // Another host is asked for exactly what was typed.
            (
                "https://git.example.com:8443/Team/app",
                "https://git.example.com:8443/Team/app",
            ),
        ] {
            let checkout = prepared(&start(Some(source(typed)))).expect(typed);
            assert_eq!(checkout.url, cloned, "{typed}");
        }
    }

    /// Scenario: The deck keeps its trust in a repository under one URL. Every spelling of a repository on github.com, gitlab.com and bitbucket.org gives the same one; on any other host, a different case, a `.git` or a port names another repository; and the URL a clone uses gives the repository's own again.
    #[spec("substrate/trust/001")]
    #[test]
    fn trust_001_one_repository_has_one_canonical_url() {
        for (typed, canonical) in [
            (
                "https://github.com/Acme/Widgets",
                "https://github.com/acme/widgets",
            ),
            (
                "git@GitHub.com:acme/widgets.git",
                "https://github.com/acme/widgets",
            ),
            (
                "ssh://git@gitlab.com/Group/Sub/App.git",
                "https://gitlab.com/group/sub/app",
            ),
            (
                "https://bitbucket.org:443/Acme/App.GIT",
                "https://bitbucket.org/acme/app",
            ),
            // A port is a number, however it is written.
            (
                "https://github.com:00443/Acme/Widgets",
                "https://github.com/acme/widgets",
            ),
            (
                "https://git.example.com:0443/acme/app",
                "https://git.example.com/acme/app",
            ),
            (
                "https://git.example.com:08443/acme/app",
                "https://git.example.com:8443/acme/app",
            ),
            (
                "https://Git.Example.com/Acme/App.git",
                "https://git.example.com/Acme/App.git",
            ),
            (
                "https://git.example.com/acme/app",
                "https://git.example.com/acme/app",
            ),
            (
                "https://git.example.com:8443/acme/app",
                "https://git.example.com:8443/acme/app",
            ),
            // Not one of the three hosts, whatever it is called.
            (
                "https://www.github.com/Acme/App",
                "https://www.github.com/Acme/App",
            ),
            (
                "https://github.com:8443/Acme/App",
                "https://github.com:8443/Acme/App",
            ),
        ] {
            assert_eq!(canonical_url(typed).as_deref(), Some(canonical), "{typed}");
            assert_eq!(canonical_url(canonical).as_deref(), Some(canonical));
            let cloned = clone_url(typed).unwrap();
            assert_eq!(
                canonical_url(&cloned).as_deref(),
                Some(canonical),
                "{typed}"
            );
        }
        assert_eq!(canonical_url("https://github.com/acme/.git.git"), None);
    }

    /// Scenario: A person types something that is not a repository's HTTPS URL: one with a token or a password in it, plain HTTP, a folder, an address instead of a name, a query, an escape, `..`, a trailing slash. Each start is refused without repeating the value.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_url_the_deck_does_not_take_is_refused_without_repeating_it() {
        for typed in [
            "",
            "https://ghp_FAKE@github.com/acme/widgets",
            "https://user:FAKE@github.com/acme/widgets",
            "ssh://user:FAKE@github.com/acme/widgets",
            "ssh://git@example.com:2222/acme/FAKE",
            "deploy@github.com:acme/FAKE",
            "http://github.com/acme/FAKE",
            "ext::sh -c FAKE",
            "/home/FAKE/widgets",
            "file:///home/FAKE/widgets",
            "https://127.0.0.1/acme/FAKE",
            "https://0x7f000001/acme/FAKE",
            "https://[::1]/acme/FAKE",
            "https://github.com:0/acme/FAKE",
            "https://github.com:+22/acme/FAKE",
            "https://-github.com/acme/FAKE",
            "https://github.com/acme/FAKE?token=x",
            "https://github.com/acme/FAKE#readme",
            "https://github.com/acme/FAKE%2f..",
            "https://github.com/acme/../FAKE",
            "https://github.com/acme//FAKE",
            "https://github.com/acme/FAKE/",
            "https://github.com/acme/.git",
            "https://github.com/",
            "https://github.com",
            "https://github.com/acme/FAKE\u{202e}",
        ] {
            let refused = prepared(&start(Some(source(typed)))).expect_err(typed);
            assert_eq!(refused, NOT_A_REPOSITORY, "{typed}");
            assert!(!refused.contains("FAKE"));
        }
    }

    /// Scenario: A start names a branch and a subdirectory. Names git takes and folders inside the repository go to the agent's host; an option, a range, `..` and an absolute path are refused; a blank one is as good as none.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_branch_and_a_subdirectory_are_checked() {
        let with = |branch: &str, dir: &str| {
            prepared(&start(Some(RepositorySource {
                url: "https://github.com/acme/widgets".into(),
                branch: Some(branch.into()),
                subdirectory: Some(dir.into()),
                ..Default::default()
            })))
        };
        let good = with("feature/x-1", "packages/app/").unwrap();
        assert_eq!(good.name, "widgets");
        assert_eq!(good.branch.as_deref(), Some("feature/x-1"));
        assert_eq!(good.subdir.as_deref(), Some("packages/app"));
        let blank = with(" ", "").unwrap();
        assert_eq!((blank.branch, blank.subdir), (None, None));
        for branch in [
            "--upload-pack=x",
            "a..b",
            "a b",
            "a/",
            "/a",
            "a//b",
            ".a",
            "a.lock/b",
            "a.",
            "@",
            "a@{1}",
            "a:b",
            "a\u{202e}b",
        ] {
            assert_eq!(with(branch, "").unwrap_err(), NOT_A_BRANCH, "{branch}");
        }
        for dir in ["/etc", "../x", "a/../../x", "a//b", ".", "a\\b", "a\nb"] {
            assert_eq!(with("", dir).unwrap_err(), NOT_A_SUBDIRECTORY, "{dir:?}");
        }
    }

    /// Scenario: A person pastes a GitHub token into the repository URL's path, into Branch, or into Subdirectory, in each of the ways a URL separates its parts, or an address with a password, escaped twice, into Branch or Subdirectory. Each start is refused before anything is sent or named, and the refusal does not repeat the token.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_token_in_a_repository_field_is_refused_without_repeating_it() {
        let token = format!("ghp_{}", "A".repeat(40));
        let field = |url: String, branch: Option<String>, dir: Option<String>| RepositorySource {
            url,
            branch,
            subdirectory: dir,
            ..Default::default()
        };
        for repository in [
            field(format!("https://github.com/{token}/widgets"), None, None),
            field(format!("https://github.com/acme/{token}"), None, None),
            field(format!("git@github.com:{token}/widgets"), None, None),
            field(
                "https://github.com/acme/widgets".into(),
                Some(token.clone()),
                None,
            ),
            field(
                "https://github.com/acme/widgets".into(),
                Some(format!("feature/{token}")),
                None,
            ),
            field(
                "https://github.com/acme/widgets".into(),
                None,
                Some(format!("packages/{token}")),
            ),
        ] {
            assert_eq!(repository.name(), None, "{repository:?}");
            let refused = prepared(&start(Some(repository))).unwrap_err();
            assert_eq!(refused, LOOKS_LIKE_A_CREDENTIAL);
            assert!(!refused.contains("ghp_"), "{refused}");
        }
        // An address that says who signs in, as a branch or a folder.
        let address = "https%253A%252F%252Falice%253As3cret%2540git.example.invalid/x";
        for (branch, dir) in [(Some(address), None), (None, Some(address))] {
            let repository = field(
                "https://github.com/acme/widgets".into(),
                branch.map(Into::into),
                dir.map(Into::into),
            );
            let refused = prepared(&start(Some(repository))).unwrap_err();
            assert_eq!(refused, LOOKS_LIKE_A_CREDENTIAL);
        }
        // A name that only begins like one is a name.
        assert!(prepared(&start(Some(source("https://github.com/acme/ghp_tools")))).is_ok());
    }

    /// Scenario: A token followed by `.git`, a slash, `.git/` or any other character a token cannot hold, or written with percent-escapes, in the URL, the branch or the subdirectory, is refused before anything is named or sent, as a bare token is, and the refusal does not repeat it.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_token_with_a_suffix_or_an_escape_is_refused() {
        let token = format!("ghp_{}", "A".repeat(40));
        let escaped = format!("ghp%5F{}", "A".repeat(40));
        let field = |url: String, branch: Option<String>, dir: Option<String>| RepositorySource {
            url,
            branch,
            subdirectory: dir,
            ..Default::default()
        };
        let widgets = || "https://github.com/acme/widgets".to_string();
        let mut repositories = Vec::new();
        for suffix in [".git", "/", ".git/", ".lock", "~1", "?x"] {
            repositories.push(field(
                format!("https://github.com/acme/{token}{suffix}"),
                None,
                None,
            ));
            repositories.push(field(
                format!("git@github.com:acme/{token}{suffix}"),
                None,
                None,
            ));
            repositories.push(field(
                widgets(),
                Some(format!("feature/{token}{suffix}")),
                None,
            ));
            repositories.push(field(
                widgets(),
                None,
                Some(format!("packages/{token}{suffix}")),
            ));
        }
        repositories.push(field(
            format!("https://github.com/acme/{escaped}.git"),
            None,
            None,
        ));
        repositories.push(field(widgets(), Some(format!("feature/{escaped}")), None));
        repositories.push(field(widgets(), None, Some(format!("packages/{escaped}"))));
        repositories.push(field(
            widgets(),
            None,
            Some(format!("packages/ghp%255F{}", "A".repeat(40))),
        ));
        for repository in repositories {
            assert_eq!(repository.name(), None, "{repository:?}");
            let refused = prepared(&start(Some(repository.clone()))).unwrap_err();
            assert_eq!(refused, LOOKS_LIKE_A_CREDENTIAL, "{repository:?}");
        }
        // Names that only begin like one, with a suffix, are still names.
        for url in [
            "https://github.com/acme/ghp_tools.git",
            "https://github.com/acme/sk-ant-sdk.git",
        ] {
            assert!(prepared(&start(Some(source(url)))).is_ok(), "{url}");
        }
    }

    /// Scenario: A clone's folder is named after the repository, and never becomes hidden, an option or a path.
    #[test]
    fn a_clone_is_named_after_its_repository() {
        for (url, name) in [
            ("https://github.com/acme/widgets", "widgets"),
            ("https://git.example.com/acme/my~repo", "my-repo"),
            ("https://git.example.com/acme/.config", "config"),
            ("https://git.example.com/acme/---", "project"),
        ] {
            assert_eq!(source(url).name().as_deref(), Some(name), "{url}");
        }
        assert_eq!(source("http://github.com/acme/widgets").name(), None);
    }

    /// Scenario: On a cluster deck, start an agent in a directory, with both a directory and a repository, with neither, then a shell and no command at all. Each is refused saying what to give instead.
    #[spec("substrate/start/001")]
    #[test]
    fn start_001_a_cluster_deck_takes_an_agent_and_a_repository() {
        let widgets = || Some(source("https://github.com/acme/widgets"));
        for (cwd, repository) in [
            (Some("/work"), None),
            (Some("/work"), widgets()),
            (None, None),
        ] {
            let opts = SpawnOptions {
                cwd,
                ..start(repository)
            };
            assert_eq!(prepared(&opts).unwrap_err(), NEEDS_A_REPOSITORY);
        }
        for command in [None, Some("bash"), Some("zsh -l")] {
            let opts = SpawnOptions {
                command,
                ..start(widgets())
            };
            assert_eq!(prepared(&opts).unwrap_err(), NOT_FOR_SHELLS);
        }
    }

    /// Scenario: A repository is on a host the agent's network does not allow. The start is refused naming the host and the setting that lets the agent reach it, and saying that the deck signs agents in only where it was installed with a git credential.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_host_the_network_refuses_is_named() {
        let checkout = || prepared(&start(Some(source("https://git.example.com/a/b")))).unwrap();
        let allow = |hosts: &[&str]| hosts.iter().map(|h| h.to_string()).collect::<Vec<_>>();
        assert!(reachable(checkout(), &allow(&["*.example.com"])).is_ok());
        let refused = reachable(checkout(), &allow(&["github.com"])).unwrap_err();
        assert!(
            refused.contains("git.example.com")
                && refused.contains("network.allow")
                && refused.contains("installed with a git credential"),
            "{refused}"
        );
    }

    /// Scenario: The deck has no git credential, and its network.allow names git.example.com. A start from a public repository on git.example.com is taken: the host only has to be reachable.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_host_network_allow_reaches_needs_no_credential() {
        let mut settings = crate::substrate::settings::SubstrateSettings::default();
        settings.network.allow = Some("git.example.com".into());
        let allow = crate::substrate::egress::allow_list(crate::substrate::egress::Inputs {
            settings: &settings,
            credentials: &[],
            agent: &[],
        });
        let checkout = prepared(&start(Some(source("https://git.example.com/a/b")))).unwrap();
        assert!(reachable(checkout, &allow).is_ok());
        let elsewhere = prepared(&start(Some(source("https://git.other.org/a/b")))).unwrap();
        assert!(reachable(elsewhere, &allow).is_err());
    }
}
