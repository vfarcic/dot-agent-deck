//! PRD #2662 M9f: which repositories a cluster deck starts agents from
//! without asking, and what makes it ask again.
//!
//! A person trusts a repository by starting it. From then on the deck starts
//! it for anyone, until something that decides what one of its roles may do
//! changes, whichever way: then a person has to start it again. What decides
//! that is compared byte for byte ([`Permissions`]): the set of roles, and
//! each role's agent, command, credentials and the files its agent takes
//! permissions from ([`wanted_by`]). What a role is told, its prompt and
//! description among it, does not ask; it is reported as a change
//! ([`Verdict::Trusted`]).
//!
//! Only a cluster deck uses this. A deck on a machine keeps
//! [`crate::project_trust`], which records the exact text of each role.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::credential_list::CredentialList;
pub use super::repository::Started;
use crate::agent_link::frame::{RepositoryContents, WantedFiles, is_in};
use crate::event::AgentType;
use crate::project_config::OrchestrationRoleConfig;

/// The store, in the deck's state directory.
const FILE: &str = "repository-trust.json";

/// The most changes one answer spells out.
const MAX_CHANGES: usize = 20;

/// A folder that directly holds one of these is a plugin of Claude Code's or
/// Codex's.
const PLUGIN_MARKERS: &[&str] = &[".claude-plugin", ".codex-plugin"];

/// What of a plugin can run something or grant something.
const PLUGIN_PARTS: &[&str] = &[
    ".claude-plugin",
    ".codex-plugin",
    ".mcp.json",
    "mcp.json",
    ".lsp.json",
    "hooks",
    "agents",
    "skills",
    "commands",
    "workflows",
    "bin",
];

/// The files of a repository one agent takes permissions from: its settings,
/// hooks, MCP servers, plugins, skills and agents. From each CLI's own
/// documentation, which `docs/develop/repository-trust.md` links.
struct Reads {
    /// Files and folders, in any folder of the repository: these CLIs also
    /// read the folders above the one they start in, and some the ones below.
    names: &'static [&'static str],
    /// What of them only tells the agent something.
    except: &'static [&'static str],
    plugins: bool,
}

/// What `agent` reads; `None` for one the deck does not know. No wildcard
/// arm: a new agent does not compile until its files are named here.
fn reads(agent: &AgentType) -> Option<Reads> {
    Some(match agent {
        AgentType::ClaudeCode => Reads {
            names: &[".claude", ".mcp.json", ".worktreeinclude"],
            except: &[
                ".claude/CLAUDE.md",
                ".claude/rules",
                ".claude/output-styles",
                ".claude/agent-memory",
            ],
            plugins: true,
        },
        AgentType::Codex => Reads {
            names: &[
                ".codex",
                ".agents/skills",
                ".agents/plugins",
                ".claude-plugin/marketplace.json",
            ],
            except: &[],
            plugins: true,
        },
        AgentType::OpenCode => Reads {
            names: &[
                "opencode.json",
                "opencode.jsonc",
                ".opencode",
                ".claude/skills",
                ".agents/skills",
            ],
            except: &[],
            plugins: false,
        },
        AgentType::Pi => Reads {
            names: &[".pi", ".agents/skills"],
            except: &[".pi/prompts", ".pi/SYSTEM.md", ".pi/APPEND_SYSTEM.md"],
            plugins: false,
        },
        AgentType::Devin => Reads {
            names: &[
                ".devin",
                ".agents",
                ".claude/settings.json",
                ".claude/settings.local.json",
                ".claude/skills",
                ".mcp.json",
                ".cursor/mcp.json",
                "opencode.json",
                ".zed/settings.json",
                ".windsurf/skills",
                ".kiro/skills",
                ".github/skills",
                ".codex/skills",
            ],
            except: &[".devin/rules", ".agents/rules"],
            plugins: false,
        },
        AgentType::Antigravity => Reads {
            names: &[
                ".agents",
                ".agent",
                "_agents",
                "_agent",
                ".gemini/config.json",
            ],
            except: &[
                ".agents/rules",
                ".agent/rules",
                "_agents/rules",
                "_agent/rules",
            ],
            plugins: false,
        },
        AgentType::None => return None,
    })
}

/// The files `agent` takes permissions from; for one the deck does not know,
/// those of every agent it does.
fn wanted_by(agent: Option<&AgentType>) -> WantedFiles {
    let texts = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    match agent.and_then(reads) {
        Some(reads) => WantedFiles {
            anywhere: texts(reads.names),
            except: texts(reads.except),
            plugin_markers: texts(if reads.plugins { PLUGIN_MARKERS } else { &[] }),
            plugin_parts: texts(if reads.plugins { PLUGIN_PARTS } else { &[] }),
            paths: Vec::new(),
        },
        None => {
            let names: BTreeSet<&str> = crate::agent_registry::ALL
                .iter()
                .filter_map(|spec| reads(&spec.agent_type))
                .flat_map(|reads| reads.names.iter().copied())
                .collect();
            WantedFiles {
                anywhere: names.into_iter().map(str::to_string).collect(),
                except: Vec::new(),
                plugin_markers: texts(PLUGIN_MARKERS),
                plugin_parts: texts(PLUGIN_PARTS),
                paths: Vec::new(),
            }
        }
    }
}

/// What makes a command more than words and quotes to the shell that runs it,
/// or to one it starts: a quoted word may be a script.
const SYNTAX: &[char] = &[
    '$', '`', ';', '|', '&', '(', ')', '<', '>', '*', '?', '[', '~', '{', '#', '\\', '\n', '\r',
];

/// Said of a role for which the whole repository counts ([`counted`]).
pub(crate) const ANY_CHANGE: &str = "command uses shell syntax, names the repository's top \
     folder or a path outside it, or starts a program the deck cannot follow, so the deck asks \
     again after any change to the repository. A plain command that starts an agent, a script by \
     its path or a script of devbox, npm, make or the like avoids that";

/// The programs that run what a file of theirs says under a name, and those
/// files, which count then. Each reads them in the folder it starts in or the
/// nearest above it. What such a file itself reads or includes does not count,
/// and neither does a `justfile` in another spelling or a mise environment's
/// own file. `docs/develop/repository-trust.md` has the sources.
const LAUNCHERS: &[(&[&str], &[&str])] = &[
    (&["devbox"], &["devbox.json", "devbox.jsonc"]),
    (
        &["npm", "pnpm", "yarn", "bun"],
        &[
            "package.json",
            ".npmrc",
            "pnpm-workspace.yaml",
            ".pnpmfile.cjs",
            ".yarnrc",
            ".yarnrc.yml",
            "bunfig.toml",
        ],
    ),
    (&["make"], &["GNUmakefile", "makefile", "Makefile"]),
    (
        &["just"],
        &["justfile", "Justfile", "JUSTFILE", ".justfile"],
    ),
    (
        &["task"],
        &[
            "Taskfile.yml",
            "taskfile.yml",
            "Taskfile.yaml",
            "taskfile.yaml",
            "Taskfile.dist.yml",
            "taskfile.dist.yml",
            "Taskfile.dist.yaml",
            "taskfile.dist.yaml",
        ],
    ),
    (
        &["mise"],
        &[
            "mise.toml",
            ".mise.toml",
            "mise.local.toml",
            ".mise.local.toml",
            "mise",
            ".mise",
            ".config/mise.toml",
            ".config/mise.local.toml",
            ".config/mise",
            "mise-tasks",
            ".mise-tasks",
            ".tool-versions",
        ],
    ),
];

/// How many commands one inside another are followed.
const NESTED: usize = 8;

/// The files that decide what `words` start, beside those the words name:
/// none for an agent the deck knows and for a script named by its path, and a
/// launcher's own ([`LAUNCHERS`]). `None` for any other program, and for a
/// launcher given options: what it runs may be in another folder.
fn started_by(words: &[String], folder: &str, depth: usize) -> Option<BTreeSet<String>> {
    use crate::blanket_approval::{basename, is_shell, launcher_end, shell_script};
    let mut at = 0;
    let mut moved = false;
    for _ in 0..NESTED {
        while words
            .get(at)
            .is_some_and(|w| crate::event::is_env_assignment(w))
        {
            at += 1;
        }
        let word = words.get(at)?;
        let (program, rest) = (basename(word), &words[at + 1..]);
        if word.contains('/') || crate::agent_registry::detect_from_basename(program).is_some() {
            return Some(BTreeSet::new());
        }
        if is_shell(program) {
            if let Some(script) = shell_script(rest) {
                let folder = if moved { return None } else { folder };
                return started_by(&shlex::split(script)?, folder, depth.checked_sub(1)?);
            }
            // A script by its path, which is one of the words.
            return rest
                .first()
                .is_some_and(|word| !word.starts_with(['-', '+']))
                .then(BTreeSet::new);
        }
        if files_of_launcher(program).is_some() {
            return (!moved).then(|| launched(&words[at..], folder)).flatten();
        }
        // `env`, `nohup` and the like, whose options say what follows.
        let (next, given) =
            launcher_end(program, rest).filter(|_| !matches!(program, "npx" | "pnpx" | "bunx"))?;
        moved |= given
            .iter()
            .any(|(option, _)| matches!(*option, "-C" | "-D" | "-R" | "--chdir" | "--chroot"));
        at += 1 + next;
    }
    None
}

fn files_of_launcher(program: &str) -> Option<&'static [&'static str]> {
    let found = LAUNCHERS.iter().find(|(all, _)| all.contains(&program));
    found.map(|(_, files)| *files)
}

/// The files of the launcher `words` begin with, and of each other one they
/// name, as `devbox run npm run worker` does.
fn launched(words: &[String], folder: &str) -> Option<BTreeSet<String>> {
    let own = words.split(|word| word == "--").next().unwrap_or_default();
    // An option may choose another folder or file, and so does a workspace.
    let elsewhere = |word: &String| {
        word.starts_with('-') || matches!(word.as_str(), "workspace" | "workspaces")
    };
    if own.iter().any(elsewhere) {
        return None;
    }
    let mut found = BTreeSet::new();
    for word in words.iter().flat_map(|word| word.split_whitespace()) {
        for name in files_of_launcher(word).into_iter().flatten() {
            let mut at = Some(folder.trim_matches('/'));
            while let Some(folder) = at {
                found.insert(from_the_top(folder, name)?);
                at = (!folder.is_empty()).then(|| folder.rsplit_once('/').map_or("", |(up, _)| up));
            }
        }
    }
    Some(found)
}

/// The paths, from the repository's top, that decide what `command` runs: those
/// its words name and those of the program it starts ([`started_by`]); `None`
/// when all of the repository counts.
fn counted(command: &str, folder: &str) -> Option<BTreeSet<String>> {
    let mut found = named(command, folder)?;
    found.extend(started_by(&shlex::split(command)?, folder, NESTED)?);
    Some(found)
}

/// The paths, from the repository's top, that a word of `command` names if
/// something is there. A path is read from `folder`, where the agent starts,
/// and from the top; too many are harmless. `None` when that cannot be told
/// from the words alone, or may lead out of the repository: then all of it
/// counts.
fn named(command: &str, folder: &str) -> Option<BTreeSet<String>> {
    // The end of a model's name, such as `opus[1m]`.
    let ends_a_model = |rest: &str| {
        rest.strip_prefix("[1m]")
            .map(|rest| rest.trim_start_matches(['"', '\'']))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
    };
    let mut syntax = command.match_indices(SYNTAX);
    if syntax.any(|(at, _)| !ends_a_model(&command[at..])) {
        return None;
    }
    let mut found = BTreeSet::new();
    for word in shlex::split(command)? {
        if word.contains([' ', '\t', '"', '\'']) {
            found.extend(named(&word, folder)?);
        }
        let mut values = vec![word.clone()];
        values.extend(word.match_indices('=').map(|(at, _)| word[at + 1..].into()));
        // The value of an option of one letter: `-Cci`.
        if let Some(option) = word.strip_prefix('-').filter(|o| !o.starts_with('-')) {
            values.extend(option.chars().next().map(|c| option[c.len_utf8()..].into()));
        }
        // To a shell that is a pattern, for these two.
        if let Some(start) = word.strip_suffix("[1m]") {
            values.extend(["1", "m"].map(|end| format!("{start}{end}")));
        }
        for value in values.iter().filter(|v| !v.is_empty()) {
            if value.starts_with('/') {
                return None;
            }
            found.insert(from_the_top(folder, value)?);
            found.insert(from_the_top("", value)?);
        }
    }
    Some(found)
}

/// `path` in `folder`, from the repository's top, with each `..` left for the
/// host, which knows what is a link; `None` for the top and what is above it.
fn from_the_top(folder: &str, path: &str) -> Option<String> {
    let (mut parts, mut depth) = (Vec::new(), 0usize);
    for part in folder.split('/').chain(path.split('/')) {
        match part {
            "" | "." => continue,
            ".." => depth = depth.checked_sub(1)?,
            _ => depth += 1,
        }
        parts.push(part);
    }
    (depth > 0).then(|| parts.join("/"))
}

/// What the deck asks a host to list so that [`Permissions::of`] can be
/// worked out for roles started with `commands`.
pub(crate) fn wanted<'a>(
    commands: impl IntoIterator<Item = &'a str>,
    folder: Option<&str>,
) -> WantedFiles {
    let folder = folder.unwrap_or_default();
    let paths: BTreeSet<String> = commands
        .into_iter()
        .filter_map(|command| counted(command, folder))
        .flatten()
        .collect();
    WantedFiles {
        paths: paths.into_iter().collect(),
        ..wanted_by(None)
    }
}

/// What decides what one role may do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolePermissions {
    /// Its agent's name; empty for one the deck does not know.
    pub agent: String,
    pub command: String,
    /// The credentials the deck signs it in with ([`credentials_of`]).
    pub credentials: Vec<String>,
    /// The files its agent takes permissions from, each with its content's
    /// hash.
    pub files: BTreeMap<String, String>,
    /// All of the repository, when what its command reads cannot be told from
    /// the command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree: Option<String>,
}

/// What a role is told, which never asks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleText {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default)]
    pub start: bool,
    #[serde(default)]
    pub clear: bool,
}

/// What a team is set up with, which never asks. All unset for one agent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSetup {
    #[serde(default)]
    pub on_demand: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_response_timeout_minutes: Option<u64>,
}

/// One start from a repository, as far as trust goes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    /// By role name; a single agent is one role with an empty name.
    pub roles: BTreeMap<String, RolePermissions>,
    /// What each role is told, by the same names.
    pub told: BTreeMap<String, RoleText>,
    #[serde(default)]
    pub team: TeamSetup,
}

impl Permissions {
    /// What `contents` give `roles` of a team set up as `team`, which start
    /// in `folder`, on a deck whose credentials are `list`.
    pub(crate) fn of(
        contents: &RepositoryContents,
        roles: &[OrchestrationRoleConfig],
        team: TeamSetup,
        folder: Option<&str>,
        list: &CredentialList,
    ) -> Self {
        let mut all = Self {
            team,
            ..Self::default()
        };
        for role in roles {
            let agent = role.resolved_agent_type();
            let credentials = credentials_of(agent.as_ref(), list);
            let named = counted(&role.command, folder.unwrap_or_default());
            // What is declared does not change what the command runs.
            let read: BTreeSet<&str> = [&agent, &AgentType::from_command(Some(&role.command))]
                .into_iter()
                .filter(|a| a.is_some() || agent.is_none())
                .flat_map(|a| wanted_by(a.as_ref()).select(contents.files.keys()))
                .collect();
            let files = contents
                .files
                .iter()
                .filter(|(path, _)| {
                    read.contains(path.as_str()) || named.iter().flatten().any(|n| is_in(path, n))
                })
                .map(|(path, holds)| (path.clone(), holds.clone()))
                .collect();
            all.roles.insert(
                role.name.clone(),
                RolePermissions {
                    agent: agent.map(|a| a.to_string()).unwrap_or_default(),
                    command: role.command.clone(),
                    credentials,
                    files,
                    tree: named.is_none().then(|| contents.tree.clone()),
                },
            );
            all.told.insert(
                role.name.clone(),
                RoleText {
                    description: role.description.clone(),
                    prompt: role.prompt_template.clone(),
                    start: role.start,
                    clear: role.clear,
                },
            );
        }
        all
    }

    /// What differs in `now`, one line each, of what decides permissions.
    fn changes(&self, now: &Self) -> Vec<String> {
        let mut said = role_sets(self.roles.keys(), now.roles.keys());
        for (name, was) in &self.roles {
            let Some(is) = now.roles.get(name) else {
                continue;
            };
            let of = whose(name);
            if was.agent != is.agent {
                said.push(format!("{of} agent changed"));
            }
            if was.command != is.command {
                said.push(format!("{of} command changed"));
            }
            if was.credentials != is.credentials {
                said.push(format!("{of} credentials changed"));
            }
            let paths: BTreeSet<&String> = was.files.keys().chain(is.files.keys()).collect();
            for path in paths {
                let what = match (was.files.get(path), is.files.get(path)) {
                    (Some(a), Some(b)) if a == b => continue,
                    (Some(_), Some(_)) => "changed",
                    (None, _) => "was added",
                    (_, None) => "was removed",
                };
                said.push(format!("{of} {} {what}", plain(path)));
            }
            if is.tree.is_some() && was.tree != is.tree {
                said.push(format!("{of} {ANY_CHANGE}"));
            }
        }
        cut(said)
    }

    /// What differs in `now` of what the roles are told.
    fn news(&self, now: &Self) -> Vec<String> {
        let mut said = Vec::new();
        if self.team.on_demand != now.team.on_demand {
            said.push(format!(
                "the team's workers now start {}",
                if now.team.on_demand {
                    "when they are first needed"
                } else {
                    "with the team"
                }
            ));
        }
        if self.team.worker_response_timeout_minutes != now.team.worker_response_timeout_minutes {
            said.push("the time a worker may stay silent changed".to_string());
        }
        for (name, was) in &self.told {
            let Some(is) = now.told.get(name) else {
                continue;
            };
            let of = whose(name);
            if was.prompt != is.prompt {
                said.push(format!("{of} prompt changed"));
            }
            if was.description != is.description {
                said.push(format!("{of} description changed"));
            }
            if (was.start, was.clear) != (is.start, is.clear) {
                said.push(format!("{of} place in the team changed"));
            }
        }
        cut(said)
    }
}

fn role_sets<'a>(
    was: impl Iterator<Item = &'a String>,
    is: impl Iterator<Item = &'a String>,
) -> Vec<String> {
    let (was, is): (BTreeSet<_>, BTreeSet<_>) = (was.collect(), is.collect());
    let new = is
        .difference(&was)
        .map(|n| format!("role {} is new", plain(n)));
    let gone = was
        .difference(&is)
        .map(|n| format!("role {} is gone", plain(n)));
    new.chain(gone).collect()
}

fn whose(role: &str) -> String {
    if role.is_empty() {
        "the agent's".to_string()
    } else {
        format!("role {}'s", plain(role))
    }
}

/// `text` from a repository as the deck answers and logs it: its control
/// characters written out, and what looks like a credential hidden.
pub(crate) fn shown(text: &str) -> String {
    use crate::agent_host::repo::{HIDDEN, guarded};
    let text = guarded(text);
    // Beside a colour code, say, where no word of it is one.
    if super::repository::holds_credential(&text) {
        return HIDDEN.to_string();
    }
    crate::untrusted_text::escape_control_and_bidi(&text)
}

/// [`shown`], cut to one line's length.
fn plain(name: &str) -> String {
    crate::interrupted_work::display_value(&shown(name))
}

fn cut(mut said: Vec<String>) -> Vec<String> {
    if said.len() > MAX_CHANGES {
        let more = said.len() - MAX_CHANGES;
        said.truncate(MAX_CHANGES);
        said.push(format!("and {more} more"));
    }
    said
}

/// Each credential a deck with `list` signs `agent` in with, as a person is
/// shown it. It names everything about the credential but its value, so two
/// that differ in anything read differently.
pub(crate) fn credentials_of(agent: Option<&AgentType>, list: &CredentialList) -> Vec<String> {
    use super::credentials::Credential;
    let all: BTreeSet<String> = super::credentials::granted(agent, list)
        .iter()
        .map(|grant| {
            let of = &grant.credential;
            let kind = match of {
                Credential::AnthropicKey => "Anthropic API key",
                Credential::ClaudeToken => "Claude subscription",
                Credential::OpenAiKey => "OpenAI API key",
                Credential::GitBasic => "git credential",
                Credential::GitToken => "GitHub token",
                Credential::Custom(_) => "key",
            };
            let read = match of.vars(agent).join(", ") {
                vars if vars.is_empty() => String::new(),
                vars => format!(", which the agent reads as {vars}"),
            };
            format!(
                "{kind} for {} from Secret {}, sent as \"{}: {}…\"{read}",
                grant.host,
                grant.secret,
                of.header(),
                of.prefix()
            )
        })
        .collect();
    all.into_iter().collect()
}

impl Started {
    fn key(&self) -> String {
        match self {
            Started::Team(name) => format!("team {name}"),
            Started::Agent(kind) => format!("agent {kind}"),
        }
    }
}

/// SHA-256, in hex, of what a start shows and approves.
pub(crate) fn digest(
    repository: &str,
    commit: &str,
    started: &Started,
    permissions: &Permissions,
) -> String {
    let shown = serde_json::to_vec(&(repository, commit, started, permissions))
        .expect("a start's summary serializes");
    Sha256::digest(shown)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Whether a start may go ahead with nobody asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// It may; with what the roles are told that changed since it last did.
    Trusted { news: Vec<String> },
    /// Nobody started this from the repository yet, or its trust was taken
    /// back.
    New,
    /// What decides what its roles may do changed, and how.
    Changed(Vec<String>),
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    /// By canonical URL, then by [`Started::key`].
    repositories: BTreeMap<String, BTreeMap<String, Permissions>>,
}

/// Held while the store is read and written again; with how often each
/// repository of each store had its trust taken back since the deck started.
static WRITING: Mutex<BTreeMap<(PathBuf, String), u64>> = Mutex::new(BTreeMap::new());

const REVOKED_MEANWHILE: &str = "the trust in the repository was taken back while this start was \
     being approved: look at it again before you start it. Nothing was started.";

fn load(dir: &Path) -> Result<Store, String> {
    let unreadable = |why: String| {
        format!(
            "the deck cannot read which repositories it trusts ({}: {why}). Nothing was started.",
            dir.join(FILE).display()
        )
    };
    match super::cluster_state::read_trusted(&dir.join(FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| unreadable(super::cluster_state::parse_error(&e))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(e) => Err(unreadable(e.to_string())),
    }
}

/// Change the store in `dir` with `change`, which answers what it did.
fn write<T>(dir: &Path, change: impl FnOnce(&mut Store) -> T) -> Result<T, String> {
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    write_held(dir, change)
}

/// [`write`], for a caller that holds [`WRITING`].
fn write_held<T>(dir: &Path, change: impl FnOnce(&mut Store) -> T) -> Result<T, String> {
    let mut store = load(dir)?;
    let done = change(&mut store);
    let bytes = serde_json::to_vec_pretty(&store).map_err(|e| e.to_string())?;
    super::cluster_state::write_owner_only(dir, &dir.join(FILE), &bytes)
        .map_err(|e| format!("the deck cannot save which repositories it trusts: {e}"))?;
    Ok(done)
}

/// What the store in `dir` says of starting `started` from `repository` with
/// `now`.
pub(crate) fn verdict(
    dir: &Path,
    repository: &str,
    started: &Started,
    now: &Permissions,
) -> Result<Verdict, String> {
    let store = load(dir)?;
    let approved = store
        .repositories
        .get(repository)
        .and_then(|starts| starts.get(&started.key()));
    Ok(match approved {
        None => Verdict::New,
        Some(approved) if approved.roles == now.roles => Verdict::Trusted {
            news: approved.news(now),
        },
        Some(approved) => Verdict::Changed(approved.changes(now)),
    })
}

/// How often the trust in `repository` was taken back, for [`approve_since`].
pub(crate) fn revocations(dir: &Path, repository: &str) -> u64 {
    let counts = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let of = (dir.to_path_buf(), repository.to_string());
    counts.get(&of).copied().unwrap_or_default()
}

/// The verdict on a start a person approves, once it is trusted: already, or
/// from now on. One step, so nothing lands between the look and the approval,
/// and refused when the trust was taken back since `seen`
/// ([`revocations`]) was read.
pub(crate) fn approve_since(
    dir: &Path,
    repository: &str,
    started: &Started,
    now: &Permissions,
    seen: u64,
) -> Result<Verdict, String> {
    let counts = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let of = (dir.to_path_buf(), repository.to_string());
    if counts.get(&of).copied().unwrap_or_default() != seen {
        return Err(REVOKED_MEANWHILE.into());
    }
    let found = verdict(dir, repository, started, now)?;
    if !matches!(found, Verdict::Trusted { .. }) {
        write_held(dir, |store| store.trust(repository, started, now))?;
    }
    Ok(found)
}

/// Trust `started` from `repository` as `now` has it, whatever was there.
#[cfg(test)]
pub(crate) fn approve(
    dir: &Path,
    repository: &str,
    started: &Started,
    now: &Permissions,
) -> Result<(), String> {
    write(dir, |store| store.trust(repository, started, now))
}

impl Store {
    fn trust(&mut self, repository: &str, started: &Started, now: &Permissions) {
        self.repositories
            .entry(repository.to_string())
            .or_default()
            .insert(started.key(), now.clone());
    }
}

/// Note what a start that went ahead tells its roles and team now, so the next
/// one reports only what changed since. Grants nothing: a start whose
/// permissions are not the trusted ones is left as it is.
pub(crate) fn note_told(
    dir: &Path,
    repository: &str,
    started: &Started,
    now: &Permissions,
) -> Result<(), String> {
    write(dir, |store| {
        let kept = store
            .repositories
            .get_mut(repository)
            .and_then(|starts| starts.get_mut(&started.key()));
        if let Some(kept) = kept.filter(|kept| kept.roles == now.roles) {
            *kept = now.clone();
        }
    })
}

/// Whether a person's approval of `started` from `repository` is there, of
/// whatever version of it.
pub(crate) fn approved(dir: &Path, repository: &str, started: &Started) -> Result<bool, String> {
    let store = load(dir)?;
    let starts = store.repositories.get(repository);
    Ok(starts.is_some_and(|starts| starts.contains_key(&started.key())))
}

/// Take back the trust in `repository`, whatever was started from it.
/// Answers whether there was any.
pub(crate) fn revoke(dir: &Path, repository: &str) -> Result<bool, String> {
    let mut counts = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let of = (dir.to_path_buf(), repository.to_string());
    *counts.entry(of).or_default() += 1;
    write_held(dir, |store| store.repositories.remove(repository).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    const WIDGETS: &str = "https://github.com/acme/widgets";

    fn role(name: &str, command: &str) -> OrchestrationRoleConfig {
        OrchestrationRoleConfig {
            name: name.into(),
            command: command.into(),
            agent: None,
            start: name == "lead",
            description: None,
            prompt_template: Some("Do it.".into()),
            clear: true,
        }
    }

    fn holding(files: &[(&str, &str)]) -> RepositoryContents {
        RepositoryContents {
            commit: "c".repeat(40),
            tree: format!("{files:?}"),
            files: files
                .iter()
                .map(|(path, holds)| (path.to_string(), holds.to_string()))
                .collect(),
            ..Default::default()
        }
    }

    fn of(contents: &RepositoryContents, roles: &[OrchestrationRoleConfig]) -> Permissions {
        let list = CredentialList::default();
        Permissions::of(contents, roles, TeamSetup::default(), None, &list)
    }

    fn files_of(command: &str, all: &RepositoryContents) -> Vec<String> {
        let all = of(all, &[role("x", command)]);
        all.roles["x"].files.keys().cloned().collect()
    }

    /// Scenario: One repository carries the settings, hooks, MCP, plugin, skill and rule files of every agent the deck supports, in its top folder and in a package. For each agent, the files its own documentation says can grant or refuse something count, the ones that only instruct it do not, and neither do another agent's or the code's.
    #[spec("substrate/trust/003")]
    #[test]
    fn trust_003_each_agents_permission_files_are_its_own() {
        for (command, counts, does_not) in [
            (
                "claude",
                &[
                    ".claude/settings.json",
                    ".claude/settings.local.json",
                    ".claude/skills/a/SKILL.md",
                    ".claude/agents/a.md",
                    ".claude/commands/a.md",
                    ".claude/workflows/a.js",
                    ".mcp.json",
                    "packages/app/.claude/settings.json",
                    "packages/app/.mcp.json",
                    "plug/.claude-plugin/plugin.json",
                    "plug/hooks/hooks.json",
                    "plug/bin/run",
                    // An agent started in that folder reads it.
                    ".claude/rules/.claude/settings.json",
                ][..],
                &[
                    "CLAUDE.md",
                    ".claude/CLAUDE.md",
                    ".claude/rules/a.md",
                    ".claude/output-styles/a.md",
                    "plug/src/main.rs",
                    ".codex/config.toml",
                    "hooks/hooks.json",
                ][..],
            ),
            (
                "codex",
                &[
                    ".codex/config.toml",
                    ".codex/hooks.json",
                    ".codex/rules/default.rules",
                    ".codex/agents/a.toml",
                    ".agents/skills/a/SKILL.md",
                    ".agents/plugins/marketplace.json",
                    "packages/app/.codex/config.toml",
                    "plug/.codex-plugin/plugin.json",
                    "plug/hooks/hooks.json",
                    "plug/.mcp.json",
                ],
                &["AGENTS.md", ".claude/settings.json", ".agents/rules/a.md"],
            ),
            (
                "opencode",
                &[
                    "opencode.json",
                    "packages/app/opencode.jsonc",
                    ".opencode/agents/a.md",
                    ".opencode/plugins/a.ts",
                    ".claude/skills/a/SKILL.md",
                    ".agents/skills/a/SKILL.md",
                ],
                &["AGENTS.md", ".claude/settings.json", "tui.json"],
            ),
            (
                "pi",
                &[
                    ".pi/settings.json",
                    ".pi/mcp.json",
                    ".pi/extensions/a.ts",
                    ".pi/skills/a/SKILL.md",
                    ".agents/skills/a/SKILL.md",
                ],
                &[".pi/prompts/a.md", ".pi/SYSTEM.md", ".pi/APPEND_SYSTEM.md"],
            ),
            (
                "devin",
                &[
                    ".devin/config.json",
                    ".devin/hooks.v1.json",
                    ".agents/agents/a.md",
                    ".claude/settings.json",
                    ".mcp.json",
                    ".cursor/mcp.json",
                    "opencode.json",
                    ".github/skills/a/SKILL.md",
                ],
                &[
                    ".devin/rules/a.md",
                    ".agents/rules/a.md",
                    ".github/workflows/ci.yml",
                ],
            ),
            (
                "agy",
                &[
                    ".agents/hooks.json",
                    ".agents/mcp_config.json",
                    "_agents/skills/a/SKILL.md",
                    ".agent/plugins/a/plugin.json",
                    ".gemini/config.json",
                ],
                &["GEMINI.md", ".agents/rules/a.md", ".claude/settings.json"],
            ),
        ] {
            assert!(
                AgentType::from_command(Some(command)).is_some(),
                "{command}"
            );
            let all: Vec<(&str, &str)> = counts
                .iter()
                .chain(does_not)
                .map(|path| (*path, "x"))
                .collect();
            let mut counts: Vec<String> = counts.iter().map(|p| p.to_string()).collect();
            counts.sort();
            assert_eq!(files_of(command, &holding(&all)), counts, "{command}");
        }
    }

    /// Scenario: A role's command is a wrapper script the deck cannot see an agent in. Every agent's permission files count for it, since it may start any of them, and so does the script itself.
    #[spec("substrate/trust/003")]
    #[test]
    fn trust_003_a_command_with_no_known_agent_counts_every_agents_files() {
        let all = holding(&[
            (".claude/settings.json", "x"),
            (".codex/config.toml", "x"),
            ("opencode.json", "x"),
            (".pi/settings.json", "x"),
            (".devin/config.json", "x"),
            (".gemini/config.json", "x"),
            ("run.sh", "x"),
        ]);
        assert_eq!(files_of("./run.sh", &all).len(), all.files.len());
    }

    /// Scenario: A role declares one agent and its command starts another. The files of both count, since the declaration does not change what runs.
    #[spec("substrate/trust/003")]
    #[test]
    fn trust_003_an_agent_declared_beside_the_commands_own_adds_its_files() {
        let mut both = role("x", "claude");
        both.agent = Some("pi".into());
        let files = [
            ".claude/settings.json",
            ".codex/config.toml",
            ".pi/mcp.json",
        ];
        let all = of(&holding(&files.map(|path| (path, "x"))), &[both]);
        let counted: Vec<_> = all.roles["x"].files.keys().collect();
        assert_eq!(counted, [files[0], files[2]]);
    }

    /// Scenario: Roles' commands name files of the repository in every way words can: as an option's value, a variable's, with a space or an `=` in the name, inside a quoted command, from the folder the agent starts in and from the top. Each file counts, and what no word names does not.
    #[spec("substrate/trust/003")]
    #[test]
    fn trust_003_what_a_word_of_a_plain_command_names_counts() {
        for (command, counts) in [
            ("claude --settings ci/a.json", &["ci/a.json"][..]),
            ("claude --settings=ci/a.json", &["ci/a.json"]),
            ("CONFIG=./ci/a.json opencode", &["ci/a.json"]),
            (
                "claude --settings 'ci/a=b.json'",
                &["ci/a=b.json", "b.json"],
            ),
            (
                "claude --settings='ci/a=b.json'",
                &["ci/a=b.json", "b.json"],
            ),
            (
                r#"claude --settings "ci/my policy.json""#,
                &["ci/my policy.json"],
            ),
            ("env sh -c 'claude --settings ci/a.json'", &["ci/a.json"]),
            (r#"codex -c 'file="ci/a.json"'"#, &["ci/a.json"]),
            ("claude --add-dir ci", &["ci"]),
            ("env -Cci claude", &["ci"]),
            ("claude --settings policy[1m]", &["policy1", "policym"]),
            ("claude --model opus[1m] 'and ci'", &["ci"]),
            (
                "claude --settings app.json",
                &["app.json", "packages/app.json"],
            ),
        ] {
            let named = named(command, "packages").expect(command);
            for path in counts {
                assert!(named.contains(*path), "{command}: {named:?}");
            }
            assert!(!named.contains("other.json"));
        }
        let all = holding(&[("ci/a.json", "x"), ("ci/b.json", "x")]);
        assert_eq!(files_of("claude --settings ci/a.json", &all), ["ci/a.json"]);
        assert_eq!(files_of("claude --add-dir ci", &all).len(), 2);
        assert_eq!(
            wanted(["pi ci/link/../a.json"], None).paths,
            ["ci/link/../a.json", "pi"],
            "the host knows where the link leads"
        );
    }

    /// Scenario: Commands use shell syntax, quoted or not, lead out of the repository, name all of it, or start a program the deck does not know or a launcher with options of its own. None is refused: any change in the repository asks again, and the person is told why. A plain command beside them asks for nothing but its own files.
    #[spec("substrate/trust/003")]
    #[test]
    fn trust_003_a_command_that_is_not_plain_counts_the_whole_repository() {
        let dir = crate::test_temp::tempdir().unwrap();
        let agent = Started::Agent("ClaudeCode".into());
        let check = |command: &str, content: &str| {
            let now = of(&holding(&[("src/x", content)]), &[role("lead", command)]);
            let said = verdict(dir.path(), WIDGETS, &agent, &now).unwrap();
            approve(dir.path(), WIDGETS, &agent, &now).unwrap();
            said
        };
        for command in [
            "claude --settings $X",
            r#"claude --settings "$X""#,
            r#"sh -c "$SCRIPT""#,
            "(cd ci); claude --settings policy.json",
            "cd ci | cat; claude --settings policy.json",
            "cd ci && claude --settings policy.json",
            "sh -c 'cd ci && claude --settings policy.json'",
            "sh -c 'claude<policy.json'",
            "claude --settings [p]olicy.json",
            "claude --settings policy[1m].json",
            "claude --settings p*.json",
            "claude --settings p?licy.json",
            "claude --settings {ci,x}/policy.json",
            "claude --settings ~/policy.json",
            "claude # policy.json",
            "claude --settings `cat x`",
            "claude --settings\npolicy.json",
            r"claude --settings ci\policy.json",
            "claude 'is it done?'",
            "claude 'not closed",
            "claude \"don't\"",
            "claude --settings ../policy.json",
            "claude --settings=/deck/work/widgets/policy.json",
            "claude --add-dir .",
            "worker",
            "FOO=1 env worker",
            "npx -y @acme/worker",
            "npm -w app run worker",
            "yarn workspace app worker",
            "devbox run -c ci worker",
            "env -C ci npm run worker",
            "sh -c worker",
            "env -S worker",
        ] {
            check(command, "a");
            assert_eq!(
                check(command, "a"),
                Verdict::Trusted { news: vec![] },
                "{command}"
            );
            let why = vec![format!("role lead's {ANY_CHANGE}")];
            assert_eq!(check(command, "b"), Verdict::Changed(why), "{command}");
        }
        check("claude", "a");
        assert_eq!(check("claude", "b"), Verdict::Trusted { news: vec![] });
    }

    /// Scenario: Roles are started by devbox, npm and the like, some of them behind variables, `env`, a shell or another launcher, in a subfolder too. A change of the launcher's own file asks again, naming it, and so does one that was not there before; a change of another file does not. An agent started directly asks for none of them.
    #[spec("substrate/trust/003")]
    #[test]
    fn trust_003_what_a_launcher_reads_its_scripts_from_counts() {
        let dir = crate::test_temp::tempdir().unwrap();
        let agent = Started::Agent("ClaudeCode".into());
        let list = CredentialList::default();
        let check = |command: &str, files: &[(&str, &str)]| {
            let mut lead = role("lead", command);
            lead.agent = Some("claude".into());
            let setup = TeamSetup::default();
            let all = holding(files);
            let now = Permissions::of(&all, &[lead], setup, Some("packages/app"), &list);
            let said = verdict(dir.path(), WIDGETS, &agent, &now).unwrap();
            approve(dir.path(), WIDGETS, &agent, &now).unwrap();
            said
        };
        for (command, file) in [
            ("devbox run agent-coder", "devbox.json"),
            (
                "FOO=1 env BAR=2 devbox run agent-coder",
                "packages/devbox.json",
            ),
            ("npm run worker", "package.json"),
            (
                "npm run worker -- --model opus",
                "packages/app/package.json",
            ),
            ("nohup pnpm worker", "packages/app/.npmrc"),
            ("sh -c 'npm run worker'", "package.json"),
            ("devbox run npm run worker", "package.json"),
            ("yarn worker", ".yarnrc.yml"),
            ("bun run worker", "bunfig.toml"),
            ("make worker", "Makefile"),
            ("just worker", "justfile"),
            ("task worker", "Taskfile.yml"),
            ("mise run worker", "mise-tasks/worker"),
        ] {
            let other = ("src/main.rs", "a");
            check(command, &[other]);
            let said = |what: &str| Verdict::Changed(vec![format!("role lead's {file} {what}")]);
            assert_eq!(
                check(command, &[other, (file, "a")]),
                said("was added"),
                "{command}"
            );
            assert_eq!(
                check(command, &[("src/main.rs", "b"), (file, "a")]),
                Verdict::Trusted { news: vec![] },
                "{command}"
            );
            assert_eq!(
                check(command, &[other, (file, "b")]),
                said("changed"),
                "{command}"
            );
            let listed = wanted([command], Some("packages/app")).paths;
            let is_listed = listed.iter().any(|path| is_in(file, path));
            assert!(is_listed, "{command}: the host is asked for it");
        }
        for command in ["claude", "claude 'run npm'", "bash scripts/lead.sh"] {
            check(command, &[("package.json", "a")]);
            let now = check(command, &[("package.json", "b"), ("devbox.json", "a")]);
            assert_eq!(now, Verdict::Trusted { news: vec![] }, "{command}");
        }
    }

    /// Scenario: A person approves a start while another takes the trust in its repository back. The approval that was under way is refused and leaves nothing trusted, whatever was trusted before; one made after it goes ahead, and another repository's is not touched.
    #[spec("substrate/trust/004")]
    #[test]
    fn trust_004_a_revoke_wins_over_an_approval_under_way() {
        let dir = crate::test_temp::tempdir().unwrap();
        let team = Started::Team("t".into());
        let now = of(&holding(&[]), &[role("lead", "claude")]);
        let other = "https://github.com/acme/other";
        for before in [None, Some(&now)] {
            if let Some(before) = before {
                approve(dir.path(), WIDGETS, &team, before).unwrap();
            }
            let seen = revocations(dir.path(), WIDGETS);
            let others = revocations(dir.path(), other);
            revoke(dir.path(), WIDGETS).unwrap();
            let late = approve_since(dir.path(), WIDGETS, &team, &now, seen);
            assert_eq!(late, Err(REVOKED_MEANWHILE.to_string()));
            let left = verdict(dir.path(), WIDGETS, &team, &now);
            assert_eq!(left, Ok(Verdict::New));
            assert!(approve_since(dir.path(), other, &team, &now, others).is_ok());
        }
        let seen = revocations(dir.path(), WIDGETS);
        let first = approve_since(dir.path(), WIDGETS, &team, &now, seen);
        assert_eq!(first, Ok(Verdict::New));
        let again = approve_since(dir.path(), WIDGETS, &team, &now, seen);
        assert_eq!(again, Ok(Verdict::Trusted { news: vec![] }));
    }

    /// Scenario: A person starts a team from a repository. Started again unchanged it goes ahead; then each thing that decides a role's permissions is changed in turn, a narrowing among them: a file edited, added or removed, a command, an agent, a role added or removed. Each asks once, naming what changed, and once a person starts it again that state goes ahead and the old one asks.
    #[spec("substrate/trust/004")]
    #[test]
    fn trust_004_any_change_to_what_decides_permissions_asks_once() {
        let dir = crate::test_temp::tempdir().unwrap();
        let team = Started::Team("feature".into());
        let check = |now: &Permissions| verdict(dir.path(), WIDGETS, &team, now).unwrap();
        let roles = || vec![role("lead", "claude"), role("coder", "codex")];
        let files = [
            (".claude/settings.json", "allow a, b"),
            (".codex/config.toml", "x"),
        ];
        let first = of(&holding(&files), &roles());
        assert_eq!(check(&first), Verdict::New);
        approve(dir.path(), WIDGETS, &team, &first).unwrap();
        assert_eq!(check(&first), Verdict::Trusted { news: vec![] });

        let mut other_command = roles();
        other_command[1].command = "codex --sandbox read-only".into();
        let mut other_agent = roles();
        other_agent[1].agent = Some("claude".into());
        let mut one_more = roles();
        one_more.push(role("tester", "claude"));
        for (now, said) in [
            (
                of(
                    &holding(&[(".claude/settings.json", "allow a"), files[1]]),
                    &roles(),
                ),
                "role lead's .claude/settings.json changed",
            ),
            (
                of(
                    &holding(&[files[0], files[1], (".mcp.json", "x")]),
                    &roles(),
                ),
                "role lead's .mcp.json was added",
            ),
            (
                of(&holding(&files[1..]), &roles()),
                "role lead's .claude/settings.json was removed",
            ),
            (
                of(&holding(&files), &other_command),
                "role coder's command changed",
            ),
            (
                of(&holding(&files), &other_agent),
                "role coder's agent changed",
            ),
            (of(&holding(&files), &one_more), "role tester is new"),
            (of(&holding(&files), &roles()[..1]), "role coder is gone"),
        ] {
            let Verdict::Changed(changes) = check(&now) else {
                panic!("{said}: {:?}", check(&now));
            };
            assert!(changes.iter().any(|c| c == said), "{said}: {changes:?}");
            approve(dir.path(), WIDGETS, &team, &now).unwrap();
            assert_eq!(check(&now), Verdict::Trusted { news: vec![] }, "{said}");
            assert!(matches!(check(&first), Verdict::Changed(_)), "{said}");
            approve(dir.path(), WIDGETS, &team, &first).unwrap();
        }
    }

    /// Scenario: The deck gets a credential a trusted role's agent did not have. The next start asks, naming the role's credentials.
    #[spec("substrate/trust/004")]
    #[test]
    fn trust_004_another_credential_asks() {
        let dir = crate::test_temp::tempdir().unwrap();
        let team = Started::Team("feature".into());
        let roles = [role("lead", "claude")];
        let none = of(&holding(&[]), &roles);
        approve(dir.path(), WIDGETS, &team, &none).unwrap();
        let list = CredentialList::from_flags(&["anthropic=widgets/model/key".to_string()])
            .expect("a credentials list");
        let with = |list: &CredentialList| {
            Permissions::of(&holding(&[]), &roles, TeamSetup::default(), None, list)
        };
        let now = with(&list);
        assert_eq!(
            verdict(dir.path(), WIDGETS, &team, &now).unwrap(),
            Verdict::Changed(vec!["role lead's credentials changed".into()])
        );

        // The same host and header, with one thing about the row changed.
        let given = |row: &str| with(&CredentialList::from_flags(&[row.to_string()]).unwrap());
        let first = "custom:models.example.com=team/limited/key,env=MODEL_KEY";
        approve(dir.path(), WIDGETS, &team, &given(first)).unwrap();
        for other in [
            "custom:models.example.com=team/elevated/key,env=MODEL_KEY",
            "custom:models.example.com=team/limited/key,env=OTHER_KEY",
            "custom:models.example.com=team/limited/key,prefix=Key ,env=MODEL_KEY",
        ] {
            assert_eq!(
                verdict(dir.path(), WIDGETS, &team, &given(other)).unwrap(),
                Verdict::Changed(vec!["role lead's credentials changed".into()]),
                "{other}"
            );
        }
        let shown = &given(first).roles["lead"].credentials;
        assert!(shown[0].contains("team/limited/key"), "{shown:?}");
    }

    /// Scenario: A trusted team's prompt, description and `clear` change, and so does a source file, then when its workers start and how long one may stay silent. It starts without asking, saying each time what changed; once noted, the next start says nothing. Noting a team whose permissions also changed grants it nothing.
    #[spec("substrate/trust/004")]
    #[test]
    fn trust_004_what_a_role_is_told_is_news_and_never_asks() {
        let dir = crate::test_temp::tempdir().unwrap();
        let team = Started::Team("feature".into());
        let check = |now: &Permissions| verdict(dir.path(), WIDGETS, &team, now).unwrap();
        let mut roles = vec![role("coder", "claude")];
        approve(dir.path(), WIDGETS, &team, &of(&holding(&[]), &roles)).unwrap();
        roles[0].prompt_template = Some("Do something else.".into());
        roles[0].description = Some("New.".into());
        roles[0].clear = false;
        let now = of(&holding(&[("src/main.rs", "new")]), &roles);
        let news = [
            "role coder's prompt changed",
            "role coder's description changed",
            "role coder's place in the team changed",
        ];
        assert_eq!(
            check(&now),
            Verdict::Trusted {
                news: news.map(String::from).to_vec()
            }
        );
        note_told(dir.path(), WIDGETS, &team, &now).unwrap();
        assert_eq!(check(&now), Verdict::Trusted { news: vec![] });

        for (on_demand, minutes, said) in [
            (
                true,
                None,
                "the team's workers now start when they are first needed",
            ),
            (true, Some(0), "the time a worker may stay silent changed"),
        ] {
            let mut now = now.clone();
            now.team = TeamSetup {
                on_demand,
                worker_response_timeout_minutes: minutes,
            };
            let news = vec![said.to_string()];
            assert_eq!(check(&now), Verdict::Trusted { news });
            note_told(dir.path(), WIDGETS, &team, &now).unwrap();
            assert_eq!(check(&now), Verdict::Trusted { news: vec![] });
        }

        roles[0].command = "claude --dangerously-skip-permissions".into();
        let wider = of(&holding(&[]), &roles);
        note_told(dir.path(), WIDGETS, &team, &wider).unwrap();
        assert!(matches!(check(&wider), Verdict::Changed(_)));
    }

    /// Scenario: Trust is taken back from a repository two things were started from. Both ask again, another repository's trust stays, and taking it back twice says there was none. A trust file that cannot be read refuses rather than trusting or forgetting.
    #[spec("substrate/trust/004")]
    #[test]
    fn trust_004_revoking_covers_the_whole_repository() {
        let dir = crate::test_temp::tempdir().unwrap();
        let (team, agent) = (Started::Team("t".into()), Started::Agent("Pi".into()));
        let now = of(&holding(&[]), &[role("lead", "claude")]);
        let other = "https://github.com/acme/other";
        for (repository, started) in [(WIDGETS, &team), (WIDGETS, &agent), (other, &team)] {
            approve(dir.path(), repository, started, &now).unwrap();
        }
        assert_eq!(revoke(dir.path(), WIDGETS), Ok(true));
        assert_eq!(revoke(dir.path(), WIDGETS), Ok(false));
        let check = |repository, started| verdict(dir.path(), repository, started, &now);
        assert_eq!(check(WIDGETS, &team), Ok(Verdict::New));
        assert_eq!(check(WIDGETS, &agent), Ok(Verdict::New));
        assert_eq!(check(other, &team), Ok(Verdict::Trusted { news: vec![] }));
        assert_eq!(approved(dir.path(), WIDGETS, &team), Ok(false));
        assert_eq!(approved(dir.path(), other, &team), Ok(true));
        assert_eq!(approved(dir.path(), other, &agent), Ok(false));

        super::super::cluster_state::write_owner_only(dir.path(), &dir.path().join(FILE), b"{")
            .unwrap();
        assert!(check(other, &team).is_err());
        assert!(approve(dir.path(), other, &team, &now).is_err());
    }

    /// Scenario: What a start shows is approved by its digest. The same start gives the same one, and another commit, repository, team, permission or prompt gives another.
    #[spec("substrate/trust/004")]
    #[test]
    fn trust_004_the_digest_covers_everything_shown() {
        let team = Started::Team("t".into());
        let mut roles = vec![role("lead", "claude")];
        let now = of(&holding(&[]), &roles);
        let shown = digest(WIDGETS, "c1", &team, &now);
        assert_eq!(shown, digest(WIDGETS, "c1", &team, &now.clone()));
        roles[0].prompt_template = None;
        for other in [
            digest(WIDGETS, "c2", &team, &now),
            digest("https://github.com/acme/other", "c1", &team, &now),
            digest(WIDGETS, "c1", &Started::Agent("t".into()), &now),
            digest(
                WIDGETS,
                "c1",
                &team,
                &of(&holding(&[(".mcp.json", "x")]), &roles),
            ),
            digest(WIDGETS, "c1", &team, &of(&holding(&[]), &roles)),
        ] {
            assert_ne!(shown, other);
        }
    }
}
