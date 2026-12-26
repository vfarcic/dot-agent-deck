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
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::credential_list::CredentialList;
use crate::agent_link::frame::{RepositoryContents, WantedFiles, is_in, path_inside};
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

/// What the deck asks a host to list so that [`Permissions::of`] can be
/// worked out for roles started with `commands`.
pub(crate) fn wanted<'a>(
    commands: impl IntoIterator<Item = &'a str>,
    folder: Option<&str>,
) -> WantedFiles {
    let paths: BTreeSet<String> = commands
        .into_iter()
        .flat_map(|command| paths_in(command, folder))
        .collect();
    WantedFiles {
        paths: paths.into_iter().collect(),
        ..wanted_by(None)
    }
}

/// Options that let an agent work in a folder and take nothing from it that
/// [`wanted_by`] does not find anywhere already.
const FOLDER_OPTIONS: &[&str] = &["--add-dir", "--cd", "-C", "--dir"];

/// The paths of the repository `command` hands to what it starts, as the
/// value of an option (`--settings ci/claude.json`) or of a variable
/// (`OPENCODE_CONFIG=ci/opencode.json`), read from `folder`, where the agent
/// starts. A script the command runs is not one: scripts are not compared.
fn paths_in(command: &str, folder: Option<&str>) -> Vec<String> {
    let mut words = shlex::split(command)
        .unwrap_or_else(|| command.split_whitespace().map(str::to_string).collect());
    // `sh -c '<script>'`: the script's own words.
    for _ in 0..4 {
        words = words
            .into_iter()
            .flat_map(|word| match shlex::split(&word) {
                Some(inner) if inner.len() > 1 => inner,
                _ => vec![word],
            })
            .collect();
    }
    let mut at = folder.unwrap_or_default().to_string();
    let mut found = Vec::new();
    let mut options = false;
    let mut skip = false;
    let mut words = words.iter().map(|w| w.trim_end_matches(';')).peekable();
    while let Some(word) = words.next() {
        if word == "cd" {
            // What follows is a program again.
            options = false;
            if let Some(to) = words.next() {
                at = path_inside(&at, to).unwrap_or_default();
            }
            continue;
        }
        if matches!(word, "&&" | "||" | "|" | "exec") {
            options = false;
            continue;
        }
        let value = match word.split_once('=') {
            Some((name, value)) if !FOLDER_OPTIONS.contains(&name) => Some(value),
            Some(_) => None,
            None if word.starts_with('-') => {
                options = true;
                skip = FOLDER_OPTIONS.contains(&word);
                continue;
            }
            None => (options && !skip).then_some(word),
        };
        let path = value.and_then(|value| path_inside(&at, value));
        found.extend(path.filter(|path| !path.is_empty()));
    }
    found
}

/// What decides what one role may do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolePermissions {
    /// Its agent's name; empty for one the deck does not know.
    pub agent: String,
    pub command: String,
    /// Where the deck signs it in, and with which header.
    pub credentials: Vec<String>,
    /// The files its agent takes permissions from, each with its content's
    /// hash.
    pub files: BTreeMap<String, String>,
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

/// One start from a repository, as far as trust goes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    /// By role name; a single agent is one role with an empty name.
    pub roles: BTreeMap<String, RolePermissions>,
    /// What each role is told, by the same names.
    pub told: BTreeMap<String, RoleText>,
}

impl Permissions {
    /// What `contents` give `roles`, which start in `folder`, on a deck whose
    /// credentials are `list`.
    pub(crate) fn of(
        contents: &RepositoryContents,
        roles: &[OrchestrationRoleConfig],
        folder: Option<&str>,
        list: &CredentialList,
    ) -> Self {
        let mut all = Self::default();
        for role in roles {
            let agent = role.resolved_agent_type();
            let credentials = credentials_of(agent.as_ref(), list);
            let named = paths_in(&role.command, folder);
            let read = wanted_by(agent.as_ref()).select(contents.files.keys());
            let files = contents
                .files
                .iter()
                .filter(|(path, _)| {
                    read.contains(path.as_str()) || named.iter().any(|n| is_in(path, n))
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
        }
        cut(said)
    }

    /// What differs in `now` of what the roles are told.
    fn news(&self, now: &Self) -> Vec<String> {
        let mut said = Vec::new();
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

/// A name from the repository, on one line and with nothing hidden in it.
fn plain(name: &str) -> String {
    crate::interrupted_work::display_value(name)
}

fn cut(mut said: Vec<String>) -> Vec<String> {
    if said.len() > MAX_CHANGES {
        let more = said.len() - MAX_CHANGES;
        said.truncate(MAX_CHANGES);
        said.push(format!("and {more} more"));
    }
    said
}

/// Where a deck with `list` signs `agent` in, and with which header.
pub(crate) fn credentials_of(agent: Option<&AgentType>, list: &CredentialList) -> Vec<String> {
    let all: BTreeSet<String> = super::credentials::granted(agent, list)
        .iter()
        .map(|grant| format!("{} ({})", grant.host, grant.credential.header()))
        .collect();
    all.into_iter().collect()
}

/// What a start is compared with: the team of one name, or a single agent of
/// one kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Started {
    Team(String),
    Agent(String),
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

/// Held while the store is read and written again.
static WRITING: Mutex<()> = Mutex::new(());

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

/// Trust `started` from `repository` as `now` has it. Only for a person's
/// request.
pub(crate) fn approve(
    dir: &Path,
    repository: &str,
    started: &Started,
    now: &Permissions,
) -> Result<(), String> {
    write(dir, |store| {
        store
            .repositories
            .entry(repository.to_string())
            .or_default()
            .insert(started.key(), now.clone());
    })
}

/// Note what the roles of a start that went ahead are told now, so the next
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
            kept.told = now.told.clone();
        }
    })
}

/// Take back the trust in `repository`, whatever was started from it.
/// Answers whether there was any.
pub(crate) fn revoke(dir: &Path, repository: &str) -> Result<bool, String> {
    write(dir, |store| store.repositories.remove(repository).is_some())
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
            files: files
                .iter()
                .map(|(path, holds)| (path.to_string(), holds.to_string()))
                .collect(),
            ..Default::default()
        }
    }

    fn of(contents: &RepositoryContents, roles: &[OrchestrationRoleConfig]) -> Permissions {
        Permissions::of(contents, roles, None, &CredentialList::default())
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

    /// Scenario: A role's command is a wrapper script the deck cannot see an agent in. Every agent's permission files count for it, since it may start any of them.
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
        assert_eq!(files_of("./run.sh", &all).len(), all.files.len() - 1);
    }

    /// Scenario: A command hands its agent a settings file, an MCP file, a plugin folder or a configuration variable from the repository, plainly, with `=`, after `cd` or inside `sh -c`. Each named path counts, whatever it is called. A script the command runs, a folder it may only work in, and a path outside the repository do not.
    #[spec("substrate/trust/003")]
    #[test]
    fn trust_003_a_file_the_command_names_counts() {
        for (command, folder, paths) in [
            ("claude --settings ci/s.json", None, &["ci/s.json"][..]),
            ("claude --settings=ci/s.json", None, &["ci/s.json"]),
            (
                "claude --mcp-config a.json b.json",
                None,
                &["a.json", "b.json"],
            ),
            ("claude --plugin-dir ./plug/", None, &["plug"]),
            (
                "claude --settings s.json",
                Some("packages/app"),
                &["packages/app/s.json"],
            ),
            ("cd ci && claude --settings ../s.json", None, &["s.json"]),
            (
                "sh -c 'cd ci; claude --settings s.json'",
                None,
                &["ci/s.json"],
            ),
            ("OPENCODE_CONFIG=ci/o.json opencode", None, &["ci/o.json"]),
            ("bash scripts/start.sh", None, &[]),
            ("claude --add-dir ../other --add-dir docs", None, &[]),
            ("claude --settings /etc/s.json", None, &[]),
            ("claude --settings ../../s.json", None, &[]),
        ] {
            assert_eq!(paths_in(command, folder), paths, "{command}");
            let asked = wanted([command], folder).paths;
            assert!(
                paths.iter().all(|p| asked.contains(&p.to_string())),
                "{command}"
            );
        }
        let all = holding(&[("ci/s.json", "x"), ("ci/other.json", "x")]);
        assert_eq!(files_of("claude --settings ci/s.json", &all), ["ci/s.json"]);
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
        let now = Permissions::of(&holding(&[]), &roles, None, &list);
        assert_eq!(
            verdict(dir.path(), WIDGETS, &team, &now).unwrap(),
            Verdict::Changed(vec!["role lead's credentials changed".into()])
        );
    }

    /// Scenario: A trusted team's prompt, description and `clear` change, and so does a source file. It starts without asking, saying what the roles are now told that they were not; once noted, the next start says nothing. Noting a team whose permissions also changed grants it nothing.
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
