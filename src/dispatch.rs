use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::agent_pty::AgentPtyRegistry;
use crate::event::BroadcastMsg;
use crate::scheduler::StderrNotifier;
use crate::spawn::{SpawnKind, SpawnRequest, SpawnShapeOverride, spawn};
use crate::worktree::{
    RemovalPolicy, WorktreeCreation, WorktreeRegistry, create_worktree_from, record_worktree,
    remove_worktree, run_git_capture, run_git_status,
};
use crate::worktree_owner::Creator;

/// PRD #220: the orchestrations a dispatch out of `dir` could start, by resolved
/// name. Empty means only a single agent is available.
///
/// `dir` must be the CALLER's repo dir — the same directory `handle_dispatch`
/// resolves its target from. An earlier cut computed this in the CLI process from
/// its own `current_dir()` and let the spawn resolve names against the WORKTREE
/// dir instead; because `load_project_config` normalises an unnamed orchestration
/// to its directory basename, the same entry was then `myrepo` in the listing and
/// `myrepo-dispatch-<slug>` at spawn time — a name the listing offered and the
/// spawn could never match. The listing is now answered by the daemon
/// ([`list_targets_response`]) precisely so both sides share one basis.
///
/// Roleless `[[orchestrations]]` are filtered out because the spawn skips them
/// too — listing one would offer a target that cannot be spawned.
///
/// Issue #704: each entry also carries whether it is the one a dispatch that names
/// nothing would open, resolved through the SAME
/// [`crate::project_config::default_orchestration`] the spawn uses. Deriving the
/// marker here independently is exactly the two-lists-that-drift shape this issue
/// is about, so it is derived from the selector or not at all.
pub fn available_orchestrations(
    config: Option<&crate::project_config::ProjectConfig>,
    dir: &Path,
) -> Vec<crate::event::ListedOrchestration> {
    let Some(cfg) = config else {
        return Vec::new();
    };
    // Matched by INDEX, not by name: duplicate orchestration names are only a
    // validation warning, so comparing names would put `[default]` on every
    // namesake and tell the reader the choice is ambiguous when it is not.
    let default_index = crate::project_config::default_orchestration(cfg, dir).map(|d| d.index);
    cfg.orchestrations
        .iter()
        .enumerate()
        .filter(|(_, o)| !o.roles.is_empty())
        .map(|(i, o)| crate::event::ListedOrchestration {
            default: default_index == Some(i),
            name: crate::project_config::resolve_orchestration_name(&o.name, dir),
            roles: o.roles.len(),
        })
        .collect()
}

/// Human-readable `--list-targets` output, read by the dispatcher agent and
/// relayed to the user.
///
/// Schedule/authoring modes are absent by construction: a schedule creates a
/// FUTURE task, so it is not something a dispatch can start, and the dispatcher
/// option itself is not a target either. Only real spawn shapes appear.
pub fn render_available_targets(orchestrations: &[crate::event::ListedOrchestration]) -> String {
    let mut out = String::from("Available dispatch targets:\n");
    out.push_str("  single            one agent (--single)\n");
    if orchestrations.is_empty() {
        out.push_str(
            "\nNo orchestrations are defined here, so `single` is the only target.\n\
             Dispatch with `--single`.\n",
        );
        return out;
    }
    for o in orchestrations {
        // The name is SINGLE-QUOTED in the suggested command, not bare: an
        // orchestration named `code review` produced `--orchestration code review`,
        // which clap reads as the name `code` plus a stray positional and rejects
        // outright — leaving no way to pick the target just offered.
        //
        // Issue #704: the `[default]` marker is what makes "dispatch without
        // naming one" a legible choice rather than a coin flip the reader has to
        // reconstruct from the file's order.
        let marker = if o.default { "  [default]" } else { "" };
        out.push_str(&format!(
            "  orchestration     '{name}' — {roles} roles (--orchestration '{name}'){marker}\n",
            name = o.name,
            roles = o.roles,
        ));
    }
    out.push_str(
        "\nAsk the user which they want before dispatching, then pass the matching flag.\n",
    );
    out
}

/// Build the daemon's reply to a `--list-targets` request for `cwd`.
///
/// Four states the caller must be able to tell apart, none of which an empty list
/// alone can express:
///
/// * pane cwd UNKNOWN (no matching agent record) → say so. Rendering this as "no
///   orchestrations are defined here" would be a claim about a repo we never
///   looked at, and the agent would relay it as fact;
/// * no config file → only `single` is available, which is the truth;
/// * config present but UNPARSEABLE → `error` is set and named, because
///   `load_config_for_dir` swallows the parse error and a silent "no orchestrations
///   here" would walk the user past a broken config without ever learning it is
///   broken;
/// * config parsed → every role-bearing orchestration, under the name the spawn
///   will resolve it to.
pub fn list_targets_response(cwd: Option<&Path>) -> crate::event::ListTargetsResponse {
    use crate::event::ListTargetsResponse;
    let Some(dir) = cwd else {
        let msg = "could not determine this pane's working directory".to_string();
        return ListTargetsResponse {
            rendered: "Could not determine this pane's working directory, so the available \
                       orchestrations are unknown. This is NOT the same as the repo having \
                       none — do not report it that way. Dispatch `--single` to start one \
                       agent, or `--orchestration <name>` if you know the name.\n"
                .to_string(),
            orchestrations: Vec::new(),
            error: Some(msg),
        };
    };
    match crate::project_config::load_project_config(dir) {
        Ok(config) => {
            let found = available_orchestrations(config.as_ref(), dir);
            let mut rendered = render_available_targets(&found);
            // Issue #704: the same sentence the dispatch reply and the daemon log
            // carry, shown to whoever is CHOOSING rather than after the fact.
            if let Some(note) = config
                .as_ref()
                .and_then(|c| crate::project_config::default_orchestration(c, dir))
                .and_then(|chosen| chosen.diagnostic())
            {
                rendered.push_str(&format!("\nNote: {note}\n"));
            }
            ListTargetsResponse {
                rendered,
                orchestrations: found,
                error: None,
            }
        }
        Err(e) => {
            let msg = format!("{e}");
            ListTargetsResponse {
                rendered: format!(
                    "Could not read this repo's .dot-agent-deck.toml, so the available \
                     orchestrations are unknown:\n  {msg}\n\nFix the config, or dispatch \
                     `--single` (which needs no config).\n"
                ),
                orchestrations: Vec::new(),
                error: Some(msg),
            }
        }
    }
}

/// PRD #468: [`list_targets_response`] for `--list-targets --dir <path>` —
/// the targets of that directory's config, which is the one a
/// `dispatch --dir <path>` resolves from. A path that is not absolute or not an
/// existing directory is reported as an error rather than listed as having no
/// orchestrations.
pub fn list_targets_response_for_dir(dir: &str) -> crate::event::ListTargetsResponse {
    let checked = if Path::new(dir).is_absolute() {
        resolve_existing_dir(Path::new(dir))
    } else {
        Err(format!("--dir {dir}: the daemon needs an absolute path"))
    };
    match checked {
        Ok(dir) => list_targets_response(Some(&dir)),
        Err(e) => crate::event::ListTargetsResponse {
            rendered: format!(
                "Could not list the targets of that directory, so its orchestrations are \
                 unknown:\n  {e}\n"
            ),
            orchestrations: Vec::new(),
            error: Some(e),
        },
    }
}

/// The listing of a repository, which only a deck in a cluster starts from.
pub fn repository_not_listed() -> crate::event::ListTargetsResponse {
    let why = crate::substrate::repository::ONLY_ON_A_CLUSTER_DECK;
    crate::event::ListTargetsResponse {
        rendered: format!("{why}\n"),
        orchestrations: Vec::new(),
        error: Some(why.to_string()),
    }
}

/// The command a single-agent dispatch runs.
///
/// `SpawnRequest.command: None` means `$SHELL` in the spawn path, so passing None
/// here starts a **shell**, not an agent: the worktree appears, a pane appears,
/// and the `--task` prompt is posted to the inbox of a shell that never reads it. Before the shape selector
/// this repo never took the single-agent branch (role commands win for an
/// orchestration), which is why it went unnoticed — but any repo with no
/// `[[orchestrations]]` already hit it.
///
/// So resolve a real agent command: the deck's configured `default_command` when
/// set, else the Claude default, mirroring what the interactive new-pane form does
/// for a blank Command field (`resolve_authoring_command`). "Single agent" has to
/// mean an agent.
pub fn resolve_single_agent_command(configured: Option<&str>) -> String {
    let trimmed = configured.unwrap_or_default().trim();
    if trimmed.is_empty() {
        crate::agent_registry::CLAUDE_CODE
            .default_command
            .unwrap_or("claude")
            .to_string()
    } else {
        trimmed.to_string()
    }
}

/// Issue #1602: how the pane that asked for a dispatch was configured to run,
/// read from the daemon's own record of that pane
/// ([`AgentPtyRegistry::configured_launch_of`]).
pub type DispatcherLaunch = crate::agent_pty::ConfiguredLaunch;

/// What a single-agent unit is started with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SingleUnitLaunch {
    pub command: String,
    /// `Some` when the launch carries its own agent type and shell: a command
    /// the dispatch chose ([`ChosenLaunch`]), or the dispatcher's own, carrying
    /// how the dispatcher ran it. `None` for the fallbacks, which the spawn
    /// starts the way it always has.
    pub inherited: Option<crate::spawn::InheritedLaunch>,
}

/// Issue #2172: what a dispatch asked its single unit to run, as the caller
/// gave it (`dispatch --command`, `--agent`). Both `None` asks for nothing,
/// and the unit is started exactly as before the flags existed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LaunchChoice<'a> {
    pub command: Option<&'a str>,
    pub agent: Option<&'a str>,
}

impl LaunchChoice<'_> {
    /// Whether the caller chose anything.
    pub fn is_empty(&self) -> bool {
        self.command.is_none() && self.agent.is_none()
    }
}

/// Issue #2172: a [`LaunchChoice`] resolved to a command and the agent it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenLaunch {
    pub command: String,
    pub agent_type: crate::event::AgentType,
}

/// The longest stretch of a caller-supplied value a refusal quotes back.
const MAX_QUOTED_CHOICE_CHARS: usize = 120;

fn quote_choice(value: &str) -> String {
    let mut quoted: String = value.chars().take(MAX_QUOTED_CHOICE_CHARS).collect();
    if value.chars().count() > MAX_QUOTED_CHOICE_CHARS {
        quoted.push('…');
    }
    quoted
}

/// Issue #2172: resolve what `dispatch --command` / `--agent` asked for, or
/// say why it cannot be started. `Ok(None)` when nothing was chosen.
///
/// Run twice, with the same answer: by the CLI, so a mistake is refused before
/// anything reaches the daemon, and by the daemon, which does not trust that
/// every sender is this CLI.
///
/// - `--agent` takes the names a role's `agent = "…"` takes, and an unknown
///   one is refused with the list of known ones. A role's unknown name is only
///   a `validate` warning because the file may be shared across deck versions;
///   here the caller is present to correct it, and a unit started as no agent
///   would get no readiness or prompt-delivery path.
/// - `--command` alone must name a known agent's binary directly (`opencode
///   --model x`); otherwise the deck cannot tell what it starts, for the same
///   reason a role behind `devbox run <script>` declares one (issue #1243), and
///   `--agent` is required. Inferring when it can keeps the common case short.
/// - `--agent` alone runs that agent's default command (`opencode`).
/// - A `--command` that only opens a shell (`bash`, `devbox shell`) is refused
///   with or without `--agent`: nothing in it would read the unit's task.
/// - With both, the declaration wins over what the command looks like, as it
///   does for a role ([`crate::project_config::OrchestrationRoleConfig::resolved_agent_type`]).
pub fn resolve_chosen_launch(choice: LaunchChoice<'_>) -> Result<Option<ChosenLaunch>, String> {
    let declared = match choice.agent.map(str::trim) {
        None => None,
        Some("") => return Err("--agent is empty; name an agent, or leave it out".to_string()),
        Some(name) => match crate::agent_registry::detect_from_basename(name) {
            Some(agent_type) => Some(agent_type),
            None => {
                return Err(format!(
                    "unknown agent '{}' for --agent; known agents: {}",
                    quote_choice(name),
                    crate::agent_registry::declarable_agent_names().join(", ")
                ));
            }
        },
    };
    // A command that only opens a shell (`bash`, `devbox shell`) would give the
    // unit no agent to read its task, whatever `--agent` says: the task would
    // sit in the inbox of a shell. The rule the dispatcher's own command is
    // held to ([`opens_an_interactive_shell`]), refused here rather than
    // skipped, since the caller is present to correct it (Qodo, PR #2176).
    if let Some(command) = choice.command.map(str::trim)
        && !command.is_empty()
        && opens_an_interactive_shell(command)
    {
        return Err(format!(
            "--command '{}' only opens a shell, so the unit would have no agent to give its \
             task to; give the command that starts the agent (for example `devbox run <script>` \
             rather than `devbox shell`)",
            quote_choice(command)
        ));
    }
    match (choice.command.map(str::trim), declared) {
        (None, None) => Ok(None),
        (Some(""), _) => {
            Err("--command is empty; give the command the unit runs, or leave it out".to_string())
        }
        (Some(command), Some(agent_type)) => Ok(Some(ChosenLaunch {
            command: command.to_string(),
            agent_type,
        })),
        (Some(command), None) => match crate::event::AgentType::from_command(Some(command)) {
            Some(agent_type) => Ok(Some(ChosenLaunch {
                command: command.to_string(),
                agent_type,
            })),
            None => Err(format!(
                "--command '{}' does not name an agent the deck recognises, so say which one it \
                 starts with --agent <NAME> (one of: {})",
                quote_choice(command),
                crate::agent_registry::declarable_agent_names().join(", ")
            )),
        },
        (None, Some(agent_type)) => {
            match crate::agent_registry::spec(&agent_type).default_command {
                Some(command) => Ok(Some(ChosenLaunch {
                    command: command.to_string(),
                    agent_type,
                })),
                // Unreachable for a declarable name today: every shipped agent has
                // a default command. Refused rather than guessed if one ever lacks it.
                None => Err(format!(
                    "agent '{}' has no default command; give one with --command",
                    crate::agent_registry::spec(&agent_type).label
                )),
            }
        }
    }
}

/// Issue #2172: the shape a dispatch takes once it is known whether it chose
/// its unit's launch. A chosen command or agent describes ONE agent, so it
/// makes the dispatch single-agent: left to the config, a repo with a default
/// orchestration would start the team and silently drop the choice. Beside an
/// explicit orchestration it is refused rather than ignored, for the same
/// reason; the CLI refuses that combination itself, so only another sender
/// gets this answer. Without a choice the shape is passed through untouched.
pub fn shape_for_chosen_launch(
    chosen: bool,
    shape: Option<&crate::event::DispatchShape>,
) -> Result<Option<crate::event::DispatchShape>, String> {
    match (chosen, shape) {
        (false, shape) => Ok(shape.cloned()),
        (true, Some(crate::event::DispatchShape::Orchestration { .. })) => Err(
            "--command and --agent choose what a single agent runs, and an orchestration's \
             roles carry their own commands; dispatch with --single, or leave them out"
                .to_string(),
        ),
        (true, _) => Ok(Some(crate::event::DispatchShape::SingleAgent)),
    }
}

/// Issue #1602: the command a single-agent unit runs, and as which agent.
///
/// Precedence, first match wins:
///
/// 0. the launch the dispatch itself chose (`dispatch --command` / `--agent`,
///    issue #2172), with the agent it named or that its command reveals;
/// 1. an explicit per-project single-unit command — not offered today; when it
///    is, it goes ABOVE the dispatcher's command, so a project can override
///    what every dispatcher in it would otherwise pass on, and BELOW the
///    dispatch's own choice;
/// 2. the dispatching pane's configured command, with its agent type and its
///    shell, so a dispatcher started as `devbox run agent` gets units started
///    the same way (inside devbox, as Claude Code) rather than as bare
///    `claude` under the daemon's environment;
/// 3. the deck's `default_command`;
/// 4. `claude`.
///
/// Why the dispatch's own choice (0) outranks the per-project slot (1): the
/// slot is a default for units nobody chose a command for, written once for
/// every dispatcher in the project, while `--command` is a decision made for
/// THIS unit by the person (or the dispatcher acting for them) who is present
/// when it is made. The more specific and more recent choice wins, as a
/// command-line flag outranks a config file everywhere else in the deck — and
/// a project slot that won would leave the flag doing nothing in exactly the
/// projects that set one, with no way to override it short of editing the
/// shared config. The slot still outranks the dispatcher's command (2), which
/// is inherited rather than chosen.
///
/// A chosen command runs like a role's command does: a command line that needs
/// a shell runs under `/bin/sh`, not the dispatcher's shell, because it was
/// chosen for the unit rather than copied from how the dispatcher was started.
///
/// `dispatcher` is `None` for a dispatch no pane asked for (the scheduler,
/// unit tests) and for a pane started with no command, which skips step 2. So
/// does a dispatcher whose command only opens an interactive shell
/// ([`opens_an_interactive_shell`]): its agent was started by hand inside that
/// shell, so the command would give the unit a bare shell, into which the
/// task would then be typed and run as shell input. Steps 3 and 4 carry
/// nothing: the spawn derives the type from the command, as it always did.
pub fn resolve_single_unit_launch(
    chosen: Option<&ChosenLaunch>,
    dispatcher: Option<&DispatcherLaunch>,
    default_command: Option<&str>,
) -> SingleUnitLaunch {
    if let Some(chosen) = chosen {
        return SingleUnitLaunch {
            command: chosen.command.clone(),
            inherited: Some(crate::spawn::InheritedLaunch {
                agent_type: Some(chosen.agent_type.clone()),
                shell: crate::agent_pty::command_needs_shell_wrap(&chosen.command)
                    .then(|| crate::platform::shell::fixed_command_shell("/bin/sh")),
            }),
        };
    }
    if let Some(d) = dispatcher {
        let command = d.command.trim();
        if !command.is_empty() && !opens_an_interactive_shell(command) {
            return SingleUnitLaunch {
                command: command.to_string(),
                inherited: Some(crate::spawn::InheritedLaunch {
                    agent_type: d.agent_type.clone(),
                    shell: d.shell.clone(),
                }),
            };
        }
    }
    SingleUnitLaunch {
        command: resolve_single_agent_command(default_command),
        inherited: None,
    }
}

/// The command's program and its arguments, past any leading `env` and
/// `NAME=value` assignments. Whitespace-split: enough to name the program and
/// spot a flag, which is all [`opens_an_interactive_shell`] asks.
fn program_and_args(command: &str) -> (Option<&str>, Vec<&str>) {
    let mut tokens = command.split_whitespace().peekable();
    while let Some(token) = tokens.peek() {
        let assignment = token
            .split_once('=')
            .is_some_and(|(name, _)| !name.is_empty() && !name.contains('/'));
        if *token == "env" || assignment {
            tokens.next();
        } else {
            break;
        }
    }
    let program = tokens.next();
    (program, tokens.collect())
}

fn basename(program: &str) -> &str {
    program.rsplit(['/', '\\']).next().unwrap_or(program)
}

/// Issue #1602 (PR #1603 review): whether `command` only opens an interactive
/// shell — a shell with no script or `-c` to run (`bash`, `zsh -l`), or a
/// project-environment shell (`devbox shell`, `nix develop`, `nix-shell`)
/// without a command to run in it. Such a dispatcher's agent was started by
/// hand inside the shell, so its command must not be handed to a unit.
///
/// A list, so it recognises the shells named in it and nothing else: a
/// launcher it does not know (`tmux`, `ssh host`) is passed on as given.
pub fn opens_an_interactive_shell(command: &str) -> bool {
    const SHELLS: &[&str] = &[
        "sh",
        "bash",
        "zsh",
        "fish",
        "dash",
        "ksh",
        "mksh",
        "tcsh",
        "csh",
        "nu",
        "elvish",
        "xonsh",
        "pwsh",
        "pwsh.exe",
        "powershell",
        "powershell.exe",
        "cmd",
        "cmd.exe",
    ];
    let (Some(program), args) = program_and_args(command) else {
        return false;
    };
    let name = basename(program);
    if SHELLS.contains(&name) {
        // `bash script.sh` runs a script and `bash -lc '…'` a command; only a
        // shell given nothing but options is interactive. `cmd` takes `/c`.
        let runs_something = if name.starts_with("cmd") {
            args.iter()
                .any(|arg| arg.eq_ignore_ascii_case("/c") || arg.eq_ignore_ascii_case("/k"))
        } else {
            // Options that take a value (`--rcfile <file>`, `-o vi`) consume
            // the next word, which is therefore not a script (Qodo, PR #1603).
            const TAKES_A_VALUE: &[&str] = &["-o", "+o", "-O", "+O", "--rcfile", "--init-file"];
            let mut runs = false;
            let mut skip_value = false;
            for arg in &args {
                if skip_value {
                    skip_value = false;
                    continue;
                }
                let is_option = arg.starts_with('-') || arg.starts_with('+');
                if !is_option
                    || arg.eq_ignore_ascii_case("-command")
                    || arg.eq_ignore_ascii_case("-file")
                    || arg.strip_prefix('-').is_some_and(|rest| {
                        rest.chars().all(|c| c.is_ascii_lowercase()) && rest.contains('c')
                    })
                {
                    runs = true;
                    break;
                }
                skip_value = TAKES_A_VALUE.contains(arg);
            }
            runs
        };
        return !runs_something;
    }
    let runs_flag = |flags: &[&str]| args.iter().any(|arg| flags.contains(arg));
    match (name, args.first().copied()) {
        ("devbox", Some("shell")) => true,
        ("nix", Some("develop")) | ("nix", Some("shell")) => !runs_flag(&["-c", "--command"]),
        ("nix-shell", _) => !runs_flag(&["--run", "--command"]),
        _ => false,
    }
}

/// Issue #1602 (PR #1603 review): whether `command` names anything by a path
/// relative to the directory it starts in — its program (`./agent.sh`), a
/// script it hands a shell or launcher (`sh ./agent.sh`, `devbox run ./agent`),
/// or an option or variable value (`--settings=./x.json`, `CONF=../x`). Such a
/// command only resolves in a unit's worktree when the dispatcher was started
/// at the repository root, which is where the unit starts.
///
/// Deliberately broad: a word that merely looks like a relative path
/// (`--model provider/name`) only makes a dispatcher started below its
/// repository root hand its unit the fallback command instead of its own.
pub(crate) fn names_a_relative_path(command: &str) -> bool {
    command.split_whitespace().any(|word| {
        let value = word.split_once('=').map_or(word, |(_, value)| value);
        let path = value.trim_matches(['\'', '"']);
        (path.contains('/') || path.contains('\\'))
            && !path.contains("://")
            && !std::path::Path::new(path).is_absolute()
            // Rooted without a drive (`/opt/agent` on Windows) is not relative to
            // the directory it starts in either.
            && !path.starts_with(['/', '\\'])
            && !path.starts_with('~')
            && !path.starts_with('$')
    })
}

pub(crate) fn sanitize_name(name: &str) -> String {
    let slug_chars: String = name
        .replace("..", "_")
        .replace('\0', "")
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if slug_chars.is_empty() || slug_chars.chars().all(|c| c == '-') {
        "dispatch".to_string()
    } else {
        slug_chars.trim_matches('-').to_string()
    }
}

struct DispatchPaths {
    worktree_dir: PathBuf,
    branch: String,
}

/// Derive the sibling worktree dir + head branch for one dispatch.
///
/// Sibling layout (`../<repo>-dispatch-<slug>`) rather than nested inside the
/// caller's checkout: a nested tree would be walked by every `rg`, IDE index and
/// file watcher in the parent, and `git clean -xdff` would take it along with any
/// uncommitted agent work. This matches `/worktree-prd`'s `create.sh`.
///
/// `file_name()` is absent for a filesystem root (`/`) and for a path ending in
/// `..`; fall back to a fixed stem rather than panicking, since `working_dir`
/// comes from an agent record and a daemon must not die on a surprising cwd.
fn derive_dispatch_paths(working_dir: &Path, name: &str) -> DispatchPaths {
    let clean_name = sanitize_name(name);
    let slug = format!("dispatch-{clean_name}");
    let stem = working_dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".to_string());
    let worktree_dir = working_dir
        .parent()
        .unwrap_or(working_dir)
        .join(format!("{stem}-{slug}"));
    let branch = format!("agent/{slug}");
    DispatchPaths {
        worktree_dir,
        branch,
    }
}

/// The commit a dispatch cuts its worktree from, read once from the caller's
/// checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DispatchBase {
    /// The full sha `HEAD` resolved to. [`create_dispatch_worktree`] passes it
    /// to `git worktree add` as the start-point, so this IS the unit's base.
    sha: String,
    /// What the success line reports — `"main at c701932"`, or
    /// `"detached HEAD at c701932"` — naming the same commit as [`Self::sha`].
    description: String,
}

/// Read the commit a dispatch is about to cut its worktree from.
///
/// Issue #674: `dispatch` takes no base or branch option and cuts every unit
/// from the CALLER's `HEAD`, so the freshness of the caller's checkout is the
/// only thing deciding where a unit starts — and nothing in the dispatch output
/// named it. A stale or simply unexpected base (a feature branch the user
/// happened to be standing on) was therefore invisible at the one moment the
/// user is looking: three units cut from a `main` six commits behind
/// `origin/main` reported exactly the same success line as three cut from a
/// current one.
///
/// Issue #1643: `HEAD` is resolved to a full sha HERE, once, and that sha is
/// both what the clause reports and what the worktree is cut from (see
/// [`create_dispatch_worktree`]). Before, git resolved `HEAD` a second time
/// inside `git worktree add`, so a `HEAD` that moved in between left the reply
/// naming one commit and the unit starting from another. The branch NAME in the
/// description is read separately and is a label; the sha is the base.
///
/// Deliberately best-effort and `Option`: this is a reporting nicety, so a
/// probe that fails drops the clause rather than failing the dispatch, and the
/// worktree is then cut without a start-point, as it always was.
async fn resolve_dispatch_base(clone_dir: &Path) -> Option<DispatchBase> {
    let clone = clone_dir.to_string_lossy();
    let sha = run_git_capture(&["-C", &clone, "rev-parse", "--verify", "HEAD^{commit}"])
        .await
        .ok()?;
    let sha = sha.trim();
    // Abbreviated from the sha just read, never from a fresh `HEAD`, so the
    // short form cannot name a different commit than the full one.
    let short = run_git_capture(&["-C", &clone, "rev-parse", "--short", sha])
        .await
        .ok()?;
    let head = run_git_capture(&["-C", &clone, "rev-parse", "--abbrev-ref", "HEAD"])
        .await
        .ok()?;
    let (head, short) = (head.trim(), short.trim());
    if sha.is_empty() || short.is_empty() || head.is_empty() {
        return None;
    }
    // `rev-parse --abbrev-ref HEAD` answers the literal string `HEAD` when the
    // checkout is detached, which as a branch name would read as a lie.
    let description = if head == "HEAD" {
        format!("detached HEAD at {short}")
    } else {
        format!("{head} at {short}")
    };
    Some(DispatchBase {
        sha: sha.to_string(),
        description,
    })
}

/// Create a dispatch's worktree from `base` — the commit the success line will
/// report — rather than from whatever `HEAD` is by the time `git worktree add`
/// runs (issue #1643). With no base (the probe failed) git resolves `HEAD`
/// itself, which is what every dispatch did before.
async fn create_dispatch_worktree(
    clone_dir: &Path,
    paths: &DispatchPaths,
    name: &str,
    base: Option<&DispatchBase>,
    launch: Option<&crate::work_journal::WorkId>,
) -> Result<WorktreeCreation, String> {
    create_worktree_from(
        clone_dir,
        &paths.worktree_dir,
        &paths.branch,
        Creator::dispatch(name).for_launch(launch),
        base.map(|b| b.sha.as_str()),
    )
    .await
}

/// `path` as a reply shows it ([`crate::platform::paths::shown`]): a `--dir`
/// target is kept as `\\?\C:\…` on Windows, which nobody types.
fn shown(path: &Path) -> String {
    crate::platform::paths::shown(&path.to_string_lossy())
}

/// PRD #468: a `dispatch --dir <path>` target as an absolute, symlink-free
/// path, refused unless it names an existing directory. The CLI calls it
/// against its own working directory before sending; the daemon calls it again
/// on the path it receives, which the CLI made absolute. A folder of a drive
/// connected to a share keeps its drive letter
/// ([`crate::platform::paths::under_its_drive_letter`]): the unit is started in
/// it by this spelling.
pub fn resolve_existing_dir(path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("--dir needs a path; use `--dir .` for the directory you are in".to_string());
    }
    let dir = std::fs::canonicalize(path).map_err(|e| format!("--dir {}: {e}", shown(path)))?;
    if !dir.is_dir() {
        return Err(format!("--dir {}: not a directory", shown(path)));
    }
    Ok(crate::platform::paths::under_its_drive_letter(path, &dir).unwrap_or(dir))
}

/// PRD #468: a checked `--dir` target.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExistingDir {
    /// The target with every symlink resolved: what the interlock and the
    /// config read compare against and read from.
    canonical: PathBuf,
    /// Where the unit is rooted: the spelling of a worktree the deck records
    /// for removal that names the same directory, else as
    /// [`resolve_existing_dir`] spells it. The registry of worktrees is keyed
    /// by spelling, so only a unit rooted at the recorded one finds the entry
    /// when it closes (Qodo on PR #2424; a symlinked parent such as macOS
    /// `/var`).
    spawn_at: PathBuf,
}

/// PRD #468: check the `--dir` value the daemon received and choose where the
/// unit is rooted ([`ExistingDir`]). Blocking: it canonicalizes paths.
fn place_in_existing_dir(dir: &str, recorded: &[PathBuf]) -> Result<ExistingDir, String> {
    if !Path::new(dir).is_absolute() {
        return Err(format!("--dir {dir}: the daemon needs an absolute path"));
    }
    let resolved = resolve_existing_dir(Path::new(dir))?;
    let canonical = std::fs::canonicalize(&resolved)
        .map_err(|e| format!("--dir {}: {e}", shown(Path::new(dir))))?;
    let spawn_at = recorded
        .iter()
        .find(|worktree| std::fs::canonicalize(worktree).is_ok_and(|c| c == canonical))
        .cloned()
        .unwrap_or(resolved);
    Ok(ExistingDir {
        canonical,
        spawn_at,
    })
}

/// The most coordination files the interlock's refusal names; the rest are
/// counted.
const MAX_NAMED_COORDINATION_FILES: usize = 5;

/// PRD #468: the interlock's verdict on a `--dir` target — `Some(reason)` when
/// the dispatch must be refused because other live agents already work there.
///
/// Two units in one directory share its coordination files (the workers'
/// `work-done-<role>.md`, its `.dot-agent-deck/` sweep) and an orchestration's
/// identity, which is keyed by directory (#156), so a second one is refused
/// rather than allowed to overwrite the first one's. "Live"
/// comes from the daemon's own records, not from the files: a finished
/// orchestration leaves its files behind, and refusing on those would refuse
/// exactly the continuation `--dir` exists for.
///
/// The caller does not count against its own directory when it is a single
/// agent, since `--dir .` from a single agent is the in-place continuation the
/// PRD describes. A caller that is a role of an orchestration rooted there
/// does count: its orchestration's coordination files are the ones a second
/// unit would overwrite.
///
/// `canonical` resolves a recorded directory the way [`resolve_existing_dir`]
/// resolved `dir`, so a record spelled through a symlink still matches.
fn occupied_dir_refusal(
    records: &[crate::agent_pty::AgentRecord],
    dir: &Path,
    caller_agent_id: Option<&str>,
    canonical: impl Fn(&Path) -> PathBuf,
) -> Option<String> {
    use crate::agent_pty::TabMembership;
    let occupants: Vec<&crate::agent_pty::AgentRecord> = records
        .iter()
        .filter(|r| {
            let caller_as_single = caller_agent_id == Some(r.id.as_str())
                && !matches!(r.tab_membership, Some(TabMembership::Orchestration { .. }));
            !caller_as_single
        })
        .filter(|r| {
            crate::worktree::worktree_of_record(r).is_some_and(|rooted| canonical(&rooted) == dir)
        })
        .collect();
    if occupants.is_empty() {
        return None;
    }
    let mut names: Vec<String> = occupants
        .iter()
        .map(|r| {
            let label = r
                .display_name
                .clone()
                .or_else(|| r.pane_id_env.clone())
                .unwrap_or_else(|| r.id.clone());
            crate::config_validation::escape_field_for_log(
                &label,
                crate::config_validation::MAX_QUOTED_VALUE_CHARS,
            )
        })
        .collect();
    names.sort();
    names.dedup();
    let files = coordination_files_in(dir);
    let files_clause = if files.is_empty() {
        String::new()
    } else {
        format!(", and it holds {}", files.join(", "))
    };
    Some(format!(
        "{dir} already holds a live agent's coordination files: {count} other live agent(s) \
         work there ({names}){files_clause}. Two units in one directory overwrite each other's \
         coordination files, so this dispatch was refused and nothing was started. Wait for \
         them to finish and close them, or dispatch without --dir to start in a new worktree.",
        dir = shown(dir),
        count = occupants.len(),
        names = names.join(", "),
    ))
}

/// The coordination files `dir/.dot-agent-deck/` holds, for the interlock's
/// refusal: the orchestrator context files (`orchestrator-context-<hex>.md`,
/// and the fixed name an older deck wrote) and each `work-done-<role>.md`,
/// sorted, at most [`MAX_NAMED_COORDINATION_FILES`] named.
fn coordination_files_in(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir.join(".dot-agent-deck")) else {
        return Vec::new();
    };
    let mut found: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| {
            name.ends_with(".md")
                && (name == crate::orchestrator_context::CONTEXT_FILE_NAME
                    || name.starts_with(crate::orchestrator_context::CONTEXT_FILE_PREFIX)
                    || name.starts_with("work-done-"))
        })
        .collect();
    found.sort();
    let total = found.len();
    let mut named: Vec<String> = found
        .into_iter()
        .take(MAX_NAMED_COORDINATION_FILES)
        .map(|name| {
            format!(
                ".dot-agent-deck/{}",
                crate::config_validation::escape_field_for_log(
                    &name,
                    crate::config_validation::MAX_QUOTED_VALUE_CHARS,
                )
            )
        })
        .collect();
    if total > MAX_NAMED_COORDINATION_FILES {
        named.push(format!("{} more", total - MAX_NAMED_COORDINATION_FILES));
    }
    named
}

/// PRD #468: the branch checked out in a `--dir` target, for the reply and the
/// unit's record. `None` when it is not a git checkout, is detached, or git
/// could not answer — a label, so a failed probe only drops it.
async fn checked_out_branch(dir: &Path) -> Option<String> {
    let dir = dir.to_string_lossy();
    let head = run_git_capture(&["-C", &dir, "rev-parse", "--abbrev-ref", "HEAD"])
        .await
        .ok()?;
    let head = head.trim();
    (!head.is_empty() && head != "HEAD").then(|| head.to_string())
}

/// Whether `dir` is the top of its git working tree — where a unit cut from it
/// starts. A probe that fails answers `false`, which only withholds the
/// dispatcher's relative command from the unit.
async fn starts_at_repository_root(dir: &Path) -> bool {
    let dir = dir.to_string_lossy();
    run_git_capture(&["-C", &dir, "rev-parse", "--show-prefix"])
        .await
        .is_ok_and(|prefix| prefix.trim().is_empty())
}

pub struct DispatchResult {
    pub worktree_dir: PathBuf,
    pub success: bool,
    pub message: String,
    /// PRD #1666 part 3, round 5: the unit the dispatch started, when it
    /// started one and a caller was recorded.
    pub unit_id: Option<String>,
}

pub struct DispatchContext {
    pub working_dir: PathBuf,
    pub registry: Arc<AgentPtyRegistry>,
    pub event_tx: tokio::sync::broadcast::Sender<BroadcastMsg>,
    /// The daemon-wide worktree registry the tab-close handler reads. Uses the
    /// [`WorktreeRegistry`] alias rather than spelling the map out, so the entry
    /// type cannot drift away from the registry it has to interoperate with.
    pub worktrees: WorktreeRegistry,
    /// The deck's configured `default_command`, resolved by the caller. Used ONLY when the dispatch
    /// starts a single agent — an orchestration's role commands win. Passed in
    /// rather than read here so [`handle_dispatch`] does not depend on global
    /// config. See [`resolve_single_agent_command`].
    pub default_command: Option<String>,
    /// The daemon's [`AppState`](crate::state::AppState), so a dispatched
    /// ORCHESTRATION's role panes are registered in the maps `handle_delegate`
    /// routes on. Without it the dispatch produces an orchestrator that has been
    /// handed a delegation protocol it cannot use — see
    /// [`crate::state::AppState::register_orchestration_role`]. `None` in unit
    /// tests, which assert on the worktree/spawn result rather than on routing.
    pub state: Option<crate::state::SharedState>,
    /// PRD #220 M2.0: the pane that asked for this dispatch, retained so the
    /// unit it starts can report back when it finishes.
    ///
    /// Carried in the context rather than resolved here because the daemon reads
    /// the caller's agent id and cwd from ONE `AgentRecord` (issue #617 finding
    /// 3) — re-reading the identity down here could straddle a hand-over and
    /// pair one agent's cwd with another's identity. `None` in unit tests, and
    /// for any future producer with no live caller to report to, in which case
    /// the dispatch simply keeps its pre-Phase-2 fire-and-forget behaviour.
    pub caller: Option<crate::dispatch_return::DispatchCaller>,
    /// PRD #1889: the dispatcher's work (its pane's `DOT_AGENT_DECK_WORK_ID`),
    /// read from the caller's attested facts: the parent of the work this
    /// dispatch opens. `None` when the caller has none (or in unit tests).
    pub caller_work: Option<crate::work_journal::WorkId>,
}

/// Translate the wire choice into the spawn-side override.
///
/// `None` on the wire means "whatever the dispatched worktree's config implies",
/// which is [`SpawnShapeOverride`]-absent — i.e. exactly the pre-selector
/// behaviour, so an older CLI keeps working against a newer daemon.
fn shape_override_of(shape: Option<&crate::event::DispatchShape>) -> Option<SpawnShapeOverride> {
    match shape {
        None => None,
        Some(crate::event::DispatchShape::SingleAgent) => Some(SpawnShapeOverride::SingleAgent),
        Some(crate::event::DispatchShape::Orchestration { name }) => {
            Some(SpawnShapeOverride::Orchestration(name.clone()))
        }
    }
}

/// PRD #220 Phase 2 review (finding A2): how long a unit name may be before the
/// generated report filename stops using it.
///
/// Not a security bound — [`sanitize_name`] already guarantees the slug is a
/// single safe path segment — but a filesystem one: Linux and macOS both cap a
/// single name at 255 bytes, and `sanitize_name` keeps non-ASCII
/// alphanumerics, which cost up to four bytes each. 48 characters therefore
/// cannot push the whole name past the limit even in the worst case, while
/// leaving every realistic slug intact and readable in the prompt.
const MAX_REPORT_FILENAME_SLUG_CHARS: usize = 48;

/// PRD #220 Phase 2 review (finding A2): the concrete, daemon-chosen path a
/// dispatched `--single` unit is told to write its completion report to.
///
/// **The class of defect this removes is "the model invents a path".** The prompt
/// used to carry a literal `<slug>` placeholder and instruct the unit to
/// substitute its own — and then to DELETE exactly that path afterwards. Nothing
/// derived or validated what it chose, so a slug carrying separators or a
/// parent-directory component resolved outside `.dot-agent-deck/`, on a write and
/// on a delete. [`sanitize_name`] did not protect it: that function is only ever
/// applied to the worktree/branch path. Validating model output would have been
/// the other fix and is the worse one — the unit has no slug to invent now, so
/// there is nothing left to validate.
///
/// This is a modest win rather than a boundary, and the honest reason is that the
/// unit already holds file tools: a MALICIOUS unit ignores filename guidance
/// entirely and writes where it likes. What it stops is an honest model's
/// malformed slug causing an unintended write or delete, which is a real failure
/// mode and costs nothing to remove.
///
/// `nonce` makes the name unique per dispatch. It is not about collisions between
/// units — each gets its own fresh worktree — but about a repository that happens
/// to have a file of this shape COMMITTED at that path: the prompt tells the unit
/// to delete the file when it is done, and a deterministic name would aim that
/// delete at a tracked file.
pub(crate) fn dispatch_report_path(name: &str, nonce: &str) -> String {
    let slug: String = sanitize_name(name)
        .chars()
        .take(MAX_REPORT_FILENAME_SLUG_CHARS)
        .collect();
    format!(".dot-agent-deck/dispatch-report-{slug}-{nonce}.md")
}

/// A per-dispatch nonce for [`dispatch_report_path`]. Process id plus a
/// monotonic counter, the same shape this repo already uses for its temp-file
/// names (`agent_hook_config`, `config`), which is enough for a name that only
/// has to be unlike whatever the cloned repo has committed.
pub(crate) fn next_report_nonce() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}{:04x}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed) & 0xffff
    )
}

/// PRD #220 M2.3: what a dispatched unit is actually prompted with.
///
/// An ORCHESTRATION dispatch passes the task through UNCHANGED. `spawn` composes
/// the orchestrator context around it — roles, delegation protocol, and the
/// `work-done --done` call that ends the run — so a completion instruction added
/// here would be a second, differently-worded copy of one the unit already has,
/// and the two would disagree the moment either is edited.
///
/// A SINGLE dispatch composes nothing: the task IS the whole prompt, so before
/// this the unit was never told that anyone was waiting on it. The PRD records
/// the consequence as "`--single` emits no completion signal at all" — half the
/// dispatch shapes had nothing for the return edge to resolve, however well the
/// daemon side worked. The instruction is appended rather than prepended so the
/// caller's own task stays the first thing the agent reads.
///
/// `report_path` is generated by the daemon ([`dispatch_report_path`]) and
/// interpolated as a literal, so the unit has no filename to invent — see that
/// function for the class of defect that removes.
///
/// The prompt reaches the unit as its first inbox message
/// ([`crate::spawn::post_seed`], PRD #1666), not as pane input, so the
/// bracketed-paste refusal that could once drop it whole (PRD #220 Phase 2
/// review, finding A6) no longer applies to it.
///
/// `main_worktree` is `Some` only when the unit's own directory is a LINKED
/// worktree (issue #550) — which for a dispatch it always is, since `dispatch`
/// cuts one per unit. It is interpolated as a literal for exactly the reason
/// `report_path` is: an agent's file-writing tool does not go through a shell,
/// so naming an environment variable here would have the unit create a
/// directory called `$THE_VARIABLE`. `None` (an unresolvable repository) omits
/// the paragraph rather than guessing a path — a unit told the wrong durable
/// location writes there and nobody notices.
pub(crate) fn dispatch_prompt(
    task: &str,
    target: &crate::spawn::SpawnTarget,
    report_path: &str,
    main_worktree: Option<&std::path::Path>,
) -> String {
    if matches!(target, crate::spawn::SpawnTarget::Orchestration { .. }) {
        return task.to_string();
    }
    let bin = crate::platform::paths::binary_name();
    let mut prompt = String::new();
    let task = task.trim();
    if !task.is_empty() {
        prompt.push_str(task);
        prompt.push_str("\n\n");
    }
    // The `--task` allowlist warning is the same one the orchestrator context
    // carries, for the same reason: everything after `--task` is rewritten by the
    // unit's own shell before the CLI sees it, and a summary that loses half its
    // words still reports success. `--task-file` is read from disk verbatim.
    // `dispatch/return/006`: the completion step is stated as the task's own
    // last step, right after it, so an agent that answers the task in its
    // conversation has been told that this answer is not where it ends.
    prompt.push_str(&format!(
        "This task ends with your report, and is not done until you have sent it: as your \
         last step, write your report to `{report_path}` and run \
         `{bin} work-done --done --task-file '{report_path}'`, as described below. An answer \
         you only write in this conversation reaches no one: the agent that dispatched you \
         does not read this pane.\n\n"
    ));
    // Issue #2896: a question written as plain text ends the turn like
    // finished work, so the deck can tell the dispatcher about it only if the
    // unit says so.
    prompt.push_str(&format!(
        "If you stop to ask the user something in this pane, first run \
         `{bin} waiting '<your question>'`, so the deck \
         can tell the agent that dispatched you that you are waiting for the user. The user \
         answers you here.\n\n"
    ));
    prompt.push_str(&format!(
        "When this work is finished — or if you are blocked and cannot finish it — report \
         back to the agent that asked for it by running:\n\n\
         ```bash\n\
         {bin} work-done --done --task-file '{report_path}'\n\
         ```\n\n\
         Write that exact file with your file-writing tool — the path is already chosen for \
         you, so do not substitute one of your own — and delete exactly that path once the \
         command has exited successfully. Use \
         `{bin} work-done --done --task \"One plain line.\"` only when the summary really is \
         one plain line of text with no backticks, no `$`, no `\"`, no `\\` and no `!` — \
         anything else is rewritten by your own shell before the CLI sees it, and the \
         signal still reports success with the words missing.\n\n\
         That report is delivered straight into the conversation that dispatched you, so \
         write it for someone who cannot see this pane: what you did, what the outcome was, \
         and anything they have to act on. Run it once, when you are done.\n\n\
         If that report later turns out to be wrong or stale — a test run finished after you \
         sent it, the outcome changed, or the user changed or dropped the work in this pane \
         after your report — run the same command again with a corrected report in a fresh \
         file. It is delivered as an update to your report: the first report still \
         stands and is not replaced, so say what changed. Running the command again with the \
         same report sends nothing new. A unit may send up to {max_updates} updates, and from \
         update {first_flagged} on each one tells whoever dispatched you that you have sent \
         more updates than usual and may be looping, so send one only when the outcome really \
         changed.",
        max_updates = crate::report_recovery::MAX_REPORT_UPDATES,
        first_flagged = crate::report_recovery::USUAL_REPORT_UPDATES + 1
    ));
    // Issue #550: the report above travels back over the wire and is deleted, so
    // it needs nowhere durable. Anything BIGGER than that does — the return edge
    // carries bounded text, not an artifact — and this directory is a worktree
    // that goes away. Stated only when we actually resolved the main checkout.
    if let Some(main_worktree) = main_worktree {
        prompt.push_str(&format!(
            "\n\nYou are working in a linked git worktree, which is removed once this work \
             lands — anything you leave in it goes with it, including the report file above \
             (that one is fine: its contents travel back to the caller, which is why you \
             delete it). If you need to leave behind something the report itself cannot \
             carry — a large artifact, a generated file someone will open later — write it \
             under the main checkout instead: {}",
            shown(main_worktree)
        ));
    }
    prompt
}

/// How the daemon's reply to a dispatch that STARTED something opens — the
/// message posted to the caller's inbox once the spawn returns. Every refusal
/// or failure [`handle_dispatch`] reports opens `dispatch:` with anything else.
///
/// Issue #530: a constant because callers are taught to branch on it. The CLI's
/// exit status is the provenance gate's acknowledgement, written before this
/// handler runs, so this message is the first thing that says whether a unit
/// exists at all — and `dispatch --help` and the dispatcher seed both quote it.
/// Tests pin both quotes against this value, so rewording the reply cannot leave
/// them teaching an opening nothing sends.
///
/// It says a unit was spawned, not that its task was taken: the task is posted
/// to the unit's inbox before this message (a refused post is only logged, see
/// [`crate::spawn::post_seed`]), and nothing confirms the agent read it.
pub const SPAWNED_OPENING: &str = "dispatch: spawned isolated";

/// The name of a dispatch as the deck writes it down: one that looks like a
/// credential is not, nor is one that a deck in a cluster refuses.
pub(crate) fn name_to_write(on_a_cluster: bool, name: &str) -> String {
    #[cfg(unix)]
    if on_a_cluster && !crate::substrate::dispatch::is_a_name(name) {
        return "(a refused name)".to_string();
    }
    #[cfg(not(unix))]
    let _ = on_a_cluster;
    crate::substrate::repository::guarded(name)
}

/// What came of the dispatch of `name`, as the deck keeps it: a name it does
/// not write down ([`name_to_write`]) is not in it either.
pub(crate) fn result_to_keep(name: &str, written: &str, message: &str) -> String {
    if written == name {
        return message.to_string();
    }
    message
        .replace(name, written)
        .replace(&sanitize_name(name), written)
}

/// Start the unit `signal` asks for: from a repository on a deck in a cluster
/// ([`crate::substrate::dispatch`]), else in a folder of this machine
/// ([`handle_dispatch_at`]).
pub async fn handle_signal(
    ctx: &DispatchContext,
    signal: &crate::event::DispatchSignal,
) -> DispatchResult {
    let task = signal.task.as_deref().unwrap_or_default();
    let launch = LaunchChoice {
        command: signal.command.as_deref(),
        agent: signal.agent.as_deref(),
    };
    let (name, shape) = (signal.name.as_str(), signal.shape.as_ref());
    #[cfg(unix)]
    {
        use crate::substrate::dispatch as cluster;
        let from = cluster::Place {
            dir: signal.dir.as_deref(),
            repository: signal.repository.as_ref(),
            size: signal.size.as_ref(),
        };
        if ctx.registry.deck_kind().is_cluster() {
            return cluster::start(ctx, name, task, shape, launch, from).await;
        }
    }
    if signal.repository.is_some() || signal.size.is_some() {
        let why = crate::substrate::repository::ONLY_ON_A_CLUSTER_DECK;
        return DispatchResult {
            worktree_dir: PathBuf::new(),
            success: false,
            message: format!("dispatch: {why}"),
            unit_id: None,
        };
    }
    handle_dispatch_at(ctx, name, task, shape, launch, signal.dir.as_deref()).await
}

/// [`handle_dispatch_at`] with no `--dir`: the unit gets a new worktree.
pub async fn handle_dispatch(
    ctx: &DispatchContext,
    name: &str,
    task: &str,
    shape: Option<&crate::event::DispatchShape>,
    launch: LaunchChoice<'_>,
) -> DispatchResult {
    handle_dispatch_at(ctx, name, task, shape, launch, None).await
}

/// Start a dispatched unit.
///
/// `dir` is PRD #468's `dispatch --dir`, the absolute path the CLI resolved.
/// `None` cuts a new worktree from the caller's `HEAD` and records it for
/// removal when the unit closes, as every dispatch did before. `Some` starts
/// the unit in that existing directory: it creates no worktree, records
/// nothing for removal (so no close removes it on this dispatch's account),
/// reads the orchestration config from that directory, and is refused when
/// other live agents already work there ([`occupied_dir_refusal`]).
pub async fn handle_dispatch_at(
    ctx: &DispatchContext,
    name: &str,
    task: &str,
    shape: Option<&crate::event::DispatchShape>,
    launch: LaunchChoice<'_>,
    dir: Option<&str>,
) -> DispatchResult {
    let paths = derive_dispatch_paths(&ctx.working_dir, name);
    let clone_dir = ctx.working_dir.clone();
    // PRD #468: the existing directory a `--dir` dispatch starts in, checked
    // before anything else so a bad path costs nothing. The CLI sends it
    // absolute; a relative one would resolve against the DAEMON's directory,
    // so it is refused rather than guessed at.
    // The filesystem checks run off the runtime (Qodo on PR #2424): a slow
    // or network-mounted path must not hold a runtime worker.
    let existing = match dir {
        None => None,
        Some(dir) => {
            let raw = dir.to_string();
            let recorded: Vec<PathBuf> = ctx
                .worktrees
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .keys()
                .cloned()
                .collect();
            let placed =
                tokio::task::spawn_blocking(move || place_in_existing_dir(&raw, &recorded))
                    .await
                    .unwrap_or_else(|e| Err(format!("--dir {dir}: the check could not run ({e})")));
            match placed {
                Ok(placed) => Some(placed),
                Err(e) => {
                    return DispatchResult {
                        worktree_dir: PathBuf::from(dir),
                        success: false,
                        message: format!("dispatch: {e}"),
                        unit_id: None,
                    };
                }
            }
        }
    };
    let existing_dir = existing.as_ref().map(|placed| placed.canonical.clone());
    // Where the unit runs, and whose config it is resolved from: the new
    // worktree and the caller's checkout by default, the target directory
    // itself with `--dir`. Decided for `--dir` on 2026-11-20 (PRD #468 M2):
    // the target is a live directory whose config the unit will actually run
    // with, uncommitted edits included, so it is the one that applies.
    let unit_dir = existing
        .as_ref()
        .map(|placed| placed.spawn_at.clone())
        .unwrap_or_else(|| paths.worktree_dir.clone());
    let config_dir = existing_dir.clone().unwrap_or_else(|| clone_dir.clone());
    let refuse = |message: String| DispatchResult {
        worktree_dir: unit_dir.clone(),
        success: false,
        message: format!("dispatch: {message}"),
        unit_id: None,
    };

    // Issue #2172: a chosen command or agent, validated before any git work so
    // a mistake leaves nothing behind, and the shape it implies
    // ([`shape_for_chosen_launch`]).
    let chosen = match resolve_chosen_launch(launch) {
        Ok(chosen) => chosen,
        Err(e) => return refuse(e),
    };
    let shape = match shape_for_chosen_launch(chosen.is_some(), shape) {
        Ok(shape) => shape,
        Err(e) => return refuse(e),
    };
    let shape = shape.as_ref();

    // PRD #468 M3: the interlock. A `--dir` target where other live agents
    // already work is refused before anything is read or started there. The
    // directory is held in the registry first, until this function returns,
    // by which time the unit's agents are in the registry the next check
    // reads: so two `--dir` dispatches into one directory cannot both pass,
    // and a worktree cleanup counts the directory as in use meanwhile instead
    // of removing it under the starting unit (Qodo on PR #2424). It is held in
    // the unit's own spelling and in its canonical form, so a dispatch or a
    // removal that names it another way finds it held.
    let _hold = match &existing_dir {
        None => None,
        Some(dir) => {
            let hold = match ctx.registry.hold_dir_for_dispatch(&unit_dir, dir) {
                Ok(hold) => hold,
                Err(crate::agent_pty::DispatchDirRefusal::AlreadyHeld) => {
                    return refuse(format!(
                        "another dispatch is starting a unit in {} right now, so this one was \
                         refused and nothing was started for it. Wait for that dispatch's reply.",
                        shown(dir)
                    ));
                }
                Err(crate::agent_pty::DispatchDirRefusal::BeingRemoved(held)) => {
                    return refuse(format!(
                        "{} is being removed (the deck is cleaning up {}), so nothing was \
                         started there",
                        shown(dir),
                        shown(&held)
                    ));
                }
            };
            let records = ctx.registry.agent_records_for_worktree_cleanup();
            // Read after the hold and resolved below: a removal whose
            // directory had no canonical form when it was taken is held only as
            // that removal spelled it (Qodo on PR #2424).
            let removing = ctx.registry.removal_holds();
            let caller = ctx.caller.as_ref().map(|c| c.agent_id.clone());
            let target = dir.clone();
            let refusal = tokio::task::spawn_blocking(move || {
                if let Some(held) = removing.iter().find(|held| {
                    std::fs::canonicalize(held).is_ok_and(|held| target.starts_with(held))
                }) {
                    return Some(format!(
                        "{} is being removed (the deck is cleaning up {}), so nothing was \
                         started there",
                        shown(&target),
                        shown(held)
                    ));
                }
                // A removal that finished before the hold was taken has
                // already deleted the directory; none can start now.
                if !target.is_dir() {
                    return Some(format!(
                        "--dir {}: the directory no longer exists, so nothing was started",
                        shown(&target)
                    ));
                }
                occupied_dir_refusal(&records, &target, caller.as_deref(), |p| {
                    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
                })
            })
            .await
            .unwrap_or_else(|e| {
                Some(format!(
                    "the check for live agents in {} could not run ({e}), so nothing was started",
                    shown(dir)
                ))
            });
            if let Some(refusal) = refusal {
                return refuse(refusal);
            }
            Some(hold)
        }
    };

    // Resolve the shape from the CALLER's repo config, BEFORE any git work.
    //
    // Caller-side because that is the config the user chose from: the worktree is a
    // HEAD checkout (uncommitted config invisible) and `load_project_config`
    // normalises an unnamed orchestration to its directory basename, so the same
    // entry is `myrepo` here and `myrepo-dispatch-<slug>` there.
    //
    // Before the worktree because a rejected shape must not leave debris: validating
    // inside `spawn` meant a typo'd `--orchestration` created a worktree and branch,
    // rolled them back, and reported "failed to spawn agent" for what is a plain
    // validation error.
    // Issue #1602: a single unit runs the way the pane that dispatched it runs.
    // Read by the agent id the daemon captured for this caller, so a pane that
    // changed hands since then contributes nothing rather than its successor's
    // command.
    //
    // Issue #2172: not consulted when the dispatch chose its own launch, which
    // outranks it (`resolve_single_unit_launch`).
    let mut dispatcher_launch = ctx
        .caller
        .as_ref()
        .filter(|_| chosen.is_none())
        .and_then(|caller| ctx.registry.configured_launch_of(&caller.agent_id));
    // A unit starts at its worktree's root. A dispatcher started below its
    // repository's root with `./agent.sh` would hand its unit a path that names
    // nothing there, so such a command is not passed on. A `--dir` unit starts
    // in its target, so the path names the same thing only when that is the
    // dispatcher's own directory.
    if dispatcher_launch
        .as_ref()
        .is_some_and(|d| names_a_relative_path(&d.command))
        && !match &existing_dir {
            None => starts_at_repository_root(&clone_dir).await,
            Some(dir) => tokio::fs::canonicalize(&clone_dir)
                .await
                .is_ok_and(|caller| &caller == dir),
        }
    {
        tracing::debug!(
            "dispatch: the caller's command names a relative path and the caller is below the \
             repository root, so the single unit falls back to the default command"
        );
        dispatcher_launch = None;
    }
    let single_launch = resolve_single_unit_launch(
        chosen.as_ref(),
        dispatcher_launch.as_ref(),
        ctx.default_command.as_deref(),
    );
    let single_command = single_launch.command.clone();
    let caller_config = crate::spawn::load_config_for_dir(&config_dir);
    // Issue #704: when the caller named no orchestration and the config left the
    // choice to file order, the reply says which one was opened and what else was
    // there. This message is written straight into the caller's pane and repeated
    // to the user verbatim, so it is the one surface where an implicit choice can
    // still be corrected before the work starts. Computed only for the shapes that
    // actually consult the default — an explicit `--single` or
    // `--orchestration <name>` chose for itself and needs no note.
    let default_note = match shape {
        None | Some(crate::event::DispatchShape::Orchestration { name: None }) => caller_config
            .as_ref()
            .and_then(|c| crate::project_config::default_orchestration(c, &config_dir))
            .and_then(|chosen| chosen.diagnostic()),
        _ => None,
    };
    let resolved_target = match crate::spawn::decide_target_with_override(
        caller_config.as_ref(),
        &config_dir,
        Some(single_command.as_str()),
        shape_override_of(shape).as_ref(),
    ) {
        // The resolver above already settled the agent a single unit runs; an
        // orchestration's roles carry their own.
        Ok(crate::spawn::SpawnTarget::SingleAgent { command, .. }) => {
            crate::spawn::SpawnTarget::SingleAgent {
                command,
                inherited: single_launch.inherited.clone(),
            }
        }
        Ok(t) => t,
        Err(e) => return refuse(e.to_string()),
    };

    // PRD #1885: a dispatched orchestration runs, unattended, only when its text
    // — read from the caller's checkout above, and carried to the spawn as
    // `resolved_target` — is the approved text. Checked before the worktree
    // exists, so a refusal creates nothing and its devbox warm-up never runs;
    // the caller's `dispatch` fails with the reason and the approving command.
    // Issue #2348: the calling agent is told when the user answers the
    // in-deck request this refusal raises.
    if let crate::spawn::SpawnTarget::Orchestration { config, .. } = &resolved_target
        && let Some(refusal) = crate::spawn::approval_refusal(
            &config_dir,
            config,
            "dispatch",
            ctx.caller.as_ref().map(|caller| {
                crate::trust_requests::RefusedCaller::new(
                    &caller.pane_id,
                    &caller.agent_id,
                    "dispatch",
                )
            }),
        )
        .await
    {
        return refuse(refusal);
    }

    // PRD #468: a `--dir` dispatch creates and records nothing; it only reads
    // which branch its target has checked out, for the reply and the record.
    //
    // PR #2431 round 2: the dispatch's work id is minted before its worktree
    // exists so the worktree's ownership marker names this launch. That is
    // what lets an interrupted-work reclaim tell this dispatch's tree from
    // one a later run created at the same path. Writes nothing until the
    // launch is held below. A `--dir` dispatch mints too, and writes no
    // marker, so a reclaim of its work never confirms it owns the directory.
    let minted = ctx.registry.work().mint_launch();
    let (base, branch) = match &existing_dir {
        Some(dir) => (None, checked_out_branch(dir).await),
        None => {
            match create_and_record_worktree(ctx, &paths, &clone_dir, name, minted.as_ref()).await {
                Ok(base) => (base, Some(paths.branch.clone())),
                Err(refused) => return refused,
            }
        }
    };
    let branch_label = branch.clone().unwrap_or_default();
    let resolved_target = if matches!(
        resolved_target,
        crate::spawn::SpawnTarget::Orchestration { .. }
    ) {
        let dir = unit_dir.clone();
        let unit_config = tokio::task::spawn_blocking(move || {
            crate::project_config::load_project_config(&dir)
                .ok()
                .flatten()
        })
        .await
        .ok()
        .flatten();
        let bound = bind_orchestration_name_to_unit(
            resolved_target,
            &config_dir,
            caller_config.as_ref(),
            &unit_dir,
            unit_config.as_ref(),
        );
        // Review (PR #2778, Qodo "Dispatched teams open without workers"):
        // the unit's own config is the one the daemon reads for the life of
        // the unit, so a launch from a caller's config that disagrees with it
        // is refused here, before anything starts, rather than started from
        // one file and routed from the other.
        if let Some(why) =
            unit_config_disagreement(&bound, &config_dir, &unit_dir, unit_config.as_ref())
        {
            if existing_dir.is_some() {
                return refuse(format!(
                    "{why} (no worktree or branch was created, and {} was not removed)",
                    shown(&unit_dir)
                ));
            }
            let outcome = rollback_dispatched_worktree(
                &ctx.registry,
                &ctx.worktrees,
                &paths.worktree_dir,
                &clone_dir,
                &paths.branch,
            )
            .await;
            let cleanup_note = rollback_note(&outcome, &paths.worktree_dir, &paths.branch);
            return DispatchResult {
                worktree_dir: paths.worktree_dir,
                success: false,
                message: format!("dispatch: {why}{cleanup_note}"),
                unit_id: None,
            };
        }
        bound
    } else {
        resolved_target
    };

    let prompt = dispatch_prompt(
        task,
        &resolved_target,
        &dispatch_report_path(name, &next_report_nonce()),
        crate::worktree_owner::main_worktree_if_linked(&unit_dir).as_deref(),
    );

    // PRD #1889: the dispatch's work, a child of the dispatcher's. Its
    // `opened` is held until the unit is registered, so it names the unit.
    let work_id = minted.and_then(|work| {
        ctx.registry.work().dispatch_held(
            work,
            ctx.caller_work.as_ref(),
            ctx.caller.as_ref().map(|caller| caller.agent_id.as_str()),
            Some(name),
            &branch_label,
            &unit_dir,
        )
    });
    // PRD #1790: the task as the dispatcher gave it, saved beside the
    // worktree under the unit's work id, so a restore can hand it back.
    crate::dispatch_task::save_or_warn(&unit_dir, work_id.as_ref(), task).await;
    let req = SpawnRequest {
        repository: None,
        work_id: work_id.clone(),
        task_name: format!("dispatch-{name}"),
        working_dir: unit_dir.to_string_lossy().into_owned(),
        // A real agent command, never `None` — see `resolve_single_unit_launch`.
        // Ignored when the dispatch starts an orchestration (role commands win).
        command: Some(single_command),
        prompt,
        resolved_target: Some(resolved_target),
        // PRD #222 parity, dispatch-only for now — see the field's docs.
        //
        // `Unattended` (issue #703): nobody has been asked to WATCH the pane this
        // opens, so a coordinator that takes its template's "STOP and wait for
        // approval" step literally parks its whole team for the life of the run,
        // silently. PRD #220 Phase 2 added a return edge, which does not change
        // this: it fires exactly once, at terminal completion, so it puts nobody
        // in front of the pane mid-run and a coordinator waiting for an approval
        // never reaches the completion that would report it.
        compose_orchestrator_context: Some(crate::orchestrator_context::Attendance::Unattended),
        seed_reason: Some(crate::dispatch_return::dispatch_reason(name)),
    };

    let notifier = StderrNotifier;

    // PRD #1589 D5: a dispatch with a caller is a unit the `close` verb can
    // later be authorized against, so it is recorded — inside the spawn, before
    // its task is delivered (see `spawn_dispatched_unit`). A dispatch with no
    // caller (an internal caller with nobody to report to) records nothing.
    let spawned = match ctx.caller.as_ref() {
        Some(caller) => {
            // Issue #1981: the runs the unit's agents open are named after it
            // from their start, so one that ends at once still carries it.
            let naming = crate::telemetry::begin_dispatch(&ctx.registry, name, &unit_dir);
            let spawned = crate::spawn::spawn_dispatched_unit(
                req,
                &ctx.registry,
                &notifier,
                Some(&ctx.event_tx),
                false,
                ctx.state.as_ref(),
                crate::dispatched_units::UnitOrigin {
                    name: name.to_string(),
                    worktree: unit_dir.clone(),
                    branch: branch_label.clone(),
                    clone_dir: clone_dir.clone(),
                    dispatcher: crate::dispatched_units::Dispatcher {
                        pane_id: caller.pane_id.clone(),
                        agent_id: caller.agent_id.clone(),
                    },
                    existing_dir: existing_dir.is_some(),
                },
                caller.clone(),
            )
            .await;
            if let Ok(handle) = &spawned {
                crate::telemetry::dispatch_spawned(naming, handle);
            }
            spawned
        }
        None => {
            spawn(
                req,
                &ctx.registry,
                &notifier,
                Some(&ctx.event_tx),
                false,
                ctx.state.as_ref(),
            )
            .await
        }
    };
    // PRD #1889: a dispatch with a caller registered a unit, whose end closes
    // its work. One with no caller registered none, so its work closes with
    // what it spawned: its pane (single agent) or its orchestration, at once
    // when that is already gone. A failed one leaves no work behind when it
    // started nothing, and keeps and closes it when something it started was
    // already written (a role of its orchestration that came up before a
    // later one failed).
    //
    // PR #2431 round 5: a spawn this daemon's shutdown cut short after its
    // agent came up is not a failed launch. Its work stays open, so the next
    // daemon lists the unit as interrupted work, and below its worktree and
    // branch stay for that item. Kept only when the journal holds it: with no
    // journal nothing would list it, so it rolls back as any failed start.
    let mut kept_for_restart = false;
    if let Some(work) = &work_id {
        match &spawned {
            Ok(_) if ctx.caller.is_some() => ctx.registry.work().launch_succeeded(work),
            Ok(_) => ctx.registry.work().launched_without_unit(work),
            Err(crate::spawn::SpawnError::ShutdownWhileStarting) => {
                kept_for_restart = ctx.registry.work().launch_interrupted(work);
            }
            Err(_) => ctx
                .registry
                .work()
                .launch_failed(work, Some(crate::work_journal::CloseHow::UnitEnded)),
        }
    }
    match spawned {
        Ok(handle) => {
            // PRD #220 M2.0 / PRD #1589 D5: the caller was retained for the
            // unit's completion report inside the spawn, before the task was
            // delivered — see `crate::spawn::spawn_dispatched_unit`.
            DispatchResult {
                worktree_dir: unit_dir.clone(),
                success: true,
                unit_id: handle.unit_id.clone(),
                // Report what was ACTUALLY opened, from the spawn's own verdict.
                // `spawn` → `decide_target` branches on the dispatched worktree's
                // `.dot-agent-deck.toml`: a repo defining `[[orchestrations]]` gets a
                // full multi-role orchestration, anything else a single agent (PRD
                // #220 M1.1). Hardcoding either word makes this message a lie in the
                // other case — and it is written straight into the caller's pane, so
                // the dispatching agent repeats it to the user verbatim.
                //
                // The base clause is appended rather than interpolated into both
                // arms so a failed probe degrades to the pre-#674 sentence exactly,
                // instead of leaving a dangling "cut from ".
                //
                // PRD #1589: the branch is named too, so a runner can record the
                // branch each unit works on as dispatch created it — what
                // `/issue-queue` intersects with the merged branches before a
                // `close --all` — instead of reconstructing it from the name.
                message: {
                    //
                    // PRD #468: a `--dir` unit names its directory as an
                    // existing one, the branch only when one is checked out
                    // there, and says this dispatch will not remove it.
                    let what = match &handle.kind {
                        SpawnKind::Orchestration { name: orch } => {
                            format!("orchestration '{orch}'")
                        }
                        SpawnKind::SingleAgent => "agent".to_string(),
                    };
                    let mut opened = format!(
                        "{SPAWNED_OPENING} {what} for '{name}' in {}",
                        shown(&unit_dir)
                    );
                    if let Some(branch) = &branch {
                        opened.push_str(&format!(" on branch {branch}"));
                    }
                    if existing_dir.is_some() {
                        opened.push_str(
                            " (an existing directory: this dispatch created no worktree there \
                             and will not remove it)",
                        );
                    }
                    let mut msg = match &base {
                        Some(base) => format!("{opened}, cut from {}", base.description),
                        None => opened,
                    };
                    // Only for an orchestration: a `--single` dispatch consulted no
                    // default, so a note about which one it would have picked is
                    // noise the caller then relays to the user as if it mattered.
                    if let (SpawnKind::Orchestration { .. }, Some(note)) =
                        (&handle.kind, &default_note)
                    {
                        msg.push_str(&format!("\ndispatch: {note}"));
                    }
                    msg
                },
            }
        }
        // PR #2431 round 5: the deck stopped while the unit was starting.
        // Nothing is rolled back: the unit is interrupted work, and its
        // worktree (or `--dir` directory) and branch are what that item
        // names. Its ownership marker names this launch, so a reclaim of the
        // item can remove the worktree.
        Err(e) if kept_for_restart => DispatchResult {
            message: format!(
                "dispatch: {e}. Nothing was removed: {} is kept, and once the deck is running \
                 again the unit is listed by `dot-agent-deck interrupted list`.",
                shown(&unit_dir)
            ),
            worktree_dir: unit_dir,
            success: false,
            unit_id: None,
        },
        // PRD #468: a `--dir` unit's directory is not this dispatch's, so a
        // failed spawn runs no rollback and removes nothing. The deck's own
        // files the attempt already wrote under `.dot-agent-deck/` (the saved
        // task, a published context) stay, so the reply claims no more than
        // that.
        Err(e) if existing_dir.is_some() => DispatchResult {
            message: format!(
                "dispatch: spawn failed: {e} (no worktree or branch was created, and {} was not \
                 removed)",
                shown(&unit_dir)
            ),
            worktree_dir: unit_dir,
            success: false,
            unit_id: None,
        },
        Err(e) => {
            let outcome = rollback_dispatched_worktree(
                &ctx.registry,
                &ctx.worktrees,
                &paths.worktree_dir,
                &clone_dir,
                &paths.branch,
            )
            .await;
            let cleanup_note = rollback_note(&outcome, &paths.worktree_dir, &paths.branch);

            DispatchResult {
                worktree_dir: paths.worktree_dir,
                success: false,
                message: format!("dispatch: spawn failed: {e}{cleanup_note}"),
                unit_id: None,
            }
        }
    }
}

/// The default dispatch's placement: cut the unit's worktree from the caller's
/// `HEAD` and record it for removal when the unit closes. Answers the base it
/// was cut from (for the reply), or the refusal to return when it could not be
/// created.
async fn create_and_record_worktree(
    ctx: &DispatchContext,
    paths: &DispatchPaths,
    clone_dir: &Path,
    name: &str,
    launch: Option<&crate::work_journal::WorkId>,
) -> Result<Option<DispatchBase>, DispatchResult> {
    // Read once, and the worktree is cut from exactly this sha, so the base the
    // reply names is the unit's base. See [`resolve_dispatch_base`].
    let base = resolve_dispatch_base(clone_dir).await;

    match create_dispatch_worktree(clone_dir, paths, name, base.as_ref(), launch).await {
        Ok(WorktreeCreation::Created) => {}
        Ok(WorktreeCreation::AlreadyClaimed) => {
            return Err(DispatchResult {
                worktree_dir: paths.worktree_dir.clone(),
                success: false,
                message: format!(
                    "dispatch: worktree {} is already claimed by another dispatch. \
                     Wait for it to finish, or dispatch under a different name.",
                    shown(&paths.worktree_dir)
                ),
                unit_id: None,
            });
        }
        // The worktree dir is GONE but its branch survived — `git worktree
        // remove` never deletes the branch, so this is the ordinary state after a
        // previous dispatch of the same name was cleaned up. Say so, and name
        // both fixes: the branch is not deleted implicitly because it may hold
        // that dispatch's committed work.
        Ok(WorktreeCreation::BranchExists) => {
            return Err(DispatchResult {
                worktree_dir: paths.worktree_dir.clone(),
                success: false,
                message: format!(
                    "dispatch: branch {branch} already exists from an earlier dispatch named \
                     '{name}' (its worktree is already gone). That branch may hold committed \
                     work, so it is left alone. Dispatch under a different name, or run \
                     `git -C {clone} branch -D {branch}` first if you are done with it.",
                    branch = paths.branch,
                    name = name,
                    clone = shown(clone_dir),
                ),
                unit_id: None,
            });
        }
        Err(e) => {
            return Err(DispatchResult {
                worktree_dir: paths.worktree_dir.clone(),
                success: false,
                message: format!("dispatch: failed to create worktree: {e}"),
                unit_id: None,
            });
        }
    }

    // `RemovalPolicy::KeepIfDirty`: this worktree is a sibling of the user's own
    // checkout and its name was chosen by an LLM, so closing the tab must not
    // destroy uncommitted work. See [`RemovalPolicy`].
    record_worktree(&ctx.worktrees, &paths.worktree_dir, clone_dir);
    Ok(base)
}

/// The note `handle_dispatch` appends to a failed dispatch's message, saying
/// what [`rollback_dispatched_worktree`] did with the worktree and branch.
fn rollback_note(outcome: &RollbackOutcome, worktree_dir: &Path, branch: &str) -> String {
    match outcome {
        RollbackOutcome::Reclaimed {
            branch_cleanup_failed: false,
        } => String::new(),
        RollbackOutcome::Reclaimed {
            branch_cleanup_failed: true,
        } => " (cleanup failed: branch may still exist — name may be wedged)".to_string(),
        RollbackOutcome::Retained { live } => format!(
            " (the worktree {wt} was LEFT IN PLACE: {live} agent(s) are still running \
             in it, and removing it would delete their working directory underneath \
             them. Close them to release it. Branch {branch} is retained too, so this \
             dispatch name stays wedged until then.)",
            wt = shown(worktree_dir),
        ),
        // Issue #1958: all the rollback knows is that another close took over
        // the worktree's cleanup. That close may have kept the tree, or may
        // still be removing it, so this says neither.
        RollbackOutcome::NotOwned => format!(
            " (another close took over the cleanup of the worktree {wt}, so this rollback \
             left the worktree and its branch {branch} untouched. If they remain, remove \
             them before reusing this dispatch name.)",
            wt = shown(worktree_dir),
        ),
    }
}

/// What [`rollback_dispatched_worktree`] did.
#[derive(Debug, PartialEq, Eq)]
enum RollbackOutcome {
    /// Nothing was rooted in the tree, so the worktree and its branch are gone
    /// and the dispatch name is free again. `branch_cleanup_failed` is the
    /// pre-existing "the dir went but `git branch -D` did not" case.
    Reclaimed { branch_cleanup_failed: bool },
    /// `live` agents are still rooted in the tree, so it was left in place along
    /// with its branch and its worktree-registry entry.
    Retained { live: usize },
    /// Issue #1958: the tree was still on disk but its registry entry was
    /// gone — another close (the one that ended this dispatch while it was
    /// starting) had taken over its cleanup: to keep it on request, or to
    /// clean it up under its policy, which may still be in progress. The
    /// rollback left the worktree and its branch untouched; whether the tree
    /// is still there afterwards is up to that close.
    NotOwned,
}

/// Undo a dispatch whose spawn failed — but never at the cost of deleting a
/// directory that live agents are working in.
///
/// **Issue #575.** This used to be an unconditional
/// `remove_worktree(.., RemovalPolicy::Force)` justified by the claim that "the
/// agent never started, so there is no user work to protect". That claim is true
/// for a single-agent dispatch and FALSE for a multi-role orchestration: `spawn`
/// launches roles in a loop, so a failure at role 2 leaves roles 0 and 1 as live
/// PTY children whose cwd is exactly this tree, and the force removal deleted it
/// out from under them. Issue #600's teardown in
/// [`crate::spawn`] now makes that the unreachable case rather than the ordinary
/// one — `spawn` returns `Err` only after tearing its partial roles down — but the
/// guard stays, because the invariant this function needs ("nothing is rooted
/// here") is cheap to verify and catastrophic to assume. A role whose child
/// somehow outlived its teardown must cost a retained directory, not a deleted
/// working directory.
///
/// The guard is the removal hold
/// ([`hold_for_removal`](crate::close_agents::hold_for_removal)) the tab-close
/// path in `daemon_protocol` takes before its own removal, so the two call sites
/// cannot drift on what "rooted in" means, and no agent starts in the tree while
/// it is being removed. When it is refused,
/// [`AgentPtyRegistry::agents_in_dir`] counts the agents the message tells the user to close. Note the hazard here differs in kind from #236's (the
/// tab-close path's "never force-remove a dirty tree"): this is about live
/// processes, not uncommitted content, which is why `Force` is still correct once
/// the tree is genuinely empty of agents.
///
/// On `Retained` NOTHING is cleaned up — not the tree, not the branch, and not the
/// worktree-registry entry. Dropping the entry would be the worse half of the bug
/// it replaces: the surviving agents' eventual tab close is what triggers cleanup,
/// and it finds the tree by that entry, so removing it here would strand the
/// directory forever. Retaining the branch follows for free — `git branch -D`
/// refuses a branch that is checked out in a live worktree anyway.
///
/// Issue #1958: with nothing rooted in the tree, the rollback removes the
/// worktree DIRECTORY only when it took the worktree-registry entry. A close
/// that ended the dispatch while it was starting may have taken that entry
/// first — to keep the tree on request, or to remove it under its policy, a
/// cleanup that can still be running when the rollback looks. While the tree
/// is on disk without an entry, the rollback deletes neither the tree nor the
/// branch (`NotOwned`). The branch is deleted without a taken entry in one
/// case: the entry is gone AND the tree is gone, so another close already
/// removed the directory, and only the branch is left to free the dispatch
/// name.
async fn rollback_dispatched_worktree(
    registry: &Arc<AgentPtyRegistry>,
    worktrees: &WorktreeRegistry,
    worktree_dir: &Path,
    clone_dir: &Path,
    branch: &str,
) -> RollbackOutcome {
    // Held until this returns, so nothing starts in the tree while it is
    // removed. It and the count compare the folders the registry recorded, so
    // neither waits for another agent's folder.
    let Some(_removal_hold) = crate::close_agents::hold_for_removal(registry, worktree_dir).await
    else {
        // At least one: what refused the hold may be gone by now, or be a pane
        // between two agents.
        let live = {
            let (registry, dir) = (Arc::clone(registry), worktree_dir.to_path_buf());
            tokio::task::spawn_blocking(move || registry.agents_in_dir(&dir))
                .await
                .unwrap_or(1)
                .max(1)
        };
        tracing::warn!(
            worktree = %worktree_dir.display(),
            live,
            branch = %branch,
            "dispatch rollback: agents are still rooted in this worktree; leaving it \
             (and its branch) in place rather than deleting their working directory"
        );
        return RollbackOutcome::Retained { live };
    };
    registry.pause_point("rollback-worktree-checked").await;

    // Issue #1958: take cleanup ownership through the registry entry BEFORE
    // deleting anything. A close that ended this dispatch while it was starting
    // may already have taken the entry: a keep latches it before stopping
    // anything, and an ordinary close takes it to remove the tree under its
    // policy — a cleanup that may still be probing or removing when this runs
    // (a stop answers before its cleanup finishes, and a close's cleanup can
    // outlive its timeout). Either way another close took over the tree's
    // cleanup, so a tree still on disk with no entry is left alone — the tree
    // AND its branch, which is checked out there. A tree that is already gone
    // was removed by that close, and only the branch is left to free the
    // dispatch name, as before.
    let owned = crate::worktree::take_worktree(worktrees, worktree_dir);
    if owned.is_none() && tokio::fs::metadata(worktree_dir).await.is_ok() {
        tracing::info!(
            worktree = %crate::config_validation::escape_field_for_log(
                &worktree_dir.to_string_lossy(),
                crate::daemon_stop::MAX_LOGGED_PATH_CHARS,
            ),
            branch = %crate::config_validation::escape_field_for_log(
                branch,
                crate::daemon_stop::MAX_LOGGED_PATH_CHARS,
            ),
            "dispatch rollback: another close took over this worktree's cleanup; \
             leaving the worktree and its branch untouched"
        );
        return RollbackOutcome::NotOwned;
    }

    // `Force` is correct now that the guard above has established nothing is
    // rooted here: this worktree was created seconds ago for an agent that is not
    // running, so there is no user work to protect — and it MUST actually go, or
    // the leftover dir and branch wedge this name for every later dispatch.
    if owned.is_some() {
        remove_worktree(worktree_dir, clone_dir, RemovalPolicy::Force).await;
    }
    // Also delete the branch: `git worktree remove` never deletes it, but on this
    // rollback path no agent is running so there is no committed work to protect —
    // leaving the branch would wedge this name for every later dispatch.
    let branch_cleanup_failed =
        run_git_status(&["-C", &clone_dir.to_string_lossy(), "branch", "-D", branch])
            .await
            .is_err();

    if branch_cleanup_failed {
        tracing::warn!(
            branch = %branch,
            "spawn rollback: failed to delete branch — name may be wedged for future dispatches"
        );
    }

    RollbackOutcome::Reclaimed {
        branch_cleanup_failed,
    }
}

// Issue #322: every scratch dir here goes through `crate::test_temp::tempdir()`
// rather than a bare `tempfile::tempdir()`. These tests build real git repos and
// real worktrees — the e2e-gated one below was measured holding a live 184 KiB
// `/tmp/.tmpYN3lNF` during a recorded `cargo test-e2e` — and the lib target does
// not link `tests/common/`, so nothing else moves them off the RAM-backed `/tmp`.
// `linkage-check` rule 8 covers this file, so a bare constructor cannot come back.
/// Issue #929: whether a dispatch of `shape` from `dir` would open an
/// orchestration that sets `on_demand = true`, read from `config` the way the
/// daemon resolves the target ([`crate::spawn::decide_target_with_override`]):
/// a named orchestration by its resolved name, a bare `--orchestration` or no
/// shape at all by [`crate::project_config::default_orchestration`], and
/// `--single` never. The `dispatch` CLI asks this before it sends anything, so
/// an on-demand dispatch is refused against a daemon that would start every
/// role. A name the config does not define answers `false`, leaving the
/// refusal to the daemon, which names what is defined.
pub fn dispatch_opens_on_demand(
    config: Option<&crate::project_config::ProjectConfig>,
    dir: &std::path::Path,
    shape: Option<&crate::event::DispatchShape>,
) -> bool {
    use crate::event::DispatchShape;
    let Some(config) = config else {
        return false;
    };
    match shape {
        Some(DispatchShape::SingleAgent) => false,
        Some(DispatchShape::Orchestration { name: Some(want) }) => {
            config.orchestrations.iter().any(|o| {
                o.on_demand
                    && !o.roles.is_empty()
                    && crate::project_config::resolve_orchestration_name(&o.name, dir) == *want
            })
        }
        Some(DispatchShape::Orchestration { name: None }) | None => {
            crate::project_config::default_orchestration(config, dir)
                .is_some_and(|chosen| chosen.config.on_demand)
        }
    }
}

/// Review (PR #2778, F5): the name a dispatched orchestration runs under is
/// the name its config gives it as read from the unit's own directory, which
/// is where the daemon reads it from afterwards — to start on-demand
/// instances, answer `instance` commands, wrap a delegate in its role's
/// `prompt_template`, check its approval and restore it. The target was
/// resolved from the caller's checkout (`config_dir`), where an unnamed block
/// takes that directory's name (`repo`); in a fresh worktree the same block
/// is named after the worktree (`repo-dispatch-<slug>`), so a name kept from
/// the caller's checkout matched nothing there, and an on-demand team started
/// no workers.
///
/// Review (PR #2778, Qodo "Dispatched teams can use unrelated roles"): the
/// decision is made from what each file says, not from how the names are
/// spelled. The loader has already replaced an unnamed block's empty name by
/// the time the target is resolved, so an unnamed block and one named after
/// the caller's directory read the same; [`crate::project_config::ProjectConfig::orchestration_was_unnamed`]
/// keeps the difference. The name is moved to the unit's directory name only
/// when the block the caller selected (`caller_config`'s block under `name`)
/// was unnamed and the block the daemon will find under the unit's directory
/// name in `unit_config` was unnamed too. A named block keeps its name
/// whatever the unit holds, so an explicitly named block missing from the
/// unit's config is never swapped for an unrelated unnamed one there.
fn bind_orchestration_name_to_unit(
    target: crate::spawn::SpawnTarget,
    config_dir: &std::path::Path,
    caller_config: Option<&crate::project_config::ProjectConfig>,
    unit_dir: &std::path::Path,
    unit_config: Option<&crate::project_config::ProjectConfig>,
) -> crate::spawn::SpawnTarget {
    use crate::project_config::resolve_orchestration_name;
    let crate::spawn::SpawnTarget::Orchestration {
        name,
        roles,
        config,
    } = target
    else {
        return target;
    };
    let unit_name = resolve_orchestration_name("", unit_dir);
    let unnamed_in = |config: Option<&crate::project_config::ProjectConfig>,
                      want: &str,
                      dir: &std::path::Path| {
        config.is_some_and(|c| {
            c.orchestration_index_named(want, dir)
                .is_some_and(|index| c.orchestration_was_unnamed(index))
        })
    };
    let rebind = name != unit_name
        && unnamed_in(caller_config, &name, config_dir)
        && unnamed_in(unit_config, &unit_name, unit_dir);
    crate::spawn::SpawnTarget::Orchestration {
        name: if rebind { unit_name } else { name },
        roles,
        config,
    }
}

/// Review (PR #2778, Qodo "Dispatched teams open without workers"): why the
/// orchestration `target` launches from a config that disagrees with the one
/// the unit's directory holds, or `None` when they agree.
///
/// The target was resolved from the caller's checkout (`config_dir`), which
/// can hold uncommitted edits, while the unit's worktree is cut from a commit.
/// The daemon reads the unit's config (`unit_config`, from `unit_dir`) for
/// the life of the unit: to decide whether a delegate starts an on-demand
/// instance, which roles and commands it starts, and what it restores. So
/// that file is authoritative, and a launch is allowed only when it would do
/// what that file says:
/// - the unit's block under the name the team runs as must equal the launched
///   one, apart from its name and `default` flag, which only select a block;
/// - a unit with no such block is a disagreement only for an on-demand launch,
///   whose workers the daemon could then never start. An eager team's
///   workers start at launch and are routed by what was registered then, as
///   before.
fn unit_config_disagreement(
    target: &crate::spawn::SpawnTarget,
    config_dir: &std::path::Path,
    unit_dir: &std::path::Path,
    unit_config: Option<&crate::project_config::ProjectConfig>,
) -> Option<String> {
    let crate::spawn::SpawnTarget::Orchestration { name, config, .. } = target else {
        return None;
    };
    let unit_block = unit_config.and_then(|c| c.orchestrations.iter().find(|o| &o.name == name));
    let detail = match unit_block {
        Some(unit) => {
            let mut launched = (**config).clone();
            launched.name = unit.name.clone();
            launched.default = unit.default;
            if launched == *unit {
                return None;
            }
            let mode = |on_demand: bool| if on_demand { "on-demand" } else { "eager" };
            if launched.on_demand != unit.on_demand {
                format!(
                    "the caller's config opens it {} while the unit's opens it {}",
                    mode(launched.on_demand),
                    mode(unit.on_demand)
                )
            } else {
                "its roles differ between the two configs".to_string()
            }
        }
        None if config.on_demand => {
            "the caller's config opens it on-demand, but the unit's config has no such \
             orchestration, so no worker could be started"
                .to_string()
        }
        None => return None,
    };
    Some(crate::untrusted_text::escape_control_and_bidi(&format!(
        "orchestration '{name}' was not started: the config in {} does not match the one \
         the unit reads in {} ({detail}). The unit runs from its own worktree's config, \
         which is cut from a commit: commit the change to .dot-agent-deck.toml and \
         dispatch again",
        shown(config_dir),
        shown(unit_dir)
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::{create_worktree, new_worktree_registry};

    /// Review (PR #2778, F5): an unnamed on-demand orchestration dispatched
    /// from `repo` into the worktree `repo-dispatch-a` runs under the name
    /// the daemon finds when it reads the worktree's config, so its delegates
    /// start instances there; a named orchestration keeps its name.
    #[test]
    fn a_dispatched_unnamed_orchestration_is_named_as_its_unit_reads_it() {
        const UNNAMED: &str = "[[orchestrations]]\non_demand = true\n\n\
            [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"sh\"\nstart = true\n\n\
            [[orchestrations.roles]]\nname = \"reviewer\"\ncommand = \"sh\"\n";
        let tmp = crate::test_temp::tempdir().unwrap();
        let (caller, unit) = (tmp.path().join("repo"), tmp.path().join("repo-dispatch-a"));
        for dir in [&caller, &unit] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(crate::project_config::CONFIG_FILE_NAME), UNNAMED).unwrap();
        }
        let load = |dir: &std::path::Path| {
            crate::project_config::load_project_config(dir)
                .unwrap()
                .unwrap()
        };
        let (caller_config, unit_config) = (load(&caller), load(&unit));
        let target =
            crate::spawn::decide_target_with_override(Some(&caller_config), &caller, None, None)
                .unwrap();
        let bound = bind_orchestration_name_to_unit(
            target,
            &caller,
            Some(&caller_config),
            &unit,
            Some(&unit_config),
        );
        let crate::spawn::SpawnTarget::Orchestration { name, .. } = bound else {
            panic!("an orchestration stays an orchestration");
        };
        assert_eq!(name, "repo-dispatch-a");
        assert!(
            unit_config
                .orchestrations
                .iter()
                .any(|o| o.name == name && o.on_demand),
            "the daemon's lookup in the unit finds the on-demand orchestration by {name}"
        );

        // A block named `repo` is found under that name in the unit too.
        let named = UNNAMED.replacen("on_demand", "name = \"repo\"\non_demand", 1);
        for dir in [&caller, &unit] {
            std::fs::write(dir.join(crate::project_config::CONFIG_FILE_NAME), &named).unwrap();
        }
        let (caller_config, unit_config) = (load(&caller), load(&unit));
        let target =
            crate::spawn::decide_target_with_override(Some(&caller_config), &caller, None, None)
                .unwrap();
        let crate::spawn::SpawnTarget::Orchestration { name, .. } = bind_orchestration_name_to_unit(
            target,
            &caller,
            Some(&caller_config),
            &unit,
            Some(&unit_config),
        ) else {
            panic!("an orchestration stays an orchestration");
        };
        assert_eq!(name, "repo");
    }

    /// Review (PR #2778, Qodo "Dispatched teams can use unrelated roles"): a
    /// block the caller's working copy names explicitly after its directory
    /// (`name = "repo"`) is not an unnamed block, so it keeps its name even
    /// when the unit's committed config holds a different, unnamed block; the
    /// unit's unrelated block is never put in its place.
    #[test]
    fn an_explicitly_named_block_is_not_rebound_to_the_units_unnamed_block() {
        const EXPLICIT: &str = "[[orchestrations]]\nname = \"repo\"\non_demand = true\n\n\
            [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"sh\"\nstart = true\n\n\
            [[orchestrations.roles]]\nname = \"reviewer\"\ncommand = \"sh\"\n";
        const OTHER_UNNAMED: &str = "[[orchestrations]]\n\n\
            [[orchestrations.roles]]\nname = \"lead\"\ncommand = \"sh\"\nstart = true\n\n\
            [[orchestrations.roles]]\nname = \"tester\"\ncommand = \"sh\"\n";
        let tmp = crate::test_temp::tempdir().unwrap();
        let (caller, unit) = (tmp.path().join("repo"), tmp.path().join("repo-dispatch-a"));
        std::fs::create_dir_all(&caller).unwrap();
        std::fs::create_dir_all(&unit).unwrap();
        std::fs::write(
            caller.join(crate::project_config::CONFIG_FILE_NAME),
            EXPLICIT,
        )
        .unwrap();
        std::fs::write(
            unit.join(crate::project_config::CONFIG_FILE_NAME),
            OTHER_UNNAMED,
        )
        .unwrap();
        let load = |dir: &std::path::Path| {
            crate::project_config::load_project_config(dir)
                .unwrap()
                .unwrap()
        };
        let (caller_config, unit_config) = (load(&caller), load(&unit));
        let target =
            crate::spawn::decide_target_with_override(Some(&caller_config), &caller, None, None)
                .unwrap();
        let crate::spawn::SpawnTarget::Orchestration { name, .. } = bind_orchestration_name_to_unit(
            target,
            &caller,
            Some(&caller_config),
            &unit,
            Some(&unit_config),
        ) else {
            panic!("an orchestration stays an orchestration");
        };
        assert_eq!(
            name, "repo",
            "the explicitly named block keeps its name; the unit's unnamed block is unrelated"
        );
    }

    /// Build a real git repo with one commit, so the `git worktree` primitives
    /// under test operate on a genuine repo rather than a stubbed one.
    /// A real repo with one commit.
    ///
    /// Every `git` goes through [`crate::git_env::fixture_git`] — see
    /// the twin fixture in `crate::worktree` for what that switches off and
    /// why a fixture that runs `git` with only `.current_dir` can write to the
    /// checkout the suite is running in. `sandbox_root` bounds the upward walk
    /// and holds the neutralized config; it is the tempdir `dir` lives under,
    /// not `dir` itself, so `git` cannot discover its way out of it.
    fn init_repo_in(sandbox_root: &Path, dir: &Path) {
        let run = |args: &[&str]| {
            let out = crate::git_env::fixture_git(dir, sandbox_root)
                .args(args)
                .output()
                .expect("git available");
            assert!(out.status.success(), "git {args:?} failed: {out:?}");
        };
        std::fs::create_dir_all(dir).unwrap();
        run(&["init", "-q", "."]);
        // Immune today only because `a.txt` holds no newline; pinned anyway so
        // that adding one stays a content change rather than a Windows-only
        // failure three modules away (`pin_fixture_eol`).
        crate::worktree_owner::pin_fixture_eol(dir, sandbox_root);
        std::fs::write(dir.join("a.txt"), "hi").unwrap();
        run(&["add", "."]);
        run(&["commit", "-qm", "init"]);
    }

    fn branch_exists(sandbox_root: &Path, repo: &Path, branch: &str) -> bool {
        crate::git_env::fixture_git(repo, sandbox_root)
            .args([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .output()
            .expect("git available")
            .status
            .success()
    }

    /// Run a git command in `repo`, asserting it succeeded.
    ///
    /// Through [`crate::git_env::fixture_git`] for the same reason
    /// [`init_repo_in`] is, and it is the same `sandbox_root`. Two halves
    /// matter here and only one of them is visible from the call sites.
    /// *Location* is the issue #834 one: a bare `git` with only
    /// `.current_dir` obeys an ambient `GIT_DIR`, so a fixture `commit` run
    /// under one writes into whatever repository that names rather than into
    /// `repo`. *Configuration* is why this signature changed at all: the
    /// identity a commit needs comes from `fixture_git`'s `GIT_AUTHOR_*` /
    /// `GIT_COMMITTER_*` environment, and `init_repo_in` deliberately no
    /// longer writes it into the fixture repo with `git config`, so a bare
    /// `git commit` here fails outright on a machine with no global identity
    /// — which is a CI runner, and is not this box.
    fn git_in(sandbox_root: &Path, repo: &Path, args: &[&str]) {
        let out = crate::git_env::fixture_git(repo, sandbox_root)
            .args(args)
            .output()
            .expect("git available");
        assert!(out.status.success(), "git {args:?} failed: {out:?}");
    }

    // --- the base a dispatch reports (issue #674) ---

    /// Issue #674: `dispatch` cuts every unit from the caller's `HEAD` and used
    /// to say nothing about it, so a unit started from a stale or unexpected
    /// branch produced exactly the same success line as one started from a
    /// current one. The reported base must name the branch the caller was
    /// standing on and the commit it resolved to.
    ///
    /// The branch is created explicitly rather than relying on whatever `git
    /// init` produced: `init.defaultBranch` is ambient user configuration, so
    /// asserting on `main` would pass or fail with the machine.
    #[tokio::test]
    async fn dispatch_base_names_the_branch_and_commit_it_was_cut_from() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        git_in(tmp.path(), &repo, &["checkout", "-q", "-b", "feature-x"]);

        let base = resolve_dispatch_base(&repo)
            .await
            .expect("a healthy repo must yield a base");

        assert_eq!(
            base.description,
            format!(
                "feature-x at {}",
                git_out(tmp.path(), &repo, &["rev-parse", "--short", "HEAD"])
            )
        );
        assert_eq!(base.sha, git_out(tmp.path(), &repo, &["rev-parse", "HEAD"]));
    }

    /// `git` in `repo`, trimmed stdout.
    fn git_out(sandbox_root: &Path, repo: &Path, args: &[&str]) -> String {
        let out = crate::git_env::fixture_git(repo, sandbox_root)
            .args(args)
            .output()
            .expect("git available");
        assert!(out.status.success(), "git {args:?} failed: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// Issue #1643: the base the reply names must be the base the unit is cut
    /// from, even when the caller's `HEAD` moves after it was read. Before the
    /// fix, `git worktree add -b` got no start-point and read `HEAD` a second
    /// time, so a commit landing in between put the unit on the NEW commit
    /// while the reply named the old one.
    #[tokio::test]
    async fn dispatch_worktree_is_cut_from_the_reported_base_when_head_moves() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        let paths = derive_dispatch_paths(&repo, "race");

        let base = resolve_dispatch_base(&repo)
            .await
            .expect("a healthy repo must yield a base");
        // `HEAD` moves between the probe and the worktree creation.
        git_in(
            tmp.path(),
            &repo,
            &["commit", "-q", "--allow-empty", "-m", "moved"],
        );
        let moved = git_out(tmp.path(), &repo, &["rev-parse", "HEAD"]);
        assert_ne!(moved, base.sha, "the premise: HEAD really moved");

        assert_eq!(
            create_dispatch_worktree(&repo, &paths, "race", Some(&base), None).await,
            Ok(WorktreeCreation::Created)
        );
        assert_eq!(
            git_out(tmp.path(), &paths.worktree_dir, &["rev-parse", "HEAD"]),
            base.sha,
            "the unit must start at the reported base ({}), not at the moved HEAD",
            base.description
        );
    }

    /// With no base (the probe failed), the worktree is still cut, from the
    /// caller's `HEAD`, exactly as before issue #1643.
    #[tokio::test]
    async fn dispatch_worktree_without_a_base_is_cut_from_head() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        let paths = derive_dispatch_paths(&repo, "no-base");

        assert_eq!(
            create_dispatch_worktree(&repo, &paths, "no-base", None, None).await,
            Ok(WorktreeCreation::Created)
        );
        assert_eq!(
            git_out(tmp.path(), &paths.worktree_dir, &["rev-parse", "HEAD"]),
            git_out(tmp.path(), &repo, &["rev-parse", "HEAD"])
        );
    }

    /// Issue #1602 (PR #1603 review): the root of a repository is where a
    /// unit cut from it starts; a subdirectory is not, so a dispatcher there
    /// does not hand its unit a command naming a relative path.
    #[tokio::test]
    async fn starts_at_repository_root_only_at_the_top_of_the_working_tree() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        let sub = repo.join("tools");
        std::fs::create_dir(&sub).unwrap();
        assert!(starts_at_repository_root(&repo).await);
        assert!(!starts_at_repository_root(&sub).await);
        assert!(
            !starts_at_repository_root(&tmp.path().join("missing")).await,
            "a probe that fails withholds the relative command"
        );
    }

    /// A detached checkout answers the literal string `HEAD` to `rev-parse
    /// --abbrev-ref`, which would read as a branch named "HEAD" — a lie in the
    /// one message the user relies on to know where their unit started.
    #[tokio::test]
    async fn dispatch_base_says_detached_rather_than_naming_a_branch_head() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        git_in(tmp.path(), &repo, &["checkout", "-q", "--detach", "HEAD"]);

        let base = resolve_dispatch_base(&repo)
            .await
            .expect("a detached checkout is still a healthy repo")
            .description;

        assert!(
            base.starts_with("detached HEAD at "),
            "a detached checkout must not be reported as a branch, got {base:?}"
        );
    }

    /// The base is a reporting nicety on a path that has already created the
    /// worktree and spawned the agent, so a probe that cannot answer must drop
    /// the clause — never fail the dispatch, and never emit a dangling
    /// "cut from ".
    #[tokio::test]
    async fn dispatch_base_is_absent_rather_than_empty_outside_a_repo() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let not_a_repo = tmp.path().join("plain-dir");
        std::fs::create_dir_all(&not_a_repo).unwrap();

        assert_eq!(resolve_dispatch_base(&not_a_repo).await, None);
    }

    // --- slug + path derivation ---

    /// Audit of M9g, 1: what a deck writes down of a dispatch on a machine,
    /// where a name is as free as ever.
    #[test]
    fn a_name_that_looks_like_a_token_is_not_written_down() {
        let token = format!("ghp_{}", "a".repeat(36));
        let message = format!("dispatch: the branch dispatch/{token} exists already");
        let written = name_to_write(false, &token);
        assert!(!written.contains(&token), "{written}");
        let kept = result_to_keep(&token, &written, &message);
        assert!(
            !kept.contains(&token) && kept.ends_with("exists already"),
            "{kept}"
        );
        for name in ["fix the build", "läuft: [x]"] {
            assert_eq!(name_to_write(false, name), name);
            assert_eq!(result_to_keep(name, name, name), name);
        }
    }

    #[test]
    fn sanitize_name_neutralizes_path_traversal_and_separators() {
        // `..` and `/` must never survive into a path segment.
        assert!(!sanitize_name("../../etc/passwd").contains(".."));
        assert!(!sanitize_name("../../etc/passwd").contains('/'));
        // An all-punctuation name still yields a usable slug.
        assert_eq!(sanitize_name("///"), "dispatch");
        assert_eq!(sanitize_name(""), "dispatch");
        // Ordinary LLM-chosen slugs pass through untouched.
        assert_eq!(sanitize_name("fix-auth-bug"), "fix-auth-bug");
        assert_eq!(sanitize_name("add_rate_limiter"), "add_rate_limiter");
    }

    #[test]
    fn derive_dispatch_paths_places_worktree_as_sibling_not_nested() {
        let paths = derive_dispatch_paths(Path::new("/home/u/myrepo"), "fix-auth");
        assert_eq!(
            paths.worktree_dir,
            PathBuf::from("/home/u/myrepo-dispatch-fix-auth"),
            "the worktree must be a SIBLING of the checkout, never nested inside it"
        );
        assert_eq!(paths.branch, "agent/dispatch-fix-auth");
    }

    #[test]
    fn derive_dispatch_paths_survives_a_root_working_dir() {
        // `/` has no `file_name()`. This must not panic — it runs inside the
        // daemon's hook loop, where a panic kills the connection task.
        let paths = derive_dispatch_paths(Path::new("/"), "x");
        assert_eq!(paths.branch, "agent/dispatch-x");
        assert!(paths.worktree_dir.to_string_lossy().contains("dispatch-x"));
    }

    // --- the leftover-branch refusal (the one-shot-per-name defect) ---

    /// A dispatch name is reusable across cleanup cycles *as a diagnosable
    /// state*: `git worktree remove` PRESERVES the branch, so the second
    /// dispatch of a name must report `BranchExists` — NOT `AlreadyClaimed`,
    /// which would blame a worktree the user can see is already gone.
    #[tokio::test]
    async fn second_dispatch_of_a_name_reports_branch_exists_after_cleanup() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        let paths = derive_dispatch_paths(&repo, "fix-auth");

        // First dispatch claims the name.
        assert_eq!(
            create_worktree(
                &repo,
                &paths.worktree_dir,
                &paths.branch,
                Creator::dispatch("fix-auth")
            )
            .await,
            Ok(WorktreeCreation::Created)
        );

        // Tab close: the worktree goes away, the branch does not.
        remove_worktree(&paths.worktree_dir, &repo, RemovalPolicy::KeepIfDirty).await;
        assert!(!paths.worktree_dir.exists(), "worktree dir should be gone");
        assert!(
            branch_exists(tmp.path(), &repo, &paths.branch),
            "git worktree remove must not delete the branch — the premise of this test"
        );

        // Second dispatch of the SAME name: refused, but for the real reason.
        assert_eq!(
            create_worktree(
                &repo,
                &paths.worktree_dir,
                &paths.branch,
                Creator::dispatch("fix-auth")
            )
            .await,
            Ok(WorktreeCreation::BranchExists),
            "a leftover branch must be distinguishable from a claimed worktree"
        );
    }

    /// Deleting the leftover branch makes the name usable again — the recovery
    /// path the refusal message tells the user about.
    #[tokio::test]
    async fn deleting_the_leftover_branch_frees_the_name() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        let paths = derive_dispatch_paths(&repo, "fix-auth");

        create_worktree(
            &repo,
            &paths.worktree_dir,
            &paths.branch,
            Creator::dispatch("fix-auth"),
        )
        .await
        .unwrap();
        remove_worktree(&paths.worktree_dir, &repo, RemovalPolicy::KeepIfDirty).await;
        git_in(tmp.path(), &repo, &["branch", "-D", &paths.branch]);

        assert_eq!(
            create_worktree(
                &repo,
                &paths.worktree_dir,
                &paths.branch,
                Creator::dispatch("fix-auth")
            )
            .await,
            Ok(WorktreeCreation::Created),
            "after deleting the branch the same dispatch name must work again"
        );
    }

    // --- removal policy ---

    /// `KeepIfDirty` (PRD #220 dispatch): uncommitted work in the worktree wins
    /// over cleanup — the tree stays so the user can recover it.
    #[tokio::test]
    async fn keep_if_dirty_preserves_a_worktree_with_uncommitted_work() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        let paths = derive_dispatch_paths(&repo, "unit");
        create_worktree(
            &repo,
            &paths.worktree_dir,
            &paths.branch,
            Creator::dispatch("unit"),
        )
        .await
        .unwrap();
        std::fs::write(paths.worktree_dir.join("uncommitted.txt"), "work").unwrap();

        remove_worktree(&paths.worktree_dir, &repo, RemovalPolicy::KeepIfDirty).await;

        assert!(
            paths.worktree_dir.exists(),
            "a dirty dispatch worktree must survive tab close so work is recoverable"
        );
    }

    // --- PRD #220: the target listing + the wire choice ---

    fn cfg(toml: &str) -> crate::project_config::ProjectConfig {
        toml::from_str(toml).expect("parse project config")
    }

    /// The listing offers `single` always, plus every ROLE-BEARING orchestration
    /// by resolved name. Schedule/authoring modes never appear — they create a
    /// future task rather than starting a line of work, so they are not targets.
    #[test]
    fn available_targets_list_single_plus_every_role_bearing_orchestration() {
        let c = cfg("[[modes]]\nname = \"dev\"\n\n\
             [[orchestrations]]\nname = \"digest\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
             [[orchestrations.roles]]\nname = \"worker\"\ncommand = \"sh\"\n\n\
             [[orchestrations]]\nname = \"review\"\n\n\
             [[orchestrations.roles]]\nname = \"lead\"\ncommand = \"cat\"\nstart = true\n");
        let found = available_orchestrations(Some(&c), Path::new("/tmp/repo"));
        assert_eq!(
            found
                .iter()
                .map(|o| (o.name.as_str(), o.roles, o.default))
                .collect::<Vec<_>>(),
            // `digest` is marked because it comes first and neither declares
            // itself; issue #704's `default_orchestration_*` tests own the rule.
            vec![("digest", 2, true), ("review", 1, false)]
        );

        let rendered = render_available_targets(&found);
        assert!(rendered.contains("--single"), "single is always offered");
        assert!(
            rendered.contains("--orchestration 'digest'"),
            "the name must be single-quoted so a name with spaces still parses:\n{rendered}"
        );
        assert!(rendered.contains("--orchestration 'review'"));
        assert!(
            !rendered.contains("schedule") && !rendered.contains("dev"),
            "modes and schedule authoring are not dispatch targets:\n{rendered}"
        );
    }

    /// An unnamed orchestration is listed under the name it will actually spawn
    /// as — the dir basename — so the name the agent passes back matches.
    #[test]
    fn available_targets_resolve_an_unnamed_orchestration_to_the_dir_basename() {
        let c = cfg("[[orchestrations]]\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n");
        let found = available_orchestrations(Some(&c), Path::new("/home/u/morning-digest"));
        assert_eq!(
            found
                .iter()
                .map(|o| (o.name.as_str(), o.roles, o.default))
                .collect::<Vec<_>>(),
            vec![("morning-digest", 1, true)]
        );
    }

    /// Issue #704: the listing says which one a dispatch that names nothing would
    /// open, AND — when the file did not say — that the answer came from file
    /// order. Without both halves the agent relaying this to the user can only
    /// report a list of equals.
    #[test]
    fn available_targets_mark_the_default_and_report_an_implicit_one() {
        let c = cfg("[[orchestrations]]\nname = \"mixed\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
             [[orchestrations]]\nname = \"gpt\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n");
        let rendered =
            render_available_targets(&available_orchestrations(Some(&c), Path::new("/tmp/repo")));
        let mixed_line = rendered
            .lines()
            .find(|l| l.contains("'mixed'"))
            .expect("mixed must be listed");
        assert!(
            mixed_line.contains("[default]"),
            "the default must be marked on its own line:\n{rendered}"
        );
        assert!(
            !rendered
                .lines()
                .any(|l| l.contains("'gpt'") && l.contains("[default]")),
            "exactly one line may carry the marker:\n{rendered}"
        );

        // And the whole daemon reply, which is what the agent actually reads. It
        // loads the config off disk, so this half needs a real dir.
        let tmp = crate::test_temp::tempdir().unwrap();
        std::fs::write(
            tmp.path().join(crate::project_config::CONFIG_FILE_NAME),
            "[[orchestrations]]\nname = \"mixed\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
             [[orchestrations]]\nname = \"gpt\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n",
        )
        .unwrap();
        let listed = list_targets_response(Some(tmp.path()));
        assert!(
            listed.rendered.contains("Note:") && listed.rendered.contains("default = true"),
            "an implicit default must be reported, not merely marked:\n{}",
            listed.rendered
        );
        assert!(
            listed
                .orchestrations
                .iter()
                .any(|o| o.name == "mixed" && o.default),
            "the marker must ride the WIRE too, so a caller acting structurally sees it: {:?}",
            listed.orchestrations
        );
    }

    /// A DECLARED default is marked but not narrated — the config already said
    /// what it meant, so a note would be noise on every listing forever.
    #[test]
    fn a_declared_default_is_marked_without_a_note() {
        let c = cfg("[[orchestrations]]\nname = \"mixed\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
             [[orchestrations]]\nname = \"gpt\"\ndefault = true\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n");
        let found = available_orchestrations(Some(&c), Path::new("/tmp/repo"));
        assert_eq!(
            found
                .iter()
                .map(|o| (o.name.as_str(), o.default))
                .collect::<Vec<_>>(),
            vec![("mixed", false), ("gpt", true)],
            "the marker follows the declaration, not the file order"
        );
    }

    /// Two orchestrations sharing a name must not both be marked `[default]` —
    /// duplicate names are only a validation warning, so the listing has to
    /// resolve identity by position rather than by label.
    #[test]
    fn a_duplicated_orchestration_name_marks_exactly_one_default() {
        let c = cfg("[[orchestrations]]\nname = \"twin\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
             [[orchestrations]]\nname = \"twin\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"sh\"\nstart = true\n");
        let found = available_orchestrations(Some(&c), Path::new("/tmp/repo"));
        assert_eq!(
            found.iter().filter(|o| o.default).count(),
            1,
            "exactly one entry may carry the marker: {found:?}"
        );
        assert!(
            found[0].default && !found[1].default,
            "and it is the first: {found:?}"
        );
    }

    /// No config at all: only `single`, and the text says so rather than leaving
    /// the agent to infer it from an empty list.
    #[test]
    fn available_targets_without_config_offer_single_only() {
        let found = available_orchestrations(None, Path::new("/tmp/repo"));
        assert!(found.is_empty());
        let rendered = render_available_targets(&found);
        assert!(rendered.contains("--single"));
        assert!(
            rendered.contains("No orchestrations are defined"),
            "the empty case must state the situation:\n{rendered}"
        );
    }

    fn dispatcher(command: &str, agent_type: Option<crate::event::AgentType>) -> DispatcherLaunch {
        DispatcherLaunch {
            command: command.to_string(),
            agent_type,
            shell: None,
        }
    }

    fn inherited(
        agent_type: Option<crate::event::AgentType>,
        shell: Option<&str>,
    ) -> Option<crate::spawn::InheritedLaunch> {
        Some(crate::spawn::InheritedLaunch {
            agent_type,
            shell: shell.map(str::to_string),
        })
    }

    /// Issue #1602: a single unit runs its dispatcher's configured command, as
    /// the dispatcher's agent and under the dispatcher's shell, ahead of
    /// `default_command` and `claude`.
    ///
    /// Reported from real use: a dispatcher started as `devbox run agent` got
    /// every `--single` unit as bare `claude` under the daemon's environment,
    /// outside devbox, so the unit's builds failed on a missing `pkg-config`.
    #[test]
    fn a_single_unit_runs_its_dispatchers_command_as_its_dispatchers_agent() {
        use crate::event::AgentType;
        assert_eq!(
            resolve_single_unit_launch(
                None,
                Some(&dispatcher("devbox run agent", Some(AgentType::ClaudeCode))),
                Some("opencode")
            ),
            SingleUnitLaunch {
                command: "devbox run agent".to_string(),
                inherited: inherited(Some(AgentType::ClaudeCode), None),
            },
            "the dispatcher's own command wins over default_command, and its type rides along"
        );
        // A non-Claude dispatcher gets units of its own agent type.
        assert_eq!(
            resolve_single_unit_launch(
                None,
                Some(&dispatcher("devbox run codex-big", Some(AgentType::Codex))),
                None
            )
            .inherited,
            inherited(Some(AgentType::Codex), None)
        );
        // The dispatcher's shell choice rides along too (Greptile, PR #1603):
        // `source` that works under its bash must not meet `/bin/sh` in the unit.
        let mut sourced = dispatcher("source ./env.sh && claude", None);
        sourced.shell = Some("/bin/bash".to_string());
        assert_eq!(
            resolve_single_unit_launch(None, Some(&sourced), None).inherited,
            inherited(None, Some("/bin/bash"))
        );
        // A dispatcher whose type nobody knows still passes its command on; the
        // spawn then derives the type from it, as it always did.
        assert_eq!(
            resolve_single_unit_launch(
                None,
                Some(&dispatcher("  ./my-agent  ", None)),
                Some("opencode")
            ),
            SingleUnitLaunch {
                command: "./my-agent".to_string(),
                inherited: inherited(None, None),
            }
        );
    }

    /// Issue #1602's controls: with no dispatching pane (the scheduler), a
    /// dispatcher whose command is blank, or one whose command only opens an
    /// interactive shell, the unit falls back exactly as before —
    /// `default_command`, then `claude` — and inherits nothing.
    #[test]
    fn a_single_unit_without_a_dispatcher_command_falls_back_to_default_then_claude() {
        use crate::event::AgentType;
        let claude = crate::agent_registry::CLAUDE_CODE
            .default_command
            .unwrap_or("claude")
            .to_string();
        let fallback = |command: &str| SingleUnitLaunch {
            command: command.to_string(),
            inherited: None,
        };
        assert_eq!(
            resolve_single_unit_launch(None, None, Some("opencode")),
            fallback("opencode")
        );
        assert_eq!(
            resolve_single_unit_launch(None, None, None),
            fallback(&claude)
        );
        assert_eq!(
            resolve_single_unit_launch(
                None,
                Some(&dispatcher("   ", Some(AgentType::Codex))),
                None
            ),
            fallback(&claude),
            "a blank dispatcher command must not carry its type onto the fallback"
        );
        // Qodo, PR #1603: a dispatcher that is a shell the user started Claude
        // in by hand. Its hooks say Claude Code, but its command is the shell —
        // inheriting it would type the task into a bare shell and run it.
        for shell in [
            "bash",
            "/bin/zsh -l",
            "devbox shell",
            "nix develop",
            "nix-shell",
        ] {
            assert_eq!(
                resolve_single_unit_launch(
                    None,
                    Some(&dispatcher(shell, Some(AgentType::ClaudeCode))),
                    Some("opencode")
                ),
                fallback("opencode"),
                "{shell:?} only opens a shell, so the unit must fall back"
            );
        }
    }

    fn choice<'a>(command: Option<&'a str>, agent: Option<&'a str>) -> LaunchChoice<'a> {
        LaunchChoice { command, agent }
    }

    fn chosen(command: &str, agent_type: crate::event::AgentType) -> ChosenLaunch {
        ChosenLaunch {
            command: command.to_string(),
            agent_type,
        }
    }

    /// Issue #2172: what `--command` / `--agent` resolve to. Nothing chosen is
    /// nothing; a declared agent wins over what the command looks like; a
    /// command that names an agent's program needs no `--agent`; `--agent`
    /// alone runs that agent's default command.
    #[test]
    fn a_chosen_launch_resolves_to_a_command_and_the_agent_it_runs() {
        use crate::event::AgentType;
        assert_eq!(resolve_chosen_launch(LaunchChoice::default()), Ok(None));
        assert_eq!(
            resolve_chosen_launch(choice(Some("devbox run oc-big"), Some("opencode"))),
            Ok(Some(chosen("devbox run oc-big", AgentType::OpenCode))),
            "a launcher that hides its agent runs as the agent --agent names"
        );
        assert_eq!(
            resolve_chosen_launch(choice(Some("  opencode --model big  "), None)),
            Ok(Some(chosen("opencode --model big", AgentType::OpenCode))),
            "a command naming the agent's program needs no --agent, and is trimmed"
        );
        assert_eq!(
            resolve_chosen_launch(choice(Some("codex"), Some("claude"))),
            Ok(Some(chosen("codex", AgentType::ClaudeCode))),
            "the declaration wins over what the command looks like, as it does for a role"
        );
        for (name, agent_type) in [
            ("claude", AgentType::ClaudeCode),
            ("opencode", AgentType::OpenCode),
            ("pi", AgentType::Pi),
            ("codex", AgentType::Codex),
        ] {
            let expected = crate::agent_registry::spec(&agent_type)
                .default_command
                .expect("every shipped agent has a default command");
            assert_eq!(
                resolve_chosen_launch(choice(None, Some(name))),
                Ok(Some(chosen(expected, agent_type))),
                "--agent {name} alone runs that agent's default command"
            );
        }
    }

    /// Issue #2172: the mistakes a chosen launch is refused for, each with a
    /// message that says how to fix it.
    #[test]
    fn a_chosen_launch_is_refused_with_a_reason_the_caller_can_act_on() {
        let unknown = resolve_chosen_launch(choice(None, Some("opencod"))).unwrap_err();
        assert!(unknown.contains("'opencod'"), "{unknown}");
        for name in crate::agent_registry::declarable_agent_names() {
            assert!(unknown.contains(name), "{unknown} must list {name}");
        }
        let hidden = resolve_chosen_launch(choice(Some("devbox run oc-big"), None)).unwrap_err();
        assert!(
            hidden.contains("devbox run oc-big") && hidden.contains("--agent"),
            "a command that hides its agent must ask for --agent: {hidden}"
        );
        assert!(
            resolve_chosen_launch(choice(Some("   "), Some("opencode")))
                .unwrap_err()
                .contains("--command is empty")
        );
        assert!(
            resolve_chosen_launch(choice(Some("opencode"), Some(" ")))
                .unwrap_err()
                .contains("--agent is empty")
        );
        // Qodo, PR #2176: a shell is refused even when --agent names an agent,
        // since nothing in it would read the task.
        for shell in ["bash", "/bin/zsh -l", "devbox shell", "nix develop"] {
            for agent in [None, Some("claude")] {
                let refused = resolve_chosen_launch(choice(Some(shell), agent)).unwrap_err();
                assert!(
                    refused.contains("only opens a shell"),
                    "{shell:?} with {agent:?}: {refused}"
                );
            }
        }
        assert!(
            resolve_chosen_launch(choice(Some("bash -lc 'claude'"), Some("claude"))).is_ok(),
            "a shell that runs a command is not an interactive shell"
        );
        let long = "x".repeat(10_000);
        let bounded = resolve_chosen_launch(choice(None, Some(&long))).unwrap_err();
        assert!(
            bounded.len() < 1_000,
            "a refusal quotes a bounded stretch of the value: {} bytes",
            bounded.len()
        );
    }

    /// Issue #2172: the dispatch's own choice outranks every other step, the
    /// dispatcher's command included, and runs as the agent it named, under
    /// `/bin/sh` when it is a command line (as a role's command does) rather
    /// than under the dispatcher's shell.
    #[test]
    fn a_chosen_launch_outranks_the_dispatchers_command_and_every_fallback() {
        use crate::event::AgentType;
        let mut claude_dispatcher = dispatcher("devbox run agent", Some(AgentType::ClaudeCode));
        claude_dispatcher.shell = Some("/bin/bash".to_string());
        let pick = chosen("devbox run oc-big", AgentType::OpenCode);
        assert_eq!(
            resolve_single_unit_launch(Some(&pick), Some(&claude_dispatcher), Some("pi")),
            SingleUnitLaunch {
                command: "devbox run oc-big".to_string(),
                inherited: inherited(
                    Some(AgentType::OpenCode),
                    Some(&crate::platform::shell::fixed_command_shell("/bin/sh"))
                ),
            }
        );
        // One bare word is exec'd directly, so no shell is pinned for it.
        assert_eq!(
            resolve_single_unit_launch(Some(&chosen("codex", AgentType::Codex)), None, None),
            SingleUnitLaunch {
                command: "codex".to_string(),
                inherited: inherited(Some(AgentType::Codex), None),
            }
        );
        // Without a choice, the order below it is untouched.
        assert_eq!(
            resolve_single_unit_launch(None, Some(&claude_dispatcher), Some("pi")).command,
            "devbox run agent"
        );
    }

    /// Issue #2172: a chosen launch makes the dispatch single-agent, even
    /// where the repo's config would open an orchestration, and is refused
    /// beside an explicit orchestration rather than ignored. Without a choice
    /// the shape the caller sent is passed through untouched.
    #[test]
    fn a_chosen_launch_makes_the_dispatch_single_agent() {
        use crate::event::DispatchShape;
        let named = DispatchShape::Orchestration {
            name: Some("review".into()),
        };
        let default = DispatchShape::Orchestration { name: None };
        for shape in [
            None,
            Some(&DispatchShape::SingleAgent),
            Some(&named),
            Some(&default),
        ] {
            assert_eq!(
                shape_for_chosen_launch(false, shape),
                Ok(shape.cloned()),
                "no choice leaves {shape:?} as it was"
            );
        }
        assert_eq!(
            shape_for_chosen_launch(true, None),
            Ok(Some(DispatchShape::SingleAgent))
        );
        assert_eq!(
            shape_for_chosen_launch(true, Some(&DispatchShape::SingleAgent)),
            Ok(Some(DispatchShape::SingleAgent))
        );
        for shape in [&named, &default] {
            let refused = shape_for_chosen_launch(true, Some(shape)).unwrap_err();
            assert!(refused.contains("--single"), "{refused}");
        }
    }

    /// The interactive-shell test recognises a shell given nothing to run, and
    /// lets through a shell that runs a script or a command, and launchers.
    #[test]
    fn opens_an_interactive_shell_only_for_a_shell_with_nothing_to_run() {
        for interactive in [
            "bash",
            "zsh -l",
            "/usr/bin/fish",
            "env FOO=1 bash -i",
            "pwsh -NoLogo",
            "cmd.exe",
            "devbox shell",
            "nix develop .#dev",
            "nix shell nixpkgs#hello",
            "nix-shell -p hello",
            "bash --rcfile /tmp/rc",
            "bash -o vi",
            "zsh +o nomatch -i",
        ] {
            assert!(opens_an_interactive_shell(interactive), "{interactive:?}");
        }
        for runs in [
            "devbox run agent",
            "claude",
            "sh /tmp/launcher.sh",
            "bash -lc 'devbox run agent'",
            "zsh ./agent.zsh",
            "pwsh -Command claude",
            "cmd /c claude",
            "nix develop -c claude",
            "nix-shell --run claude",
            "FOO=1 claude --model opus",
            "bash --rcfile /tmp/rc ./agent.sh",
            "bash /opt/launch-agent.sh",
        ] {
            assert!(!opens_an_interactive_shell(runs), "{runs:?}");
        }
    }

    /// PRD #2662 M9g: a deck on a machine starts nothing for a dispatch that
    /// names a repository, a size or an image.
    #[tokio::test]
    async fn a_machine_deck_refuses_a_repository_a_size_and_an_image() {
        let (event_tx, _) = tokio::sync::broadcast::channel(4);
        let ctx = DispatchContext {
            caller_work: None,
            working_dir: PathBuf::from("/nowhere"),
            registry: Arc::new(AgentPtyRegistry::new()),
            event_tx,
            worktrees: new_worktree_registry(),
            default_command: None,
            state: None,
            caller: None,
        };
        let signal = |repository: Option<&str>, cpu: Option<&str>| crate::event::DispatchSignal {
            pane_id: "p".into(),
            name: "unit".into(),
            task: None,
            shape: None,
            token: None,
            command: None,
            agent: None,
            dir: None,
            repository: repository.map(|url| crate::substrate::repository::RepositorySource {
                url: url.into(),
                ..Default::default()
            }),
            size: cpu.map(|cpu| crate::substrate::settings::SizeSettings {
                cpu: Some(cpu.into()),
                ..Default::default()
            }),
            timestamp: chrono::Utc::now(),
        };
        let url = "https://github.com/acme/widgets";
        let mut image = signal(None, None);
        image.size = Some(crate::substrate::settings::SizeSettings {
            image: Some(format!("tools@sha256:{}", "1a2b3c4d".repeat(8))),
            ..Default::default()
        });
        for asks in [signal(Some(url), None), signal(None, Some("4")), image] {
            let answer = handle_signal(&ctx, &asks).await;
            assert!(!answer.success);
            let why = crate::substrate::repository::ONLY_ON_A_CLUSTER_DECK;
            assert_eq!(answer.message, format!("dispatch: {why}"));
        }
    }

    /// Greptile and Qodo, PR #1603: a command naming anything by a relative
    /// path is recognised, so it is not handed on from a dispatcher started
    /// below the repository root.
    #[test]
    fn names_a_relative_path_wherever_the_command_names_one() {
        for relative in [
            "./agent.sh",
            "../bin/agent",
            "tools/agent --x",
            "FOO=1 ./agent",
            "sh ./agent.sh",
            "bash tools/agent.sh",
            "devbox run ./agent",
            "claude --settings=./settings.json",
            "CONF=../agent.toml claude",
        ] {
            assert!(names_a_relative_path(relative), "{relative:?}");
        }
        for not in [
            "claude",
            "devbox run agent",
            "/opt/agent",
            "~/bin/agent",
            "$HOME/agent",
            "sh /opt/launch.sh",
            "agent --endpoint https://example.com/v1",
        ] {
            assert!(!names_a_relative_path(not), "{not:?}");
        }
    }

    /// A single-agent dispatch must run an AGENT, never `$SHELL`.
    ///
    /// `SpawnRequest.command: None` means `$SHELL` in the spawn path, so the
    /// original `None` started a shell and typed the `--task` prompt into a bash
    /// prompt. Reported from real use once `--single` made that branch reachable in
    /// a repo that defines `[[orchestrations]]`; it was already reachable in any
    /// repo without them.
    #[test]
    fn single_agent_dispatch_resolves_an_agent_command_never_a_shell() {
        // Configured command wins, whitespace-trimmed.
        assert_eq!(resolve_single_agent_command(Some("opencode")), "opencode");
        assert_eq!(resolve_single_agent_command(Some("  claude  ")), "claude");

        // Unset / blank falls back to a real agent, NOT an empty string (which the
        // spawn path would read as `$SHELL`).
        for blank in [None, Some(""), Some("   ")] {
            let resolved = resolve_single_agent_command(blank);
            assert!(
                !resolved.trim().is_empty(),
                "a blank default_command must still resolve to an agent, got {resolved:?}"
            );
            assert_eq!(
                resolved,
                crate::agent_registry::CLAUDE_CODE
                    .default_command
                    .unwrap_or("claude"),
                "the fallback must match what the new-pane form uses for a blank Command"
            );
        }
    }

    /// The listing must distinguish "unknown pane", "broken config" and "genuinely
    /// none". Collapsing any of them into the empty listing makes the agent report a
    /// claim about a repo nobody looked at — the same dishonesty as reading a parse
    /// error as "no orchestrations".
    #[test]
    fn list_targets_distinguishes_unknown_pane_broken_config_and_genuinely_none() {
        // Unknown pane: explicit, and NOT phrased as "no orchestrations".
        let unknown = list_targets_response(None);
        assert!(
            unknown.error.is_some(),
            "unknown cwd must be an error state"
        );
        assert!(unknown.orchestrations.is_empty());
        assert!(
            !unknown
                .rendered
                .contains("No orchestrations are defined here"),
            "must not claim the repo has none:\n{}",
            unknown.rendered
        );

        // Genuinely none: no config file at all.
        let tmp = crate::test_temp::tempdir().unwrap();
        let none = list_targets_response(Some(tmp.path()));
        assert!(none.error.is_none(), "an absent config is not an error");
        assert!(none.rendered.contains("No orchestrations are defined here"));

        // Broken config: named, and flagged as an error.
        let bad = crate::test_temp::tempdir().unwrap();
        std::fs::write(
            bad.path().join(".dot-agent-deck.toml"),
            "[[orchestrations]]\nname = \"unterminated\n",
        )
        .unwrap();
        let broken = list_targets_response(Some(bad.path()));
        assert!(
            broken.error.is_some(),
            "an unparseable config must not read as 'no orchestrations':\n{}",
            broken.rendered
        );
        assert!(broken.rendered.contains(".dot-agent-deck.toml"));

        // Present and parseable: listed structurally as well as rendered.
        let good = crate::test_temp::tempdir().unwrap();
        std::fs::write(
            good.path().join(".dot-agent-deck.toml"),
            "[[orchestrations]]\nname = \"digest\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
             [[orchestrations.roles]]\nname = \"worker\"\ncommand = \"sh\"\n",
        )
        .unwrap();
        let ok = list_targets_response(Some(good.path()));
        assert!(ok.error.is_none());
        assert_eq!(ok.orchestrations.len(), 1);
        assert_eq!(ok.orchestrations[0].name, "digest");
        assert_eq!(ok.orchestrations[0].roles, 2);
    }

    /// PRD #220 M2.3: a `--single` dispatch must TELL its unit to report back.
    ///
    /// The PRD records the gap as "`--single` emits no completion signal at all":
    /// a single agent gets no orchestrator template, so it is never told that
    /// `work-done --done` exists or that anyone is waiting on it. However well the
    /// daemon's return edge resolves, half the dispatch shapes had nothing to
    /// resolve — which is why the retention half alone would have shipped exactly
    /// the working-for-orchestrations, silent-for-single dispatcher decision C
    /// exists to prevent.
    ///
    /// A pure composer test rather than a spawned one: the single-agent prompt is
    /// delivered into a PTY and never written to disk, so there is no artefact to
    /// assert on the way the orchestration test asserts on
    /// `orchestrator-context-<id>.md`. `dispatch/return/003` covers the same
    /// instruction arriving at a real dispatched unit end to end.
    #[test]
    fn a_single_dispatch_prompt_tells_the_unit_to_report_when_it_finishes() {
        let bin = crate::platform::paths::binary_name();
        let prompt = dispatch_prompt(
            "Verify PR #232 and report back.",
            &crate::spawn::SpawnTarget::SingleAgent {
                command: None,
                inherited: None,
            },
            ".dot-agent-deck/dispatch-report-verify-pr-99990000.md",
            None,
        );

        assert!(
            prompt.starts_with("Verify PR #232 and report back."),
            "the caller's own task must stay the first thing the agent reads:\n{prompt}"
        );
        assert!(
            prompt.contains(&format!("{bin} work-done --done")),
            "a dispatched single agent must be told how to signal terminal \
             completion, or the return edge has nothing to fire on:\n{prompt}"
        );
        assert!(
            prompt.contains("--task-file"),
            "the file form must be offered first — a shell-rewritten `--task` \
             reports success with the words missing:\n{prompt}"
        );
        assert!(
            prompt.contains("dispatched you"),
            "the unit must know the report goes to the agent that dispatched it, \
             not into a log nobody reads:\n{prompt}"
        );
        // PRD #220 Phase 2 review (finding A2): the daemon's literal path rides
        // into the prompt, and no placeholder is left for the model to fill in.
        assert!(
            prompt.contains("'.dot-agent-deck/dispatch-report-verify-pr-99990000.md'"),
            "the generated report path must reach the unit as a literal:\n{prompt}"
        );
        assert!(
            !prompt.contains("<slug>"),
            "no filename placeholder may survive — a slug the model invents is a slug \
             nothing validates:\n{prompt}"
        );

        // `dispatch/return/006` (lane 2): a Haiku unit given a short task
        // answered it in its own conversation and ended its turn without
        // reporting, with the completion instructions further down its
        // prompt. The completion step is now part of the task: the paragraph
        // right after the task says the task ends with the report, names the
        // exact command, and says a chat answer alone reaches no one.
        let task = "Find the sentinel file and report its full filename.";
        let report = ".dot-agent-deck/dispatch-report-probe-99990002.md";
        let composed = dispatch_prompt(
            task,
            &crate::spawn::SpawnTarget::SingleAgent {
                command: None,
                inherited: None,
            },
            report,
            None,
        );
        assert!(composed.starts_with(task), "{composed}");
        let next = composed[task.len()..]
            .trim_start()
            .split("\n\n")
            .next()
            .unwrap_or_default()
            .to_string();
        assert!(
            next.contains(&format!("{bin} work-done --done --task-file '{report}'")),
            "the paragraph after the task names the exact completion command:\n{next}"
        );
        assert!(
            next.contains("reaches no one"),
            "and says an answer in the conversation alone reaches no one:\n{next}"
        );
    }

    /// Issue #550: a dispatched unit works in a worktree `dispatch` cut for it,
    /// so anything it leaves there goes when the worktree does. The report
    /// above does not care — its contents travel back over the wire and the
    /// file is deleted — but a LARGER artifact does, and the return edge carries
    /// bounded text rather than files.
    ///
    /// Asserted as a literal path, never a variable name: an agent's
    /// file-writing tool does not go through a shell, so `$SOME_VAR/out.txt`
    /// makes a directory called `$SOME_VAR`. That is the whole reason this is
    /// interpolated instead of exported.
    #[test]
    fn a_single_dispatch_prompt_names_the_main_checkout_as_a_literal_path() {
        let prompt = dispatch_prompt(
            "Verify PR #232 and report back.",
            &crate::spawn::SpawnTarget::SingleAgent {
                command: None,
                inherited: None,
            },
            ".dot-agent-deck/dispatch-report-verify-pr-99990000.md",
            Some(std::path::Path::new("/home/dev/myproject")),
        );

        assert!(
            prompt.contains("/home/dev/myproject"),
            "the unit must be handed the path itself:\n{prompt}"
        );
        assert!(
            prompt.contains("linked git worktree"),
            "and told why it matters, or it has no reason to use it:\n{prompt}"
        );
    }

    /// Fail-closed, and the reason it matters more here than most places: a
    /// unit told the WRONG durable location writes there and nobody notices.
    /// `None` — an unresolvable repository — omits the paragraph rather than
    /// guessing, exactly as `worktree_owner::main_worktree_if_linked` fails
    /// closed upstream of it.
    #[test]
    fn a_single_dispatch_prompt_says_nothing_when_the_checkout_is_unresolvable() {
        let prompt = dispatch_prompt(
            "Verify PR #232 and report back.",
            &crate::spawn::SpawnTarget::SingleAgent {
                command: None,
                inherited: None,
            },
            ".dot-agent-deck/dispatch-report-verify-pr-99990000.md",
            None,
        );

        assert!(!prompt.contains("linked git worktree"));
        assert!(
            prompt.contains("work-done --done"),
            "the rest of the prompt is unaffected:\n{prompt}"
        );
    }

    /// PRD #220 Phase 2 review (finding A2): the generated report filename must
    /// stay inside `.dot-agent-deck/` for every name a caller can pass, because
    /// the unit is told to WRITE it and then DELETE it.
    #[test]
    fn the_generated_report_path_cannot_escape_its_directory() {
        for hostile in [
            "../../etc/passwd",
            "../../../root/.ssh/authorized_keys",
            "a/b/c",
            "..",
            "....//....//x",
            "",
            "///",
            "with space and $(echo hi)",
        ] {
            let path = dispatch_report_path(hostile, "1234abcd");
            let tail = path
                .strip_prefix(".dot-agent-deck/")
                .unwrap_or_else(|| panic!("{hostile:?} escaped the directory prefix: {path}"));
            assert!(
                !tail.contains('/') && !tail.contains('\\'),
                "{hostile:?} produced more than one path segment: {path}"
            );
            assert!(
                !path.contains(".."),
                "{hostile:?} left a parent-directory component: {path}"
            );
            assert!(
                path.ends_with("-1234abcd.md"),
                "{hostile:?} lost the nonce or the extension: {path}"
            );
        }
    }

    /// The filename must stay inside `NAME_MAX` no matter how long a caller's
    /// unit name is — a write that fails with `ENAMETOOLONG` loses the report as
    /// surely as a write outside the directory would.
    #[test]
    fn an_absurd_unit_name_cannot_blow_the_filename_limit() {
        let path = dispatch_report_path(&"\u{4e2d}".repeat(5000), "deadbeef");
        let name = path.strip_prefix(".dot-agent-deck/").expect("the prefix");
        assert!(
            name.len() < 255,
            "the generated filename must fit NAME_MAX, got {} bytes",
            name.len()
        );
    }

    /// Two dispatches must not be told to write — and then delete — the same
    /// path, so the nonce has to actually move.
    #[test]
    fn each_dispatch_gets_its_own_report_filename() {
        let first = dispatch_report_path("probe", &next_report_nonce());
        let second = dispatch_report_path("probe", &next_report_nonce());
        assert_ne!(
            first, second,
            "a repeated name must still yield distinct report paths"
        );
    }

    /// The orchestration half must NOT gain a second, differently-worded copy.
    ///
    /// `spawn` composes the orchestrator context around this prompt, and that
    /// context already ends with the `work-done --done` call. Appending another
    /// here would put two instructions in one pane that drift apart the moment
    /// either is edited.
    #[test]
    fn an_orchestration_dispatch_prompt_is_left_to_the_orchestrator_context() {
        use crate::project_config::{OrchestrationConfig, OrchestrationRoleConfig};
        let target = crate::spawn::SpawnTarget::Orchestration {
            name: "demo-orch".to_string(),
            roles: Vec::new(),
            config: Box::new(OrchestrationConfig {
                default: false,
                on_demand: false,
                branches: Default::default(),
                name: "demo-orch".to_string(),
                roles: vec![OrchestrationRoleConfig {
                    agent: None,
                    name: "orchestrator".to_string(),
                    command: "cat".to_string(),
                    start: true,
                    description: None,
                    prompt_template: None,
                    clear: true,
                    size: None,
                }],
            }),
        };

        assert_eq!(
            dispatch_prompt(
                "Verify PR #232 and report back.",
                &target,
                ".dot-agent-deck/dispatch-report-demo-orch-99990001.md",
                None,
            ),
            "Verify PR #232 and report back.",
            "an orchestration's task rides into the composed context verbatim"
        );
    }

    // Issue #2091: lane 1's shards select a test that exists only in the `e2e`
    // build by this module's name (`scripts/e2e-shard.sh`, linkage-check rule 19).
    #[cfg(feature = "e2e")]
    mod e2e_only {
        use super::*;

        /// An ORCHESTRATION dispatch must start the team WITH its delegation protocol.
        ///
        /// This is the defect reported from real use: the orchestration came up, its
        /// orchestrator received the task, and every worker sat idle — because the daemon
        /// spawn path never composed the orchestrator context that the interactive
        /// `Ctrl+n` path writes, so the orchestrator was never told it was one or how to
        /// `delegate`. Asserted on the CONTEXT FILE in the dispatched worktree, which is
        /// the artefact that was missing entirely.
        ///
        /// Roles run `cat` (alive on stdin, no LLM tokens), mirroring the `orch-deck`
        /// fixture.
        // Gated to the e2e tier: this spawns REAL PTYs, which puts it outside the
        // per-task fast gate and outside what a unit test is by any honest reading.
        #[tokio::test]
        async fn an_orchestration_dispatch_writes_the_delegation_protocol_and_the_task() {
            let tmp = crate::test_temp::tempdir().unwrap();
            let repo = tmp.path().join("repo");
            init_repo_in(tmp.path(), &repo);
            std::fs::write(
                repo.join(".dot-agent-deck.toml"),
                "[[orchestrations]]\nname = \"demo-orch\"\n\n\
                 [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
                 [[orchestrations.roles]]\nname = \"worker\"\ncommand = \"cat\"\ndescription = \"Does the work\"\n",
            )
            .unwrap();
            // The config must be COMMITTED: the shape is resolved from the caller's repo,
            // but the worktree the roles run in is a HEAD checkout.
            git_in(tmp.path(), &repo, &["add", "-A"]);
            git_in(tmp.path(), &repo, &["commit", "-qm", "add orchestration"]);
            // PRD #1885: a dispatched orchestration starts only when approved;
            // this test is about what the dispatch writes once it starts.
            crate::project_trust::approve_all_for_test(&repo);

            let (event_tx, _rx) = tokio::sync::broadcast::channel(64);
            let ctx = DispatchContext {
                caller_work: None,
                working_dir: repo.clone(),
                registry: Arc::new(AgentPtyRegistry::new()),
                event_tx,
                worktrees: new_worktree_registry(),
                default_command: None,
                // These unit tests assert on the worktree + spawn shape, not on
                // delegate routing (`orchestration/dispatch/001` owns that).
                state: None,
                // No live caller to report back to: these tests assert on the
                // worktree/spawn result, and PRD #220's return edge is covered by
                // `dispatch/return/*` end to end.
                caller: None,
            };

            let result = handle_dispatch(
                &ctx,
                "team-unit",
                "Verify PR #232 and report back.",
                Some(&crate::event::DispatchShape::Orchestration { name: None }),
                LaunchChoice::default(),
            )
            .await;

            let worktree = result.worktree_dir.clone();
            // Reclaim the sibling worktree regardless of the assertions below.
            struct Guard(std::path::PathBuf);
            impl Drop for Guard {
                fn drop(&mut self) {
                    let _ = std::fs::remove_dir_all(&self.0);
                }
            }
            let _guard = Guard(worktree.clone());

            assert!(
                result.success,
                "the orchestration dispatch should succeed, got: {}",
                result.message
            );
            assert!(
                result.message.contains("orchestration"),
                "the reported shape must say orchestration, got: {}",
                result.message
            );
            // PRD #1589: the reply names the branch the unit works on, which is what
            // `/issue-queue` records per unit for its `close --all` ledger.
            assert!(
                result.message.contains(&format!(
                    "in {} on branch agent/dispatch-team-unit",
                    worktree.display()
                )),
                "the success reply must name the worktree and its branch, got: {}",
                result.message
            );

            // Issue #1233: the orchestration's own per-publish file.
            let context = std::fs::read_dir(worktree.join(".dot-agent-deck"))
                .expect("list the dispatched worktree's .dot-agent-deck")
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .find(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| {
                            name.starts_with(crate::orchestrator_context::CONTEXT_FILE_PREFIX)
                                && name.ends_with(".md")
                        })
                })
                .expect("the dispatched orchestration must publish its own context file");
            let content = std::fs::read_to_string(&context).unwrap_or_else(|e| {
                panic!(
                    "the dispatched orchestration must get a context file at {} \
                     (its absence is exactly why workers sat idle): {e}",
                    context.display()
                )
            });
            assert!(
                content.contains("Delegation protocol"),
                "the orchestrator must be told HOW to delegate:\n{content}"
            );
            assert!(
                content.contains("worker") && content.contains("Does the work"),
                "the orchestrator must be told WHICH agents exist:\n{content}"
            );
            assert!(
                content.contains("## Your task") && content.contains("Verify PR #232"),
                "the caller's task must ride inside the context file:\n{content}"
            );
            // Issue #703, on the real dispatch path rather than on the composer
            // alone: nobody is WATCHING a dispatched pane, so the composed file must
            // say so — otherwise a coordinator inheriting an interactive template's
            // "STOP and wait for explicit approval" step parks its whole team for the
            // life of the run, silently — and must say which half wins when that
            // template and this task disagree. PRD #220 Phase 2's return edge does
            // not soften this: it fires once, at terminal completion, which a parked
            // coordinator never reaches.
            assert!(
                content.contains("## Unattended run")
                    && content.contains("nobody has been asked to watch this pane"),
                "a dispatched orchestration must be told it is unattended:\n{content}"
            );
            assert!(
                content.contains("## Task precedence") && content.contains("WHEN to stop"),
                "the composed file must arbitrate between the template and the task:\n{content}"
            );
        }

        /// PRD #468: an orchestration dispatched with `--dir` starts in that
        /// existing directory, from that directory's config (uncommitted, so
        /// only the live directory has it), and creates and records nothing:
        /// no sibling worktree, no branch, no entry for any close to remove.
        /// While its roles still run there, a second `--dir` dispatch into the
        /// same directory is refused by the interlock and starts nothing.
        ///
        /// Roles run `cat`, like the test above; spawning real PTYs is why
        /// this sits in the e2e tier.
        #[tokio::test]
        async fn a_dir_orchestration_starts_in_the_existing_directory_and_owns_nothing() {
            let tmp = crate::test_temp::tempdir().unwrap();
            let repo = tmp.path().join("repo");
            init_repo_in(tmp.path(), &repo);
            let target = tmp.path().join("continuation");
            init_repo_in(tmp.path(), &target);
            git_in(
                tmp.path(),
                &target,
                &["checkout", "-qb", "feature/analysis"],
            );
            std::fs::write(
                target.join(".dot-agent-deck.toml"),
                "[[orchestrations]]\nname = \"continue-team\"\n\n\
                 [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
                 [[orchestrations.roles]]\nname = \"worker\"\ncommand = \"cat\"\ndescription = \"Does the work\"\n",
            )
            .unwrap();
            std::fs::write(target.join("brief-a1b2.md"), "the analysis so far").unwrap();
            crate::project_trust::approve_all_for_test(&target);

            let registry = Arc::new(AgentPtyRegistry::new());
            let (event_tx, _rx) = tokio::sync::broadcast::channel(64);
            let ctx = DispatchContext {
                caller_work: None,
                working_dir: repo.clone(),
                registry: registry.clone(),
                event_tx,
                worktrees: new_worktree_registry(),
                default_command: None,
                state: None,
                caller: None,
            };
            let target_arg = std::fs::canonicalize(&target)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let result = handle_dispatch_at(
                &ctx,
                "continue",
                "Implement what brief-a1b2.md concludes.",
                Some(&crate::event::DispatchShape::Orchestration { name: None }),
                LaunchChoice::default(),
                Some(&target_arg),
            )
            .await;
            let second = handle_dispatch_at(
                &ctx,
                "continue-again",
                "task",
                Some(&crate::event::DispatchShape::Orchestration { name: None }),
                LaunchChoice::default(),
                Some(&target_arg),
            )
            .await;
            let records_after_second = registry.agent_records().len();
            registry.shutdown_all();

            assert!(
                result.success,
                "the --dir dispatch must start: {}",
                result.message
            );
            assert_eq!(result.worktree_dir, Path::new(&target_arg));
            assert!(
                result.message.starts_with(SPAWNED_OPENING)
                    && result.message.contains("orchestration 'continue-team'")
                    && result.message.contains(&format!(
                        "in {} on branch feature/analysis (an existing directory",
                        shown(Path::new(&target_arg))
                    )),
                "the reply names the directory, its branch and that it is an existing one: {}",
                result.message
            );
            assert!(
                !result.message.contains("cut from"),
                "a --dir unit was cut from nothing: {}",
                result.message
            );
            let context_dir = target.join(".dot-agent-deck");
            let has_context = std::fs::read_dir(&context_dir)
                .expect("the orchestration wrote into the target's .dot-agent-deck")
                .filter_map(Result::ok)
                .any(|entry| {
                    entry.file_name().to_str().is_some_and(|name| {
                        name.starts_with(crate::orchestrator_context::CONTEXT_FILE_PREFIX)
                    })
                });
            assert!(
                has_context,
                "the orchestrator context is published in the target"
            );
            assert!(
                ctx.worktrees.lock().unwrap().is_empty(),
                "a --dir dispatch records nothing for removal"
            );
            assert!(
                !derive_dispatch_paths(&repo, "continue")
                    .worktree_dir
                    .exists(),
                "and creates no sibling worktree"
            );
            assert!(!branch_exists(tmp.path(), &repo, "agent/dispatch-continue"));
            assert!(target.join("brief-a1b2.md").exists());

            assert!(
                !second.success,
                "a second unit into a directory the first still runs in must be refused: {}",
                second.message
            );
            assert!(
                second
                    .message
                    .contains("already holds a live agent's coordination files")
                    && second.message.contains(&target_arg),
                "{}",
                second.message
            );
            assert_eq!(
                records_after_second, 2,
                "the refused dispatch started nothing beside the first one's two roles"
            );
        }
    }

    /// Issue #1065 — the other half of the test above, at the same altitude: the
    /// context CANNOT be published, so the dispatch must be REFUSED rather than
    /// quietly starting the team with the orchestrator holding the bare task.
    ///
    /// The test above pins the happy path — the context file lands in the
    /// worktree carrying the template, the agent list, the delegation protocol
    /// and the task. Nothing pinned what happens when the publish fails, and
    /// what happened was: one `warn!`, then six agents whose orchestrator had
    /// been told none of it. Five sat idle while the first implemented the whole
    /// PRD solo, and the pane labels, role cards and `daemon status` were
    /// indistinguishable from a working team throughout. Measured twice on PRD
    /// #742.
    ///
    /// **The trigger is deliberately NOT the mode-0775 condition the field
    /// report hit** (issue #1047, and the tracked `.dot-agent-deck` files of
    /// #329 §2 that produce it in a dispatch worktree). Those are being fixed
    /// separately, and a test keyed to them would stop reproducing the moment
    /// they land while proving nothing about the fallback — which stays
    /// reachable through every other `ContextPublishError`. A committed
    /// `.dot-agent-deck` SYMLINK is checked out into the worktree by `git
    /// worktree add` and takes `open_context_dir`'s `O_NOFOLLOW` refusal, which
    /// lands before `refuse_a_writable_context_dir` — the mode check #1047 is
    /// about — is consulted at all.
    ///
    /// What this asserts beyond the refusal itself is that the refusal costs
    /// nothing: the context is composed BEFORE the role loop, so no role ever
    /// started, and the rollback reclaims the worktree and its branch — the
    /// dispatch name is free to retry once the operator fixes the directory.
    // Unix: `core.symlinks` and the `O_NOFOLLOW` refusal are both POSIX-shaped,
    // and the fast tier runs on Windows CI too, where git would check the entry
    // out as a plain file and the test would pass for a different reason.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dispatch_whose_coordinator_context_cannot_be_published_is_refused_not_degraded() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        std::fs::write(
            repo.join(".dot-agent-deck.toml"),
            "[[orchestrations]]\nname = \"refused-orch\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
             [[orchestrations.roles]]\nname = \"worker\"\ncommand = \"cat\"\ndescription = \"Does the work\"\n",
        )
        .unwrap();
        // PRD #1885: a dispatched orchestration starts only when approved; this
        // test is about the publish refusal behind that gate.
        crate::project_trust::approve_all_for_test(&repo);
        // The obstruction: `.dot-agent-deck` is a symlink in the committed tree,
        // so the worktree `git worktree add` cuts has one too, and the publish
        // refuses to write the coordinator context through it. Dangling on
        // purpose — `open_context_dir` refuses the final component by its own
        // `O_NOFOLLOW`, never by consulting the target.
        std::os::unix::fs::symlink("nowhere", repo.join(".dot-agent-deck"))
            .expect("plant the symlinked context dir");
        // The shape is resolved from the CALLER's repo, but the roles run in a
        // HEAD checkout, so both the config and the symlink have to be committed.
        git_in(tmp.path(), &repo, &["add", "-A"]);
        git_in(
            tmp.path(),
            &repo,
            &[
                "commit",
                "-qm",
                "add orchestration and a symlinked context dir",
            ],
        );

        let (event_tx, _rx) = tokio::sync::broadcast::channel(64);
        let state: crate::state::SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let ctx = DispatchContext {
            caller_work: None,
            working_dir: repo.clone(),
            registry: Arc::new(AgentPtyRegistry::new()),
            event_tx,
            worktrees: new_worktree_registry(),
            default_command: None,
            state: Some(state.clone()),
            // No live caller to report back to — see the sibling tests.
            caller: None,
        };

        let result = handle_dispatch(
            &ctx,
            "refused-unit",
            "Implement PRD #742 end to end.",
            Some(&crate::event::DispatchShape::Orchestration { name: None }),
            LaunchChoice::default(),
        )
        .await;

        // Reclaim the sibling worktree regardless of the assertions below.
        struct Guard(std::path::PathBuf, Arc<AgentPtyRegistry>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.1.shutdown_all();
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _guard = Guard(result.worktree_dir.clone(), ctx.registry.clone());

        assert!(
            !result.success,
            "an unpublishable coordinator context must fail the dispatch, not degrade it: {}",
            result.message
        );
        // The dispatcher relays this message to the user verbatim, and for a
        // fire-and-forget dispatch it is the only return edge there is — so it
        // has to say both that the orchestration was refused and what to fix.
        assert!(
            result
                .message
                .contains("refused to start the orchestration"),
            "the reply must say the orchestration was refused: {}",
            result.message
        );
        assert!(
            result.message.contains(".dot-agent-deck") && result.message.contains("symlink"),
            "…and name the obstruction the operator has to clear: {}",
            result.message
        );

        // Nothing was started, and nothing is left to clean up by hand. This is
        // stronger than the #600 teardown the sibling test asserts: the context
        // is composed before the role loop, so no role was ever forked.
        let live = ctx.registry.agent_records();
        assert!(
            live.is_empty(),
            "a refused dispatch must start no role at all; found {} live: {:?}",
            live.len(),
            live.iter()
                .map(|r| (r.display_name.clone(), r.cwd.clone()))
                .collect::<Vec<_>>()
        );
        let guard = state.read().await;
        assert!(
            guard.pane_role_map.is_empty() && guard.orchestrator_pane_ids.is_empty(),
            "…and register nothing: roles {:?}, orchestrators {:?}",
            guard.pane_role_map,
            guard.orchestrator_pane_ids
        );
        drop(guard);

        // …so the rollback reclaims the tree and the branch, and the dispatch
        // name is free to retry the moment the operator fixes the directory.
        assert!(
            !result.worktree_dir.exists(),
            "with nothing live in it, the worktree must be reclaimed"
        );
        assert!(
            !branch_exists(tmp.path(), &repo, "agent/dispatch-refused-unit"),
            "…and its branch deleted, so the name is not wedged"
        );
    }

    /// Issues #575 and #600 — the partial-orchestration dispatch, at the altitude
    /// the user meets it: one role's command is wrong, the dispatch reports
    /// failure, and the roles that DID start are left running as orphans in a
    /// directory the rollback then deletes underneath them.
    ///
    /// Roles 0 and 1 run `cat` (alive on stdin, no LLM tokens); role 2 is an
    /// unresolvable absolute path, which is the cheapest way to make exactly one
    /// later role fail. Three roles rather than two so the failure is genuinely
    /// "a later role", with more than one survivor behind it.
    ///
    /// Pre-fix RED on the orphan assertions: `spawn` `?`s out of its role loop, so
    /// the two `cat` children stay live in the registry with no `SpawnHandle` for
    /// the caller to close them with (#600), while `handle_dispatch`'s rollback
    /// force-removes the worktree those children are rooted in (#575).
    // `cat` as the stand-in role, and POSIX spawn/termination semantics: the
    // fast tier runs on Windows CI too, where a bare `cat` fails to exec and
    // would turn "a LATER role failed" into "the first role failed" — the test
    // would still pass, for none of the reasons it exists.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_partial_orchestration_dispatch_leaves_no_orphans_and_no_deleted_cwd() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        std::fs::write(
            repo.join(".dot-agent-deck.toml"),
            "[[orchestrations]]\nname = \"partial-orch\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
             [[orchestrations.roles]]\nname = \"worker-one\"\ncommand = \"cat\"\n\n\
             [[orchestrations.roles]]\nname = \"worker-two\"\n\
             command = \"/nonexistent/dot-agent-deck-575\"\n",
        )
        .unwrap();
        // The shape is resolved from the CALLER's repo, but the roles run in a HEAD
        // checkout, so the config has to be committed.
        git_in(tmp.path(), &repo, &["add", "-A"]);
        git_in(tmp.path(), &repo, &["commit", "-qm", "add orchestration"]);

        let (event_tx, _rx) = tokio::sync::broadcast::channel(64);
        let state: crate::state::SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let ctx = DispatchContext {
            caller_work: None,
            working_dir: repo.clone(),
            registry: Arc::new(AgentPtyRegistry::new()),
            event_tx,
            worktrees: new_worktree_registry(),
            default_command: None,
            state: Some(state.clone()),
            // No live caller to report back to — see the sibling tests.
            caller: None,
        };

        let result = handle_dispatch(
            &ctx,
            "partial-unit",
            "Verify the partial-spawn rollback.",
            Some(&crate::event::DispatchShape::Orchestration { name: None }),
            LaunchChoice::default(),
        )
        .await;

        // Reclaim the sibling worktree regardless of the assertions below.
        struct Guard(std::path::PathBuf, Arc<AgentPtyRegistry>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.1.shutdown_all();
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _guard = Guard(result.worktree_dir.clone(), ctx.registry.clone());

        assert!(
            !result.success,
            "precondition: role 2 cannot be exec'd, so the dispatch must fail: {}",
            result.message
        );

        // #600: nothing the failed dispatch started may outlive it. The caller got
        // no `SpawnHandle`, so anything still live here is unreachable by any
        // close path the user has.
        let live = ctx.registry.agent_records();
        assert!(
            live.is_empty(),
            "a failed dispatch must leave no live agents behind; found {} orphan(s): {:?}",
            live.len(),
            live.iter()
                .map(|r| (r.display_name.clone(), r.cwd.clone()))
                .collect::<Vec<_>>()
        );

        // …and no routing state for panes that no longer exist.
        let guard = state.read().await;
        assert!(
            guard.pane_role_map.is_empty(),
            "the rolled-back roles must leave no role-map entries: {:?}",
            guard.pane_role_map
        );
        assert!(
            guard.orchestrator_pane_ids.is_empty(),
            "…nor an orchestrator marker: {:?}",
            guard.orchestrator_pane_ids
        );
        drop(guard);

        // #575: the rollback may only reclaim the tree once nothing is rooted in
        // it — which, after the teardown above, is the case, so the slot is freed
        // exactly as it was for a spawn that never started an agent at all.
        assert!(
            !crate::worktree::worktree_still_in_use(
                &ctx.registry.agent_records(),
                &result.worktree_dir
            ),
            "no agent may still be rooted in the dispatched worktree"
        );
        assert!(
            !result.worktree_dir.exists(),
            "with nothing live in it, the worktree must still be reclaimed"
        );
        assert!(
            !branch_exists(tmp.path(), &repo, "agent/dispatch-partial-unit"),
            "…and its branch deleted, so the name is not wedged"
        );
    }

    /// Control for the test above (issue #575): the same rollback, on the case its
    /// original comment described CORRECTLY — the FIRST role fails, so no agent
    /// ever started and nothing is rooted in the tree. The worktree and its branch
    /// must still be reclaimed, exactly as before the guard existed.
    ///
    /// Without this, "the tree survived" would be indistinguishable from "the
    /// guard fires on every rollback", which would wedge every dispatch name after
    /// a typo'd command.
    // Unix for the same reason as its sibling above: on Windows the `cat` role
    // would fail too, so "nothing started" would hold by accident.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_rollback_with_nothing_started_still_reclaims_the_worktree_and_branch() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        std::fs::write(
            repo.join(".dot-agent-deck.toml"),
            "[[orchestrations]]\nname = \"doomed-orch\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\n\
             command = \"/nonexistent/dot-agent-deck-575-first\"\nstart = true\n\n\
             [[orchestrations.roles]]\nname = \"worker\"\ncommand = \"cat\"\n",
        )
        .unwrap();
        git_in(tmp.path(), &repo, &["add", "-A"]);
        git_in(tmp.path(), &repo, &["commit", "-qm", "add orchestration"]);

        let (event_tx, _rx) = tokio::sync::broadcast::channel(64);
        let ctx = DispatchContext {
            caller_work: None,
            working_dir: repo.clone(),
            registry: Arc::new(AgentPtyRegistry::new()),
            event_tx,
            worktrees: new_worktree_registry(),
            default_command: None,
            state: None,
            // No live caller to report back to: these tests assert on the
            // worktree/spawn result, and PRD #220's return edge is covered by
            // `dispatch/return/*` end to end.
            caller: None,
        };

        let result = handle_dispatch(
            &ctx,
            "doomed-unit",
            "This one never starts an agent at all.",
            Some(&crate::event::DispatchShape::Orchestration { name: None }),
            LaunchChoice::default(),
        )
        .await;

        assert!(!result.success, "precondition: role 0 cannot be exec'd");
        assert!(
            ctx.registry.agent_records().is_empty(),
            "precondition: no role started, so nothing can be rooted in the tree"
        );
        assert!(
            !result.worktree_dir.exists(),
            "a rollback with nothing rooted in the tree must still remove it: {}",
            result.message
        );
        assert!(
            !branch_exists(tmp.path(), &repo, "agent/dispatch-doomed-unit"),
            "…and delete its branch, so the name is reusable"
        );
        assert!(
            !result.message.contains("LEFT IN PLACE"),
            "the retention note must not fire when nothing is rooted in the tree: {}",
            result.message
        );
    }

    /// Issue #575 proper: the rollback guard, exercised with a LIVE agent actually
    /// rooted in the tree.
    ///
    /// Issue #600's teardown makes that state unreachable through `handle_dispatch`
    /// (the test above proves the partial spawn now tears itself down), so this
    /// pins the guard at its own seam — a survivor must cost a retained directory,
    /// never a deleted working directory. `cat` stands in for an agent: it holds
    /// the cwd open on stdin and costs no LLM tokens.
    // `cat` as the stand-in role, and POSIX spawn/termination semantics: the
    // fast tier runs on Windows CI too, where a bare `cat` fails to exec and
    // would turn "a LATER role failed" into "the first role failed" — the test
    // would still pass, for none of the reasons it exists.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_rollback_leaves_a_worktree_that_a_live_agent_is_rooted_in() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        let worktree_dir = repo.parent().unwrap().join("repo-dispatch-survivor");
        create_worktree(
            &repo,
            &worktree_dir,
            "agent/dispatch-survivor",
            Creator::dispatch("survivor"),
        )
        .await
        .unwrap();

        let registry = Arc::new(AgentPtyRegistry::new());
        let worktrees = new_worktree_registry();
        record_worktree(&worktrees, &worktree_dir, &repo);

        // A live PTY child whose cwd IS the dispatched worktree — the role that
        // spawned before a later one failed.
        registry
            .spawn_agent(crate::agent_pty::SpawnOptions {
                command: Some("cat"),
                cwd: Some(&worktree_dir.to_string_lossy()),
                display_name: Some("orchestrator"),
                ..Default::default()
            })
            .expect("spawn the surviving role");
        struct Guard(Arc<AgentPtyRegistry>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.shutdown_all();
            }
        }
        let _guard = Guard(registry.clone());

        let outcome = rollback_dispatched_worktree(
            &registry,
            &worktrees,
            &worktree_dir,
            &repo,
            "agent/dispatch-survivor",
        )
        .await;

        assert_eq!(
            outcome,
            RollbackOutcome::Retained { live: 1 },
            "a tree a live agent is rooted in must be retained, and the count reported"
        );
        assert!(
            worktree_dir.exists(),
            "the rollback must not delete the working directory of a live agent"
        );
        assert!(
            branch_exists(tmp.path(), &repo, "agent/dispatch-survivor"),
            "the branch is checked out in the retained tree, so it stays too"
        );
        // The registry entry is what the surviving agent's eventual tab close
        // finds the tree by. Dropping it here would strand the directory forever.
        assert!(
            worktrees.lock().unwrap().contains_key(&worktree_dir),
            "the worktree registry entry must survive so tab-close cleanup can still reclaim it"
        );

        // Control: once that agent is gone, the very same call reclaims the tree.
        registry.shutdown_all();
        let outcome = rollback_dispatched_worktree(
            &registry,
            &worktrees,
            &worktree_dir,
            &repo,
            "agent/dispatch-survivor",
        )
        .await;
        assert_eq!(
            outcome,
            RollbackOutcome::Reclaimed {
                branch_cleanup_failed: false
            },
            "with the agent gone the guard must stop firing"
        );
        assert!(!worktree_dir.exists());
        assert!(!branch_exists(tmp.path(), &repo, "agent/dispatch-survivor"));
    }

    /// Scenario: a dispatch's spawn failed, and an agent starts in its worktree
    /// while the rollback is between its check and the removal. The start is
    /// refused, or the worktree stays, and once the rollback is done nothing
    /// holds the folder. Two agents on their way there before the check keep the
    /// worktree, its branch and its record, and both are counted.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_rollback_never_removes_the_tree_under_an_agent_started_meanwhile() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        let worktree_dir = tmp.path().join("repo-dispatch-late");
        let branch = "agent/dispatch-late";
        create_worktree(&repo, &worktree_dir, branch, Creator::dispatch("late"))
            .await
            .unwrap();
        let registry = Arc::new(AgentPtyRegistry::new());
        let worktrees = new_worktree_registry();
        record_worktree(&worktrees, &worktree_dir, &repo);

        let (checked, go_on) = registry.pause_at_for_test("rollback-worktree-checked");
        let rollback = {
            let (registry, worktrees) = (registry.clone(), worktrees.clone());
            let (worktree_dir, repo) = (worktree_dir.clone(), repo.clone());
            tokio::spawn(async move {
                rollback_dispatched_worktree(&registry, &worktrees, &worktree_dir, &repo, branch)
                    .await
            })
        };
        checked.await.expect("the rollback has checked the tree");
        let started = registry.reserve_spawn_in_for_test(&worktree_dir);
        let _ = go_on.send(());
        let outcome = rollback.await.unwrap();
        assert!(
            started.is_err() || worktree_dir.exists(),
            "the worktree was removed under an agent started in it"
        );
        assert!(
            matches!(
                started,
                Err(crate::agent_pty::AgentPtyError::DirBeingRemoved(_))
            ),
            "{started:?}"
        );
        let branch_cleanup_failed = false;
        assert_eq!(
            outcome,
            RollbackOutcome::Reclaimed {
                branch_cleanup_failed
            }
        );
        assert!(!worktree_dir.exists());

        create_worktree(&repo, &worktree_dir, branch, Creator::dispatch("late"))
            .await
            .unwrap();
        record_worktree(&worktrees, &worktree_dir, &repo);
        let starting = registry
            .reserve_spawn_in_for_test(&worktree_dir)
            .expect("the hold ends with the rollback");
        let second = registry.reserve_spawn_in_for_test(&worktree_dir).unwrap();
        let outcome =
            rollback_dispatched_worktree(&registry, &worktrees, &worktree_dir, &repo, branch).await;
        assert_eq!(outcome, RollbackOutcome::Retained { live: 2 });
        assert!(worktree_dir.exists() && branch_exists(tmp.path(), &repo, branch));
        assert!(worktrees.lock().unwrap().contains_key(&worktree_dir));
        registry.release_spawn_for_test(&starting);
        registry.release_spawn_for_test(&second);
    }

    /// PR #2431 round 5: a single-agent dispatch `name`, with a caller and a
    /// work journal, held at the spawn's `seam` once its agent is up; this
    /// daemon's registry then shuts down, as a daemon stop drains it, and the
    /// dispatch goes on. Answers its result, the sandbox, the repository, and
    /// what a restarted daemon lists from the journal.
    ///
    /// Round 6: with `close_first`, the agent is closed as a person closes it,
    /// and the journal holds how its attempt ended, before the shutdown.
    #[cfg(unix)]
    async fn dispatch_cut_short_by_shutdown(
        name: &str,
        seam: &str,
        close_first: bool,
    ) -> (
        DispatchResult,
        tempfile::TempDir,
        PathBuf,
        crate::interrupted_work::InterruptedList,
    ) {
        use crate::deck_identity::DeckId;
        use crate::work_journal::{JournalOptions, WorkJournal, read_journal};

        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        let state_dir = tmp.path().join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        let home = PathBuf::from("/home/someone");
        let registry = Arc::new(AgentPtyRegistry::new());
        registry.work().install(
            WorkJournal::try_open_with(
                &state_dir,
                "run1",
                &DeckId::generate(),
                JournalOptions {
                    home: home.clone(),
                    ..JournalOptions::default()
                },
            )
            .unwrap(),
        );
        struct Guard(Arc<AgentPtyRegistry>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.shutdown_all();
            }
        }
        let _guard = Guard(registry.clone());
        let (event_tx, _keep) = tokio::sync::broadcast::channel(1024);
        let ctx = DispatchContext {
            caller_work: None,
            working_dir: repo.clone(),
            registry: registry.clone(),
            event_tx,
            worktrees: new_worktree_registry(),
            default_command: Some("sleep 30".to_string()),
            state: None,
            caller: Some(crate::dispatch_return::DispatchCaller {
                pane_id: "dispatcher".to_string(),
                agent_id: "dispatcher-agent".to_string(),
                unit_name: name.to_string(),
            }),
        };

        let (reached, release) = registry.pause_at_for_test(seam);
        let dispatch = {
            let name = name.to_string();
            tokio::spawn(async move {
                handle_dispatch(
                    &ctx,
                    &name,
                    "task",
                    Some(&crate::event::DispatchShape::SingleAgent),
                    LaunchChoice::default(),
                )
                .await
            })
        };
        reached.await.expect("the dispatch reaches the seam");
        if close_first {
            let records = registry.agent_records();
            assert_eq!(records.len(), 1, "precondition: the agent is up");
            let agent = records[0].id.clone();
            let closing = registry.clone();
            tokio::task::spawn_blocking(move || closing.close_agent(&agent))
                .await
                .unwrap()
                .expect("the agent closes");
            let journal = registry.work().journal().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                journal.flush();
                let ended = read_journal(&state_dir).unwrap().lines.iter().any(|line| {
                    matches!(line.event, crate::work_journal::Event::AttemptEnded { .. })
                });
                if ended {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the closed agent's attempt end is never recorded"
                );
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        }
        let draining = registry.clone();
        tokio::task::spawn_blocking(move || {
            draining.shutdown_all_graceful(std::time::Duration::ZERO);
        })
        .await
        .unwrap();
        release.send(()).unwrap();
        let result = dispatch.await.unwrap();

        let journal = registry.work().journal().unwrap();
        journal.flush();
        let read = read_journal(&state_dir).unwrap();
        let list = crate::interrupted_work::derive_with_home(
            &read,
            &crate::launch_records::LaunchRead::default(),
            |_| false,
            &[],
            &home,
        );
        (result, tmp, repo, list)
    }

    /// The assertions both shutdown windows share: the dispatch failed, its
    /// worktree and branch are kept, and the restarted daemon lists the unit
    /// as interrupted work naming that worktree.
    #[cfg(unix)]
    fn assert_kept_as_interrupted(
        name: &str,
        result: &DispatchResult,
        tmp: &tempfile::TempDir,
        repo: &Path,
        list: &crate::interrupted_work::InterruptedList,
    ) {
        assert!(!result.success, "{}", result.message);
        assert!(
            result.worktree_dir.is_dir(),
            "the unit's worktree must stay on disk: {}",
            result.message
        );
        assert!(
            result.message.contains("interrupted list"),
            "the answer says where the unit went: {}",
            result.message
        );
        let branch = format!("agent/dispatch-{name}");
        assert!(
            branch_exists(tmp.path(), repo, &branch),
            "its branch must stay too"
        );
        let worktree = std::fs::canonicalize(&result.worktree_dir).unwrap();
        let listed: Vec<_> = list
            .items
            .iter()
            .filter(|item| item.kind == crate::interrupted_work::ItemKind::Unit)
            .collect();
        assert_eq!(listed.len(), 1, "one interrupted unit: {list:?}");
        let listed_at = listed[0]
            .worktree
            .as_deref()
            .map(|w| std::fs::canonicalize(w).unwrap());
        assert_eq!(listed_at.as_deref(), Some(worktree.as_path()), "{list:?}");
        assert_eq!(listed[0].branch.as_deref(), Some(branch.as_str()));
    }

    /// Scenario: a dispatch's agent is running and its first prompt is not
    /// posted yet when the daemon stops; the stop drains the agent, so the
    /// post fails. The unit is kept, not rolled back: its worktree and branch
    /// stay, and a restarted daemon lists it as interrupted work.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_shutdown_before_the_first_prompt_keeps_the_unit_as_interrupted_work() {
        let name = "cut-at-seed";
        let (result, tmp, repo, list) =
            dispatch_cut_short_by_shutdown(name, crate::spawn::PAUSE_DISPATCH_SEED, false).await;
        assert_kept_as_interrupted(name, &result, &tmp, &repo, &list);
    }

    /// Scenario (issue #2835, journal/restore/289): a restored dispatcher
    /// whose kind its launch record did not keep dispatches a unit, and the
    /// daemon stops before the unit's first prompt is posted. By then the
    /// dispatcher is already a dispatcher, on its record and in its launch
    /// record, so the stop that drains it cannot leave the kind unsaved.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_marked_dispatcher_is_settled_before_its_units_first_prompt() {
        use crate::authoring_seeds::AuthoringKind;
        use crate::deck_identity::DeckId;
        use crate::work_journal::{JournalOptions, WorkJournal};

        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        let state_dir = tmp.path().join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        let registry = Arc::new(AgentPtyRegistry::new());
        registry.work().install(
            WorkJournal::try_open_with(
                &state_dir,
                "run1",
                &DeckId::generate(),
                JournalOptions {
                    home: PathBuf::from("/home/someone"),
                    ..JournalOptions::default()
                },
            )
            .unwrap(),
        );
        struct Guard(Arc<AgentPtyRegistry>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.shutdown_all();
            }
        }
        let _guard = Guard(registry.clone());
        let dispatcher = registry
            .spawn_agent(crate::agent_pty::SpawnOptions {
                command: Some("cat"),
                display_name: Some("restored dispatcher"),
                env: vec![(
                    crate::agent_pty::DOT_AGENT_DECK_PANE_ID.to_string(),
                    "disp-pane".to_string(),
                )],
                ..crate::agent_pty::SpawnOptions::default()
            })
            .expect("spawn the dispatcher");
        registry.note_authoring_kind_unrecorded(&dispatcher);
        assert_eq!(
            registry
                .agent_record_any(&dispatcher)
                .unwrap()
                .authoring_kind,
            None,
            "control: no unit names it yet"
        );
        let (event_tx, _keep) = tokio::sync::broadcast::channel(1024);
        let ctx = DispatchContext {
            caller_work: None,
            working_dir: repo.clone(),
            registry: registry.clone(),
            event_tx,
            worktrees: new_worktree_registry(),
            default_command: Some("sleep 30".to_string()),
            state: None,
            caller: Some(crate::dispatch_return::DispatchCaller {
                pane_id: "disp-pane".to_string(),
                agent_id: dispatcher.clone(),
                unit_name: "settled-early".to_string(),
            }),
        };
        let (reached, release) = registry.pause_at_for_test(crate::spawn::PAUSE_DISPATCH_SEED);
        let dispatch = tokio::spawn(async move {
            handle_dispatch(
                &ctx,
                "settled-early",
                "task",
                Some(&crate::event::DispatchShape::SingleAgent),
                LaunchChoice::default(),
            )
            .await
        });
        reached
            .await
            .expect("the dispatch reaches the first prompt");
        assert_eq!(
            registry
                .agent_record_any(&dispatcher)
                .unwrap()
                .authoring_kind,
            Some(AuthoringKind::Dispatcher),
            "the recorded unit settles the kind before its first prompt"
        );
        let kept = crate::launch_records::read_all(&state_dir)
            .unwrap()
            .into_iter()
            .find(|record| record.name.as_deref() == Some("restored dispatcher"))
            .expect("the dispatcher's launch record");
        assert_eq!(kept.authoring_kind, Some(AuthoringKind::Dispatcher));
        let draining = registry.clone();
        tokio::task::spawn_blocking(move || {
            draining.shutdown_all_graceful(std::time::Duration::ZERO);
        })
        .await
        .unwrap();
        release.send(()).unwrap();
        let _ = dispatch.await.unwrap();
    }

    /// Scenario: the daemon stops after a dispatch's agent came up and before
    /// the unit was published, so the spawn finds its agent gone. As above,
    /// the unit is kept and listed as interrupted work after the restart.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_shutdown_before_the_unit_is_published_keeps_it_as_interrupted_work() {
        let name = "cut-at-publication";
        let (result, tmp, repo, list) =
            dispatch_cut_short_by_shutdown(name, "dispatch-publication", false).await;
        assert_kept_as_interrupted(name, &result, &tmp, &repo, &list);
    }

    /// The assertions for a dispatch whose agent a person closed before the
    /// shutdown: the ordinary failed start, rolled back, and nothing listed.
    #[cfg(unix)]
    fn assert_rolled_back(
        name: &str,
        result: &DispatchResult,
        tmp: &tempfile::TempDir,
        repo: &Path,
        list: &crate::interrupted_work::InterruptedList,
    ) {
        assert!(!result.success, "{}", result.message);
        assert!(
            !result.message.contains("interrupted list"),
            "a closed agent's unit is not kept for the restart: {}",
            result.message
        );
        assert!(
            !result.worktree_dir.is_dir(),
            "the failed start rolls its worktree back: {}",
            result.message
        );
        let branch = format!("agent/dispatch-{name}");
        assert!(!branch_exists(tmp.path(), repo, &branch), "and its branch");
        assert!(
            !list
                .items
                .iter()
                .any(|item| item.kind == crate::interrupted_work::ItemKind::Unit),
            "nothing is listed: {list:?}"
        );
    }

    /// Scenario: a person closes a dispatch's agent before the unit is
    /// published, and the daemon then stops before the dispatch notices. The
    /// close, not the stop, ended the agent, so the dispatch fails and rolls
    /// back as any failed start: no worktree or branch is kept that the
    /// restarted daemon would not list (PR #2431 round 6, Qodo).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_close_before_a_shutdown_at_publication_rolls_the_unit_back() {
        let name = "closed-at-publication";
        let (result, tmp, repo, list) =
            dispatch_cut_short_by_shutdown(name, "dispatch-publication", true).await;
        assert_rolled_back(name, &result, &tmp, &repo, &list);
    }

    /// Scenario: the same close-then-stop, after the unit was published and
    /// before its first prompt went in.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_close_before_a_shutdown_at_the_first_prompt_rolls_the_unit_back() {
        let name = "closed-at-seed";
        let (result, tmp, repo, list) =
            dispatch_cut_short_by_shutdown(name, crate::spawn::PAUSE_DISPATCH_SEED, true).await;
        assert_rolled_back(name, &result, &tmp, &repo, &list);
    }

    /// Scenario: reviewer nit-R1 (PRD #1589) — a dispatched orchestration is
    /// closed while it is starting, and its dispatch resumes while the close
    /// still holds the instance: one role stopped, the other still running in
    /// the worktree. The dispatch answers that it was closed, and its rollback
    /// finds a live role and retains the worktree; the close then stops that
    /// role and removes the worktree itself, reporting it. The worktree is
    /// never left behind with nothing to reclaim it.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_dispatch_closed_mid_construction_leaves_no_orphaned_worktree() {
        use crate::project_config::{OrchestrationConfig, OrchestrationRoleConfig};
        use crate::spawn::{RoleSpawn, SpawnTarget};
        struct SilentNotifier;
        impl crate::scheduler::Notifier for SilentNotifier {
            fn notify(&self, _event: crate::scheduler::NotifyEvent) {}
        }

        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        let worktree_dir = repo.parent().unwrap().join("repo-dispatch-nit-r1");
        let branch = "agent/dispatch-nit-r1";
        create_worktree(&repo, &worktree_dir, branch, Creator::dispatch("nit-r1"))
            .await
            .unwrap();
        let registry = Arc::new(AgentPtyRegistry::new());
        let state: crate::state::SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let (event_tx, _keep) = tokio::sync::broadcast::channel(1024);
        let worktrees = new_worktree_registry();
        record_worktree(&worktrees, &worktree_dir, &repo);
        struct Guard(Arc<AgentPtyRegistry>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.shutdown_all();
            }
        }
        let _guard = Guard(registry.clone());

        let (dispatch_reached, dispatch_release) =
            registry.pause_at_for_test("dispatch-publication");
        let spawned = {
            let registry = registry.clone();
            let state = state.clone();
            let event_tx = event_tx.clone();
            let role = |idx: usize, name: &str| RoleSpawn {
                agent_type: None,
                role_index: idx,
                role_name: name.to_string(),
                command: "sleep 30".to_string(),
                is_start_role: idx == 0,
            };
            let req = SpawnRequest {
                repository: None,
                work_id: None,
                task_name: "dispatch-nit-r1".to_string(),
                working_dir: worktree_dir.to_string_lossy().into_owned(),
                command: None,
                prompt: "unused".to_string(),
                resolved_target: Some(SpawnTarget::Orchestration {
                    name: "nit-r1".to_string(),
                    roles: vec![role(0, "orchestrator"), role(1, "worker")],
                    config: Box::new(OrchestrationConfig {
                        default: false,
                        on_demand: false,
                        branches: Default::default(),
                        name: "nit-r1".to_string(),
                        roles: vec![OrchestrationRoleConfig {
                            agent: None,
                            name: "orchestrator".to_string(),
                            command: "sleep 30".to_string(),
                            start: true,
                            description: None,
                            prompt_template: None,
                            clear: false,
                            size: None,
                        }],
                    }),
                }),
                compose_orchestrator_context: None,
                seed_reason: None,
            };
            let origin = crate::dispatched_units::UnitOrigin {
                name: "nit-r1".to_string(),
                worktree: worktree_dir.clone(),
                branch: branch.to_string(),
                clone_dir: repo.clone(),
                dispatcher: crate::dispatched_units::Dispatcher {
                    pane_id: "disp".to_string(),
                    agent_id: "nobody".to_string(),
                },
                existing_dir: false,
            };
            let caller = crate::dispatch_return::DispatchCaller {
                pane_id: "disp".to_string(),
                agent_id: "nobody".to_string(),
                unit_name: "nit-r1".to_string(),
            };
            tokio::spawn(async move {
                crate::spawn::spawn_dispatched_unit(
                    req,
                    &registry,
                    &SilentNotifier,
                    Some(&event_tx),
                    true,
                    Some(&state),
                    origin,
                    caller,
                )
                .await
                .map(|handle| handle.unit_id)
            })
        };
        dispatch_reached
            .await
            .expect("the dispatch reaches its publication");
        let orchestrator = registry
            .agent_records()
            .into_iter()
            .find(|r| {
                matches!(
                    &r.tab_membership,
                    Some(crate::agent_pty::TabMembership::Orchestration {
                        is_start_role: true,
                        ..
                    })
                )
            })
            .and_then(|r| r.pane_id_env)
            .expect("the orchestrator was published");

        let (close_reached, close_release) = registry.pause_at_for_test("close-after-first-stop");
        let close = {
            let registry = registry.clone();
            let state = state.clone();
            let event_tx = event_tx.clone();
            let worktrees = worktrees.clone();
            tokio::spawn(async move {
                crate::close_agents::handle_close_agents(
                    crate::daemon_protocol::CloseSelector::OrchestrationOf {
                        pane_id: orchestrator,
                    },
                    None,
                    false,
                    false,
                    false,
                    false,
                    &registry,
                    &state,
                    &event_tx,
                    &worktrees,
                )
                .await
            })
        };
        close_reached
            .await
            .expect("the close stops the orchestrator and pauses");

        let _ = dispatch_release.send(());
        let result = spawned.await.unwrap();
        assert!(
            matches!(&result, Err(crate::spawn::SpawnError::Agent(m))
                if m == crate::spawn::CLOSED_WHILE_STARTING),
            "{result:?}"
        );
        let rollback =
            rollback_dispatched_worktree(&registry, &worktrees, &worktree_dir, &repo, branch).await;
        assert_eq!(
            rollback,
            RollbackOutcome::Retained { live: 1 },
            "the close is still stopping the worker, so the rollback leaves the tree"
        );
        assert!(
            worktrees.lock().unwrap().contains_key(&worktree_dir),
            "a retained tree keeps the entry a later cleanup finds it by"
        );

        let _ = close_release.send(());
        let report = close.await.unwrap();
        let target = &report.targets[0];
        assert_eq!(
            target.outcome,
            crate::daemon_protocol::CloseOutcome::Closed,
            "{target:?}"
        );
        assert_eq!(
            target.worktree_verdict.as_ref().map(|v| v.verdict),
            Some(crate::daemon_protocol::WorktreeVerdictKind::Removed),
            "the close that owns the teardown reclaims the tree: {target:?}"
        );
        assert!(!worktree_dir.exists(), "the worktree is not orphaned");
        assert!(!worktrees.lock().unwrap().contains_key(&worktree_dir));
        assert!(registry.agent_records().is_empty());
        assert_eq!(registry.dispatched_units().live().count(), 0);
    }

    /// What [`close_a_dispatch_before_publication`] left behind.
    #[cfg(unix)]
    struct ClosedBeforePublication {
        tmp: tempfile::TempDir,
        repo: PathBuf,
        worktree_dir: PathBuf,
        branch: String,
        verdict: Option<crate::daemon_protocol::WorktreeVerdictKind>,
        kept_on_request_broadcasts: usize,
        rollback: RollbackOutcome,
        /// Whether the worktree and its branch were both still there right
        /// after the rollback returned — before a paused cleanup resumed.
        tree_and_branch_after_rollback: (bool, bool),
    }

    /// How [`close_a_dispatch_before_publication`] closes the dispatch.
    #[cfg(unix)]
    #[derive(Clone, Copy)]
    struct CloseBeforePublication {
        /// Close an orchestration rather than a single agent.
        orchestration: bool,
        /// Close with "keep worktree".
        keep: bool,
        /// Leave an uncommitted change to a tracked file in the tree.
        dirty: bool,
        /// Pause the close's ordinary cleanup right after it took the
        /// worktree's entry, and run the rollback while it is paused.
        cleanup_in_flight: bool,
    }

    #[cfg(unix)]
    impl CloseBeforePublication {
        fn new(orchestration: bool, keep: bool) -> Self {
            Self {
                orchestration,
                keep,
                dirty: false,
                cleanup_in_flight: false,
            }
        }
    }

    /// Issue #1958 round 3: start a dispatched unit — an orchestration when
    /// `orchestration`, else a single agent — in a real worktree whose ignored
    /// `.dot-agent-deck/` holds a sentinel, pause it just before its
    /// publication, close it (keeping the worktree when `keep`) and let the
    /// close finish, then resume it and run the rollback `handle_dispatch` runs
    /// for the `CLOSED_WHILE_STARTING` it answers.
    #[cfg(unix)]
    async fn close_a_dispatch_before_publication(
        slug: &str,
        how: CloseBeforePublication,
    ) -> ClosedBeforePublication {
        let CloseBeforePublication {
            orchestration,
            keep,
            dirty,
            cleanup_in_flight,
        } = how;
        use crate::project_config::{OrchestrationConfig, OrchestrationRoleConfig};
        use crate::spawn::{RoleSpawn, SpawnTarget};
        struct SilentNotifier;
        impl crate::scheduler::Notifier for SilentNotifier {
            fn notify(&self, _event: crate::scheduler::NotifyEvent) {}
        }

        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        // `.dot-agent-deck/` is ignored the way a real checkout ignores it, so
        // the sentinel is the kind of file only a forced removal deletes.
        std::fs::write(repo.join(".git/info/exclude"), ".dot-agent-deck/\n").unwrap();
        let worktree_dir = repo.parent().unwrap().join(format!("repo-dispatch-{slug}"));
        let branch = format!("agent/dispatch-{slug}");
        create_worktree(&repo, &worktree_dir, &branch, Creator::dispatch(slug))
            .await
            .unwrap();
        std::fs::create_dir_all(worktree_dir.join(".dot-agent-deck")).unwrap();
        std::fs::write(worktree_dir.join(".dot-agent-deck/sentinel"), "report").unwrap();
        if dirty {
            std::fs::write(worktree_dir.join("a.txt"), "uncommitted").unwrap();
        }

        let registry = Arc::new(AgentPtyRegistry::new());
        let state: crate::state::SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let (event_tx, _keep) = tokio::sync::broadcast::channel(1024);
        let worktrees = new_worktree_registry();
        record_worktree(&worktrees, &worktree_dir, &repo);
        struct Guard(Arc<AgentPtyRegistry>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.shutdown_all();
            }
        }
        let _guard = Guard(registry.clone());

        let (dispatch_reached, dispatch_release) =
            registry.pause_at_for_test("dispatch-publication");
        let spawned = {
            let registry = registry.clone();
            let state = state.clone();
            let event_tx = event_tx.clone();
            let role = |idx: usize, name: &str| RoleSpawn {
                agent_type: None,
                role_index: idx,
                role_name: name.to_string(),
                command: "sleep 30".to_string(),
                is_start_role: idx == 0,
            };
            let resolved_target = if orchestration {
                SpawnTarget::Orchestration {
                    name: slug.to_string(),
                    roles: vec![role(0, "orchestrator"), role(1, "worker")],
                    config: Box::new(OrchestrationConfig {
                        default: false,
                        on_demand: false,
                        branches: Default::default(),
                        name: slug.to_string(),
                        roles: vec![OrchestrationRoleConfig {
                            agent: None,
                            name: "orchestrator".to_string(),
                            command: "sleep 30".to_string(),
                            start: true,
                            description: None,
                            prompt_template: None,
                            clear: false,
                            size: None,
                        }],
                    }),
                }
            } else {
                SpawnTarget::SingleAgent {
                    command: Some("sleep 30".to_string()),
                    inherited: None,
                }
            };
            let req = SpawnRequest {
                repository: None,
                task_name: format!("dispatch-{slug}"),
                working_dir: worktree_dir.to_string_lossy().into_owned(),
                command: (!orchestration).then(|| "sleep 30".to_string()),
                prompt: "unused".to_string(),
                resolved_target: Some(resolved_target),
                compose_orchestrator_context: None,
                seed_reason: None,
                work_id: None,
            };
            let origin = crate::dispatched_units::UnitOrigin {
                name: slug.to_string(),
                worktree: worktree_dir.clone(),
                branch: branch.clone(),
                clone_dir: repo.clone(),
                dispatcher: crate::dispatched_units::Dispatcher {
                    pane_id: "disp".to_string(),
                    agent_id: "nobody".to_string(),
                },
                existing_dir: false,
            };
            let caller = crate::dispatch_return::DispatchCaller {
                pane_id: "disp".to_string(),
                agent_id: "nobody".to_string(),
                unit_name: slug.to_string(),
            };
            tokio::spawn(async move {
                crate::spawn::spawn_dispatched_unit(
                    req,
                    &registry,
                    &SilentNotifier,
                    Some(&event_tx),
                    true,
                    Some(&state),
                    origin,
                    caller,
                )
                .await
                .map(|handle| handle.unit_id)
            })
        };
        dispatch_reached
            .await
            .expect("the dispatch reaches its publication");
        let records = registry.agent_records();
        let selector = if orchestration {
            let orchestrator = records
                .iter()
                .find(|r| {
                    matches!(
                        &r.tab_membership,
                        Some(crate::agent_pty::TabMembership::Orchestration {
                            is_start_role: true,
                            ..
                        })
                    )
                })
                .and_then(|r| r.pane_id_env.clone())
                .expect("the orchestrator was started");
            crate::daemon_protocol::CloseSelector::OrchestrationOf {
                pane_id: orchestrator,
            }
        } else {
            let [agent] = records.as_slice() else {
                panic!("one agent was started: {records:?}");
            };
            crate::daemon_protocol::CloseSelector::Pane {
                pane_id: agent.pane_id_env.clone().expect("the agent has a pane"),
            }
        };

        let mut events = event_tx.subscribe();
        let close = {
            let registry = registry.clone();
            let state = state.clone();
            let event_tx = event_tx.clone();
            let worktrees = worktrees.clone();
            async move {
                crate::close_agents::handle_close_agents(
                    selector, None, false, false, false, keep, &registry, &state, &event_tx,
                    &worktrees,
                )
                .await
            }
        };
        let (rollback, tree_and_branch_after_rollback, report) = if cleanup_in_flight {
            // The close stops the agents and its cleanup takes the entry, then
            // stops before probing or removing anything. The dispatch resumes
            // and rolls back while that cleanup is still in progress.
            let (cleanup_reached, cleanup_release) =
                registry.pause_at_for_test("close-worktree-cleanup-taken");
            let close = tokio::spawn(close);
            cleanup_reached
                .await
                .expect("the close's cleanup takes the worktree's entry");
            let _ = dispatch_release.send(());
            let result = spawned.await.unwrap();
            assert!(
                matches!(&result, Err(crate::spawn::SpawnError::Agent(m))
                    if m == crate::spawn::CLOSED_WHILE_STARTING),
                "{result:?}"
            );
            let rollback =
                rollback_dispatched_worktree(&registry, &worktrees, &worktree_dir, &repo, &branch)
                    .await;
            let after = (
                worktree_dir.exists(),
                branch_exists(tmp.path(), &repo, &branch),
            );
            let _ = cleanup_release.send(());
            (rollback, after, close.await.unwrap())
        } else {
            let report = close.await;
            let _ = dispatch_release.send(());
            let result = spawned.await.unwrap();
            assert!(
                matches!(&result, Err(crate::spawn::SpawnError::Agent(m))
                    if m == crate::spawn::CLOSED_WHILE_STARTING),
                "{result:?}"
            );
            let rollback =
                rollback_dispatched_worktree(&registry, &worktrees, &worktree_dir, &repo, &branch)
                    .await;
            let after = (
                worktree_dir.exists(),
                branch_exists(tmp.path(), &repo, &branch),
            );
            (rollback, after, report)
        };
        let [target] = report.targets.as_slice() else {
            panic!("one close target: {report:?}");
        };
        assert_eq!(
            target.outcome,
            crate::daemon_protocol::CloseOutcome::Closed,
            "{target:?}"
        );
        let verdict = target.worktree_verdict.as_ref().map(|v| v.verdict);
        let mut kept_on_request_broadcasts = 0;
        while let Ok(msg) = events.try_recv() {
            if let crate::event::BroadcastMsg::WorktreeKept(kept) = msg
                && kept.on_request
            {
                kept_on_request_broadcasts += 1;
            }
        }

        ClosedBeforePublication {
            tmp,
            repo,
            worktree_dir,
            branch,
            verdict,
            kept_on_request_broadcasts,
            rollback,
            tree_and_branch_after_rollback,
        }
    }

    /// Assert the worktree, its ignored sentinel and its branch all survived.
    #[cfg(unix)]
    fn assert_kept_with_branch(closed: &ClosedBeforePublication) {
        assert_eq!(
            closed.verdict,
            Some(crate::daemon_protocol::WorktreeVerdictKind::KeptOnRequest),
            "the close reports the keep"
        );
        assert_eq!(
            closed.kept_on_request_broadcasts, 1,
            "the keep is broadcast once"
        );
        assert!(
            closed.worktree_dir.exists(),
            "the rollback must not delete a worktree the close kept on request ({:?})",
            closed.rollback
        );
        assert!(
            closed
                .worktree_dir
                .join(".dot-agent-deck/sentinel")
                .exists(),
            "the kept tree's ignored files survive"
        );
        assert!(
            branch_exists(closed.tmp.path(), &closed.repo, &closed.branch),
            "the rollback must not delete the branch of a kept worktree"
        );
        assert_eq!(closed.rollback, RollbackOutcome::NotOwned);
    }

    /// Scenario: issue #1958 round 3 — a dispatched orchestration has started
    /// its roles in a fresh worktree and pauses before publishing them. The
    /// user closes the orchestration choosing to keep the worktree; the close
    /// reports the worktree kept on request, once. The dispatch then resumes,
    /// answers that it was closed while starting, and rolls back: the worktree,
    /// an ignored `.dot-agent-deck/` file in it and its branch all survive.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_dispatch_rollback_keeps_an_orchestration_worktree_the_close_kept() {
        let closed = close_a_dispatch_before_publication(
            "keep-orch",
            CloseBeforePublication::new(true, true),
        )
        .await;
        assert_kept_with_branch(&closed);
    }

    /// Scenario: issue #1958 round 3 — the same for a single dispatched agent:
    /// closed with keep before its card is published, the dispatch's rollback
    /// leaves the worktree, its ignored sentinel and its branch in place.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_dispatch_rollback_keeps_a_single_agent_worktree_the_close_kept() {
        let closed = close_a_dispatch_before_publication(
            "keep-single",
            CloseBeforePublication::new(false, true),
        )
        .await;
        assert_kept_with_branch(&closed);
    }

    /// Scenario: issue #1958 round 3 control — the same orchestration closed
    /// before publication WITHOUT keep: the close removes the clean worktree,
    /// and the dispatch's rollback still deletes its branch, so the dispatch
    /// name is free again.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_dispatch_closed_without_keep_still_reclaims_its_worktree_and_branch() {
        for (slug, orchestration) in [("nokeep-orch", true), ("nokeep-single", false)] {
            let closed = close_a_dispatch_before_publication(
                slug,
                CloseBeforePublication::new(orchestration, false),
            )
            .await;
            assert_eq!(
                closed.verdict,
                Some(crate::daemon_protocol::WorktreeVerdictKind::Removed),
                "{slug}: an ordinary close removes the clean tree"
            );
            assert_eq!(closed.kept_on_request_broadcasts, 0, "{slug}");
            assert_eq!(
                closed.rollback,
                RollbackOutcome::Reclaimed {
                    branch_cleanup_failed: false
                },
                "{slug}"
            );
            assert!(!closed.worktree_dir.exists(), "{slug}");
            assert!(
                !branch_exists(closed.tmp.path(), &closed.repo, &closed.branch),
                "{slug}: the rollback frees the dispatch name"
            );
        }
    }

    /// Scenario: issue #1958 round 4 — a dispatched unit (an orchestration,
    /// then a single agent) in a clean worktree is closed WITHOUT keep before
    /// it is published, and the close's cleanup stops just after taking the
    /// worktree's entry. The dispatch resumes and rolls back meanwhile: another
    /// close owns the cleanup, so the rollback deletes nothing, and its failure
    /// message does not claim the worktree was kept. The cleanup then resumes
    /// and removes the clean tree as its owner.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_rollback_during_an_ordinary_close_cleanup_leaves_the_tree_to_that_cleanup() {
        for (slug, orchestration) in [("inflight-orch", true), ("inflight-single", false)] {
            let closed = close_a_dispatch_before_publication(
                slug,
                CloseBeforePublication {
                    cleanup_in_flight: true,
                    ..CloseBeforePublication::new(orchestration, false)
                },
            )
            .await;
            assert_eq!(closed.rollback, RollbackOutcome::NotOwned, "{slug}");
            assert_eq!(
                closed.tree_and_branch_after_rollback,
                (true, true),
                "{slug}: the rollback deletes nothing while another close owns the cleanup"
            );
            let note = rollback_note(&closed.rollback, &closed.worktree_dir, &closed.branch);
            assert!(
                !note.to_lowercase().contains("kept"),
                "{slug}: the failure message must not claim the worktree was kept: {note}"
            );
            assert!(
                note.contains("another close took over the cleanup of the worktree")
                    && note.contains(&closed.branch),
                "{slug}: {note}"
            );
            assert_eq!(
                closed.verdict,
                Some(crate::daemon_protocol::WorktreeVerdictKind::Removed),
                "{slug}: the resumed cleanup removes the clean tree as its owner"
            );
            assert_eq!(closed.kept_on_request_broadcasts, 0, "{slug}");
            assert!(!closed.worktree_dir.exists(), "{slug}");
            assert!(
                branch_exists(closed.tmp.path(), &closed.repo, &closed.branch),
                "{slug}: the branch the rollback left stays until someone removes it"
            );
        }
    }

    /// Scenario: issue #1958 round 4 — a dispatched unit (an orchestration,
    /// then a single agent) whose worktree holds an uncommitted change to a
    /// tracked file is closed WITHOUT keep before it is published. The close
    /// keeps the dirty tree; the dispatch's rollback then finds the tree's
    /// cleanup taken over and leaves the tree, the uncommitted change, its
    /// ignored sentinel and its branch in place.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_rollback_after_an_ordinary_close_kept_a_dirty_tree_leaves_it_and_its_branch() {
        for (slug, orchestration) in [("dirty-orch", true), ("dirty-single", false)] {
            let closed = close_a_dispatch_before_publication(
                slug,
                CloseBeforePublication {
                    dirty: true,
                    ..CloseBeforePublication::new(orchestration, false)
                },
            )
            .await;
            assert_eq!(
                closed.verdict,
                Some(crate::daemon_protocol::WorktreeVerdictKind::KeptDirty),
                "{slug}: an ordinary close keeps a dirty tree"
            );
            assert_eq!(closed.kept_on_request_broadcasts, 0, "{slug}");
            assert_eq!(closed.rollback, RollbackOutcome::NotOwned, "{slug}");
            assert_eq!(
                std::fs::read_to_string(closed.worktree_dir.join("a.txt")).ok(),
                Some("uncommitted".to_string()),
                "{slug}: the uncommitted change survives the rollback"
            );
            assert!(
                closed
                    .worktree_dir
                    .join(".dot-agent-deck/sentinel")
                    .exists(),
                "{slug}: the kept tree's ignored files survive"
            );
            assert!(
                branch_exists(closed.tmp.path(), &closed.repo, &closed.branch),
                "{slug}: the rollback must not delete the branch of a kept dirty tree"
            );
        }
    }

    /// Scenario: issue #1958 round 4 (auditor) — a failed dispatch's rollback
    /// finds its worktree on disk with no registry entry, at a path whose name
    /// carries a newline, a CR, an ESC and a bidi override and runs far past any
    /// real path. It leaves the tree alone and logs that, naming the path
    /// escaped, on one line, bounded — never with the raw controls that would
    /// forge a log line.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn the_rollback_log_escapes_and_bounds_a_worktree_it_leaves_to_another_close() {
        #[derive(Clone, Default)]
        struct CapturedLog(Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for CapturedLog {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CapturedLog {
            type Writer = CapturedLog;
            fn make_writer(&'a self) -> Self::Writer {
                self.clone()
            }
        }
        let tmp = crate::test_temp::tempdir().unwrap();
        // One path component is capped at 255 bytes, so the length comes from
        // nesting under the hostile component. The whole path is built to a
        // fixed byte length rather than a fixed number of components: it has
        // to run well past `MAX_LOGGED_PATH_CHARS` (and past the logged line,
        // which carries a 512-character head of it plus the message), yet stay
        // under macOS's PATH_MAX of 1024 bytes including the NUL, which a
        // 1250-byte path broke with ENAMETOOLONG on `build-macos` (#1958).
        // Building to a target makes it independent of how long the temp
        // root is on a given machine.
        const PATH_BYTES: usize = 960;
        const MACOS_PATH_MAX: usize = 1024;
        let mut hostile = tmp.path().join("wt\nWARN forged line\r\u{1b}[2J\u{202e}");
        loop {
            let len = hostile.as_os_str().len();
            if len + 2 > PATH_BYTES {
                break;
            }
            hostile.push("x".repeat((PATH_BYTES - len - 1).min(200)));
        }
        let path_bytes = hostile.as_os_str().len();
        assert!(
            path_bytes < MACOS_PATH_MAX,
            "the path must fit macOS's PATH_MAX: {path_bytes} bytes"
        );
        assert!(
            hostile.to_string_lossy().chars().count()
                > crate::daemon_stop::MAX_LOGGED_PATH_CHARS + 256,
            "the path must run well past the log bound: {path_bytes} bytes"
        );
        std::fs::create_dir_all(&hostile).unwrap();
        let registry = Arc::new(AgentPtyRegistry::new());
        let worktrees = new_worktree_registry();
        let captured = CapturedLog::default();
        let guard = crate::test_isolation::capture_tracing_on_this_thread(
            tracing_subscriber::fmt()
                .with_writer(captured.clone())
                .with_max_level(tracing_subscriber::filter::LevelFilter::TRACE)
                .with_ansi(false)
                .finish(),
        );
        let outcome = rollback_dispatched_worktree(
            &registry,
            &worktrees,
            &hostile,
            tmp.path(),
            "agent/dispatch-hostile",
        )
        .await;
        drop(guard);
        assert_eq!(outcome, RollbackOutcome::NotOwned);
        assert!(hostile.exists(), "the rollback leaves the tree alone");
        let logged = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
        assert!(
            logged.contains("another close took over this worktree's cleanup"),
            "the event must be logged: {logged:?}"
        );
        assert_eq!(logged.trim_end().lines().count(), 1, "{logged:?}");
        for raw in ['\r', '\u{1b}', '\u{202e}'] {
            assert!(!logged.contains(raw), "{raw:?} reached the log: {logged:?}");
        }
        assert!(logged.contains("wt\\nWARN"), "{logged:?}");
        assert!(
            logged.chars().count() < hostile.to_string_lossy().chars().count(),
            "the path is bounded: {} chars",
            logged.chars().count()
        );
    }

    /// Review (PR #2778, Qodo "Dispatched teams open without workers"): the
    /// caller's working copy turns `on_demand = true` on for an unnamed block
    /// whose committed copy, the one the unit's worktree holds, is eager. The
    /// dispatch is refused before any agent starts, saying the two configs
    /// disagree, and its worktree and branch are rolled back, rather than the
    /// team being opened on-demand from one file and routed as eager from the
    /// other. With the configs in agreement the check stays quiet.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dispatch_whose_uncommitted_mode_disagrees_with_the_units_is_refused() {
        const EAGER: &str = "[[orchestrations]]\n\n\
            [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
            [[orchestrations.roles]]\nname = \"reviewer\"\ncommand = \"cat\"\n";
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        std::fs::write(repo.join(".dot-agent-deck.toml"), EAGER).unwrap();
        git_in(tmp.path(), &repo, &["add", "-A"]);
        git_in(tmp.path(), &repo, &["commit", "-qm", "add orchestration"]);
        // Uncommitted: only the caller's working copy opens it on-demand.
        std::fs::write(
            repo.join(".dot-agent-deck.toml"),
            EAGER.replacen(
                "[[orchestrations]]\n",
                "[[orchestrations]]\non_demand = true\n",
                1,
            ),
        )
        .unwrap();
        // Approved as the caller reads it, so the approval gate lets it past.
        crate::project_trust::approve_all_for_test(&repo);

        let (event_tx, _rx) = tokio::sync::broadcast::channel(64);
        let ctx = DispatchContext {
            caller_work: None,
            working_dir: repo.clone(),
            registry: Arc::new(AgentPtyRegistry::new()),
            event_tx,
            worktrees: new_worktree_registry(),
            default_command: None,
            state: None,
            caller: None,
        };
        let result = handle_dispatch(
            &ctx,
            "mode-unit",
            "task",
            Some(&crate::event::DispatchShape::Orchestration { name: None }),
            LaunchChoice::default(),
        )
        .await;
        struct Guard(std::path::PathBuf, Arc<AgentPtyRegistry>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.1.shutdown_all();
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _guard = Guard(result.worktree_dir.clone(), ctx.registry.clone());

        assert!(
            !result.success,
            "a launch the unit's config disagrees with must be refused: {}",
            result.message
        );
        assert!(
            result.message.contains("does not match")
                && result.message.contains("on-demand")
                && result.message.contains("eager"),
            "the refusal names the two modes: {}",
            result.message
        );
        assert!(
            ctx.registry.agent_records().is_empty(),
            "nothing may be started from the caller's config"
        );
        assert!(
            !result.worktree_dir.exists(),
            "the refused dispatch's worktree is rolled back"
        );
        assert!(
            !branch_exists(tmp.path(), &repo, "agent/dispatch-mode-unit"),
            "…and its branch deleted"
        );
    }

    /// Control for the test above: configs that agree, an eager block both
    /// committed and in the working copy, or a unit with no block at all for
    /// an eager launch, are not a disagreement.
    #[test]
    fn agreeing_configs_are_not_a_unit_config_disagreement() {
        const EAGER: &str = "[[orchestrations]]\n\n\
            [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"sh\"\nstart = true\n\n\
            [[orchestrations.roles]]\nname = \"reviewer\"\ncommand = \"sh\"\n";
        let tmp = crate::test_temp::tempdir().unwrap();
        let (caller, unit) = (tmp.path().join("repo"), tmp.path().join("repo-dispatch-a"));
        for dir in [&caller, &unit] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(crate::project_config::CONFIG_FILE_NAME), EAGER).unwrap();
        }
        let load = |dir: &std::path::Path| {
            crate::project_config::load_project_config(dir)
                .unwrap()
                .unwrap()
        };
        let (caller_config, unit_config) = (load(&caller), load(&unit));
        let target =
            crate::spawn::decide_target_with_override(Some(&caller_config), &caller, None, None)
                .unwrap();
        let bound = bind_orchestration_name_to_unit(
            target,
            &caller,
            Some(&caller_config),
            &unit,
            Some(&unit_config),
        );
        assert_eq!(
            unit_config_disagreement(&bound, &caller, &unit, Some(&unit_config)),
            None
        );
        assert_eq!(unit_config_disagreement(&bound, &caller, &unit, None), None);

        // A role that differs is a disagreement too, whatever the mode.
        std::fs::write(
            unit.join(crate::project_config::CONFIG_FILE_NAME),
            EAGER.replace("name = \"reviewer\"", "name = \"tester\""),
        )
        .unwrap();
        let unit_config = load(&unit);
        let why = unit_config_disagreement(&bound, &caller, &unit, Some(&unit_config))
            .expect("different roles disagree");
        assert!(why.contains("roles differ"), "{why}");
    }

    /// A shape the repo cannot satisfy must be refused BEFORE any git work, so a
    /// typo leaves no worktree or branch behind and is not reported as a spawn
    /// failure.
    #[tokio::test]
    async fn an_unknown_orchestration_name_is_refused_without_creating_a_worktree() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);

        let (event_tx, _rx) = tokio::sync::broadcast::channel(64);
        let ctx = DispatchContext {
            caller_work: None,
            working_dir: repo.clone(),
            registry: Arc::new(AgentPtyRegistry::new()),
            event_tx,
            worktrees: new_worktree_registry(),
            default_command: None,
            // These unit tests assert on the worktree + spawn shape, not on
            // delegate routing (`orchestration/dispatch/001` owns that).
            state: None,
            // No live caller to report back to: these tests assert on the
            // worktree/spawn result, and PRD #220's return edge is covered by
            // `dispatch/return/*` end to end.
            caller: None,
        };
        let result = handle_dispatch(
            &ctx,
            "typo-unit",
            "task",
            Some(&crate::event::DispatchShape::Orchestration {
                name: Some("revew".into()),
            }),
            LaunchChoice::default(),
        )
        .await;

        assert!(!result.success);
        assert!(
            result.message.contains("revew"),
            "the message must name the requested target: {}",
            result.message
        );
        assert!(
            !result.message.contains("spawn failed"),
            "a validation error must not masquerade as a spawn failure: {}",
            result.message
        );
        assert!(
            !result.worktree_dir.exists(),
            "no worktree may be created for a shape that was refused"
        );
        assert!(
            !branch_exists(tmp.path(), &repo, "agent/dispatch-typo-unit"),
            "no branch may be left behind either"
        );
    }

    /// Issue #2172: a chosen launch the daemon cannot start — an unknown agent,
    /// or a choice beside an orchestration — is refused before any git work,
    /// like a typo'd orchestration name, so it leaves no worktree or branch.
    #[tokio::test]
    async fn a_chosen_launch_that_cannot_start_is_refused_without_creating_a_worktree() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);

        let (event_tx, _rx) = tokio::sync::broadcast::channel(64);
        let ctx = DispatchContext {
            caller_work: None,
            working_dir: repo.clone(),
            registry: Arc::new(AgentPtyRegistry::new()),
            event_tx,
            worktrees: new_worktree_registry(),
            default_command: None,
            state: None,
            caller: None,
        };
        let orchestration = crate::event::DispatchShape::Orchestration { name: None };
        for (unit, shape, launch, expected) in [
            (
                "unknown-agent",
                Some(&crate::event::DispatchShape::SingleAgent),
                choice(Some("devbox run x"), Some("opencod")),
                "unknown agent",
            ),
            (
                "hidden-agent",
                None,
                choice(Some("devbox run x"), None),
                "--agent",
            ),
            (
                "bare-shell",
                Some(&crate::event::DispatchShape::SingleAgent),
                choice(Some("bash"), Some("claude")),
                "only opens a shell",
            ),
            (
                "with-a-team",
                Some(&orchestration),
                choice(None, Some("opencode")),
                "--single",
            ),
        ] {
            let result = handle_dispatch(&ctx, unit, "task", shape, launch).await;
            assert!(!result.success, "{unit}: {}", result.message);
            assert!(
                result.message.starts_with("dispatch: ") && result.message.contains(expected),
                "{unit}: {}",
                result.message
            );
            assert!(
                !result.worktree_dir.exists(),
                "{unit}: no worktree may be created for a refused choice"
            );
            assert!(
                !branch_exists(tmp.path(), &repo, &format!("agent/dispatch-{unit}")),
                "{unit}: no branch may be left behind either"
            );
        }
    }

    /// Issue #1396 item 4: `dispatch --orchestration <name>` naming an
    /// orchestration the repo declares twice, with roles both times, is refused
    /// as ambiguous — the rule `PrepareOrchestration` follows since #1233 —
    /// instead of starting the first declaration's roles for a caller that may
    /// have meant the second. Refused before any git work, like a typo.
    #[tokio::test]
    async fn an_ambiguous_orchestration_name_is_refused_without_creating_a_worktree() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        std::fs::write(
            repo.join(".dot-agent-deck.toml"),
            "[[orchestrations]]\nname = \"dup\"\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
             [[orchestrations]]\nname = \"dup\"\n\n\
             [[orchestrations.roles]]\nname = \"lead\"\ncommand = \"cat\"\nstart = true\n",
        )
        .unwrap();

        let (event_tx, _rx) = tokio::sync::broadcast::channel(64);
        let registry = Arc::new(AgentPtyRegistry::new());
        let ctx = DispatchContext {
            caller_work: None,
            working_dir: repo.clone(),
            registry: registry.clone(),
            event_tx,
            worktrees: new_worktree_registry(),
            default_command: None,
            state: None,
            caller: None,
        };
        let result = handle_dispatch(
            &ctx,
            "ambiguous-unit",
            "task",
            Some(&crate::event::DispatchShape::Orchestration {
                name: Some("dup".into()),
            }),
            LaunchChoice::default(),
        )
        .await;
        registry.shutdown_all();

        assert!(
            !result.success,
            "an orchestration name declared twice with roles must be refused, not resolved to \
             the first declaration: {}",
            result.message
        );
        assert!(
            result
                .message
                .contains(crate::daemon_protocol::PROJECT_ERR_AMBIGUOUS_ORCHESTRATION),
            "the refusal must carry the code PrepareOrchestration uses for the same case: {}",
            result.message
        );
        assert!(
            !result.worktree_dir.exists(),
            "no worktree may be created for a shape that was refused"
        );
        assert!(
            !branch_exists(tmp.path(), &repo, "agent/dispatch-ambiguous-unit"),
            "no branch may be left behind either"
        );
    }

    // --- `dispatch --dir` (PRD #468) ---

    /// Minimal [`crate::agent_pty::AgentRecord`] for the interlock tests (the
    /// struct has no `Default`); only `id`, `display_name`, `cwd` and
    /// `tab_membership` matter to [`occupied_dir_refusal`].
    fn dir_record(
        id: &str,
        name: &str,
        cwd: &Path,
        membership: Option<crate::agent_pty::TabMembership>,
    ) -> crate::agent_pty::AgentRecord {
        crate::agent_pty::AgentRecord {
            placement: None,
            input_held: None,
            input_discarded: None,
            project_config_exists: None,
            restore_warning: None,
            id: id.into(),
            pane_id_env: Some(format!("pane-{id}")),
            display_name: Some(name.into()),
            cwd: Some(cwd.to_string_lossy().into_owned()),
            tab_membership: membership,
            agent_type: None,
            rows: 24,
            cols: 80,
            live: None,
            spawned_at_ms: None,
            cli_name: None,
            crashed: None,
            orchestrator_context_path: None,
            authoring_kind: None,
            inbox: None,
        }
    }

    fn orchestration_role(cwd: &Path, role: &str) -> crate::agent_pty::TabMembership {
        crate::agent_pty::TabMembership::Orchestration {
            name: "team".into(),
            role_index: 0,
            role_name: role.into(),
            is_start_role: role == "orchestrator",
            orchestration_cwd: Some(cwd.to_string_lossy().into_owned()),
            display_title: None,
            orchestration_id: None,
        }
    }

    fn canonical(p: &Path) -> PathBuf {
        std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
    }

    #[test]
    fn dir_resolves_to_an_existing_directory_and_refuses_anything_else() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let dir = tmp.path().join("work");
        std::fs::create_dir(&dir).unwrap();
        assert_eq!(resolve_existing_dir(&dir).unwrap(), canonical(&dir));

        let file = tmp.path().join("a-file");
        std::fs::write(&file, "x").unwrap();
        let err = resolve_existing_dir(&file).unwrap_err();
        assert!(err.contains("not a directory"), "{err}");

        let missing = tmp.path().join("missing");
        let err = resolve_existing_dir(&missing).unwrap_err();
        assert!(err.contains(&missing.display().to_string()), "{err}");

        let err = resolve_existing_dir(Path::new("")).unwrap_err();
        assert!(
            err.contains("--dir ."),
            "an empty --dir says how to name here: {err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn dir_through_a_symlink_resolves_to_the_directory_it_names() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let dir = tmp.path().join("work");
        std::fs::create_dir(&dir).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert_eq!(resolve_existing_dir(&link).unwrap(), canonical(&dir));
    }

    /// Scenario: the interlock is asked about a directory where nobody, only
    /// the calling single agent, or an agent elsewhere runs. None of these is
    /// refused: `--dir .` from a single agent is the continuation `--dir`
    /// exists for.
    #[test]
    fn the_interlock_admits_an_empty_directory_and_a_single_callers_own() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let dir = canonical(tmp.path());
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();

        assert_eq!(occupied_dir_refusal(&[], &dir, None, canonical), None);
        let caller = dir_record("7", "analyst", &dir, None);
        assert_eq!(
            occupied_dir_refusal(&[caller], &dir, Some("7"), canonical),
            None,
            "a single caller dispatching into its own directory is admitted"
        );
        let other = dir_record("8", "other", &elsewhere, None);
        assert_eq!(
            occupied_dir_refusal(&[other], &dir, Some("7"), canonical),
            None,
            "an agent in another directory does not occupy this one"
        );
    }

    /// Scenario: another live agent works in the target directory, which also
    /// holds an orchestrator context file and a worker's report. The refusal
    /// names the directory, the agent and the files it found.
    #[test]
    fn the_interlock_refuses_a_directory_another_live_agent_works_in() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let dir = canonical(tmp.path());
        std::fs::create_dir(dir.join(".dot-agent-deck")).unwrap();
        for file in [
            "orchestrator-context-0123456789abcdef0123456789abcdef.md",
            "work-done-coder.md",
            "unrelated.md",
        ] {
            std::fs::write(dir.join(".dot-agent-deck").join(file), "x").unwrap();
        }
        let records = [
            dir_record("7", "analyst", &dir, None),
            dir_record("9", "busy-worker", &dir, None),
        ];
        let refusal = occupied_dir_refusal(&records, &dir, Some("7"), canonical)
            .expect("another live agent in the directory must be refused");
        assert!(refusal.contains(&shown(&dir)), "{refusal}");
        assert!(refusal.contains("busy-worker"), "{refusal}");
        assert!(
            !refusal.contains("analyst"),
            "the caller is not one of the occupants: {refusal}"
        );
        assert!(refusal.contains("1 other live agent"), "{refusal}");
        assert!(
            refusal.contains(
                ".dot-agent-deck/orchestrator-context-0123456789abcdef0123456789abcdef.md"
            ) && refusal.contains(".dot-agent-deck/work-done-coder.md"),
            "the coordination files it found are named: {refusal}"
        );
        assert!(!refusal.contains("unrelated.md"), "{refusal}");
        assert!(refusal.contains("without --dir"), "{refusal}");
    }

    /// PRD #2828: a `--dir` target on Windows is kept in the form its paths take
    /// once resolved. The replies name it as the user knows it: a drive or a
    /// share.
    #[test]
    fn replies_name_a_windows_folder_in_its_ordinary_spelling() {
        for (kept, named) in [
            (r"\\?\C:\work\proj", r"C:\work\proj"),
            (r"\\?\UNC\server\share\proj", r"\\server\share\proj"),
        ] {
            let kept = Path::new(kept);
            let records = [dir_record("9", "busy", kept, None)];
            let refusal = occupied_dir_refusal(&records, kept, None, Path::to_path_buf).unwrap();
            assert!(
                refusal.starts_with(&format!("{named} already")),
                "{refusal}"
            );
            let left = RollbackOutcome::Retained { live: 1 };
            let note = rollback_note(&left, kept, "b");
            assert!(
                note.contains(&format!("the worktree {named} was")),
                "{note}"
            );
        }
    }

    /// Scenario: the caller is a role of an orchestration rooted in the target
    /// directory, and dispatches into it. That orchestration's coordination
    /// files are the ones a second unit would overwrite, so it is refused even
    /// with no other agent there.
    #[test]
    fn the_interlock_refuses_a_caller_whose_orchestration_is_rooted_there() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let dir = canonical(tmp.path());
        let records = [dir_record(
            "7",
            "orchestrator",
            &dir,
            Some(orchestration_role(&dir, "orchestrator")),
        )];
        assert!(occupied_dir_refusal(&records, &dir, Some("7"), canonical).is_some());
    }

    /// An agent whose recorded directory names the target through a symlink
    /// still occupies it.
    #[cfg(unix)]
    #[test]
    fn the_interlock_matches_a_record_spelled_through_a_symlink() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let dir = tmp.path().join("work");
        std::fs::create_dir(&dir).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        let records = [dir_record("9", "via-link", &link, None)];
        assert!(occupied_dir_refusal(&records, &canonical(&dir), None, canonical).is_some());
    }

    /// A directory held by one `--dir` dispatch cannot be held by a second
    /// until the first lets go, counts as in use so a worktree cleanup cannot
    /// take it meanwhile, and cannot be held while a removal holds it.
    #[test]
    fn a_dir_being_started_is_held_against_a_second_dispatch_and_a_removal() {
        let registry = Arc::new(AgentPtyRegistry::new());
        let tmp = crate::test_temp::tempdir().unwrap();
        let dir = canonical(tmp.path());
        let first = registry
            .hold_dir_for_dispatch(&dir, &dir)
            .expect("a free directory is held");
        assert_eq!(
            registry.hold_dir_for_dispatch(&dir, &dir).err(),
            Some(crate::agent_pty::DispatchDirRefusal::AlreadyHeld),
            "a second dispatch is refused"
        );
        assert!(
            registry.dir_in_use(&dir),
            "a starting unit's directory is in use"
        );
        assert!(
            registry.hold_dir_for_removal(&dir).is_none(),
            "so a worktree cleanup does not take it"
        );
        drop(first);
        assert!(
            !registry.dir_in_use(&dir),
            "released when the dispatch returns"
        );

        let removal = registry
            .hold_dir_for_removal(&dir)
            .expect("an unused directory can be held for removal");
        assert_eq!(
            registry
                .hold_dir_for_dispatch(&dir.join("sub"), &dir.join("sub"))
                .err(),
            Some(crate::agent_pty::DispatchDirRefusal::BeingRemoved(
                dir.clone()
            )),
            "a directory inside one being removed is refused"
        );
        drop(removal);
        assert!(registry.hold_dir_for_dispatch(&dir, &dir).is_ok());
    }

    /// Scenario: one `--dir` dispatch is starting a unit in a directory when a
    /// second names it by another spelling, here through a link, as a drive
    /// letter names a share on Windows. The second is refused, whichever
    /// spelling came first, and a removal finds the directory in use under
    /// either (PRD #2828).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dir_being_started_is_held_under_its_other_spelling_too() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        let real = canonical(tmp.path()).join("real");
        std::fs::create_dir_all(real.join("wt")).unwrap();
        let link = canonical(tmp.path()).join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let (real, link) = (real.join("wt"), link.join("wt"));
        let registry = Arc::new(AgentPtyRegistry::new());

        for (first, second) in [(&link, &real), (&real, &link)] {
            let held = registry.hold_dir_for_dispatch(first, &real).unwrap();
            assert_eq!(
                registry.hold_dir_for_dispatch(second, &real).err(),
                Some(crate::agent_pty::DispatchDirRefusal::AlreadyHeld),
                "{} while {} is held",
                second.display(),
                first.display()
            );
            for spelled in [first, second] {
                assert!(registry.dir_in_use(spelled), "{}", spelled.display());
                assert!(registry.hold_dir_for_removal(spelled).is_none());
            }
            drop(held);
            assert!(!registry.dir_in_use(first) && !registry.dir_in_use(second));

            let removal = registry.hold_dir_for_removal(first).unwrap();
            assert!(registry.hold_dir_for_dispatch(second, &real).is_err());
            drop(removal);
        }

        // The command itself, while a dispatch holds the link's spelling.
        let (event_tx, _rx) = tokio::sync::broadcast::channel(64);
        let ctx = DispatchContext {
            caller_work: None,
            working_dir: repo.clone(),
            registry: registry.clone(),
            event_tx,
            worktrees: new_worktree_registry(),
            default_command: None,
            state: None,
            caller: None,
        };
        let _held = registry.hold_dir_for_dispatch(&link, &real).unwrap();
        let result = handle_dispatch_at(
            &ctx,
            "second",
            "task",
            Some(&crate::event::DispatchShape::SingleAgent),
            LaunchChoice::default(),
            Some(&real.to_string_lossy()),
        )
        .await;
        assert!(
            !result.success && result.message.contains("another dispatch is starting"),
            "{}",
            result.message
        );
        assert!(registry.agent_records().is_empty(), "nothing was started");
    }

    /// Scenario: a cleanup already holds a worktree for removal under a
    /// symlinked spelling, its registry entry taken, when a `--dir` dispatch
    /// arrives with the resolved path. The dispatch is refused.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dir_dispatch_is_refused_while_another_spelling_is_being_removed() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        let real = tmp.path().join("real");
        std::fs::create_dir_all(real.join("wt")).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let registry = Arc::new(AgentPtyRegistry::new());
        let removal = registry
            .hold_dir_for_removal(&link.join("wt"))
            .expect("an unused worktree is held for removal");
        let (event_tx, _rx) = tokio::sync::broadcast::channel(64);
        let ctx = DispatchContext {
            caller_work: None,
            working_dir: repo.clone(),
            registry: registry.clone(),
            event_tx,
            worktrees: new_worktree_registry(),
            default_command: None,
            state: None,
            caller: None,
        };
        let resolved = canonical(&real.join("wt")).to_string_lossy().into_owned();
        let result = handle_dispatch_at(
            &ctx,
            "into-removal",
            "task",
            Some(&crate::event::DispatchShape::SingleAgent),
            LaunchChoice::default(),
            Some(&resolved),
        )
        .await;
        assert!(!result.success, "{}", result.message);
        assert!(
            result.message.contains("is being removed"),
            "{}",
            result.message
        );
        assert!(registry.agent_records().is_empty(), "nothing was started");
        drop(removal);
        assert!(
            !registry.dir_in_use(Path::new(&resolved)),
            "the dispatch's hold was released"
        );
    }

    /// Scenario: a worktree the deck records is spelled through a symlinked
    /// parent, and `--dir` arrives with the resolved path. The unit is rooted
    /// at the recorded spelling, so the removal guards, which compare by
    /// spelling, count it against that worktree's cleanup.
    #[cfg(unix)]
    #[test]
    fn a_dir_unit_is_rooted_at_the_spelling_of_a_recorded_worktree() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir_all(real.join("wt")).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let recorded = link.join("wt");
        let resolved = canonical(&real.join("wt"));

        let placed =
            place_in_existing_dir(&resolved.to_string_lossy(), std::slice::from_ref(&recorded))
                .expect("an existing directory is placed");
        assert_eq!(placed.canonical, resolved);
        assert_eq!(placed.spawn_at, recorded, "rooted at the recorded spelling");

        let unrecorded = place_in_existing_dir(&resolved.to_string_lossy(), &[]).unwrap();
        assert_eq!(unrecorded.spawn_at, resolved, "else at the resolved path");
        let err = place_in_existing_dir("relative", &[]).unwrap_err();
        assert!(err.contains("absolute"), "{err}");
    }

    /// Scenario: `--dir` names a relative path, or a file. The dispatch is
    /// refused before anything else, and no worktree is created.
    #[tokio::test]
    async fn a_dir_that_is_not_an_absolute_directory_is_refused_creating_nothing() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        let file = tmp.path().join("a-file");
        std::fs::write(&file, "x").unwrap();
        let (event_tx, _rx) = tokio::sync::broadcast::channel(64);
        let ctx = DispatchContext {
            caller_work: None,
            working_dir: repo.clone(),
            registry: Arc::new(AgentPtyRegistry::new()),
            event_tx,
            worktrees: new_worktree_registry(),
            default_command: None,
            state: None,
            caller: None,
        };
        for (dir, says) in [
            ("relative/path".to_string(), "absolute"),
            (file.to_string_lossy().into_owned(), "not a directory"),
        ] {
            let result = handle_dispatch_at(
                &ctx,
                "dir-unit",
                "task",
                Some(&crate::event::DispatchShape::SingleAgent),
                LaunchChoice::default(),
                Some(&dir),
            )
            .await;
            assert!(!result.success, "{dir}: {}", result.message);
            assert!(
                result.message.starts_with("dispatch: ") && result.message.contains(says),
                "{dir}: {}",
                result.message
            );
        }
        assert!(
            !derive_dispatch_paths(&repo, "dir-unit")
                .worktree_dir
                .exists(),
            "a refused --dir dispatch creates no worktree"
        );
        assert!(!branch_exists(tmp.path(), &repo, "agent/dispatch-dir-unit"));
        assert!(ctx.worktrees.lock().unwrap().is_empty());
    }

    /// PRD #468 M2: a `--dir` dispatch resolves its orchestration from the
    /// TARGET directory's config, not the caller's. The caller's repo offers
    /// `caller-team`, the target offers `target-team`; asking for the caller's
    /// is refused naming the target's, before anything is created.
    #[tokio::test]
    async fn a_dir_dispatch_resolves_orchestrations_from_the_target_directory() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo_in(tmp.path(), &repo);
        let team = |name: &str| {
            format!(
                "[[orchestrations]]\nname = \"{name}\"\n\n\
                 [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n"
            )
        };
        std::fs::write(repo.join(".dot-agent-deck.toml"), team("caller-team")).unwrap();
        let target = tmp.path().join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join(".dot-agent-deck.toml"), team("target-team")).unwrap();

        let (event_tx, _rx) = tokio::sync::broadcast::channel(64);
        let ctx = DispatchContext {
            caller_work: None,
            working_dir: repo.clone(),
            registry: Arc::new(AgentPtyRegistry::new()),
            event_tx,
            worktrees: new_worktree_registry(),
            default_command: None,
            state: None,
            caller: None,
        };
        let target_arg = canonical(&target).to_string_lossy().into_owned();
        let result = handle_dispatch_at(
            &ctx,
            "dir-team",
            "task",
            Some(&crate::event::DispatchShape::Orchestration {
                name: Some("caller-team".into()),
            }),
            LaunchChoice::default(),
            Some(&target_arg),
        )
        .await;
        assert!(!result.success, "{}", result.message);
        assert!(
            result.message.contains("target-team"),
            "the refusal offers the target directory's orchestrations: {}",
            result.message
        );
        assert_eq!(result.worktree_dir, canonical(&target));
        assert!(
            !derive_dispatch_paths(&repo, "dir-team")
                .worktree_dir
                .exists()
        );
        assert!(ctx.worktrees.lock().unwrap().is_empty());

        let listing = list_targets_response_for_dir(&target_arg);
        assert_eq!(listing.error, None, "{}", listing.rendered);
        assert!(
            listing.rendered.contains("target-team"),
            "{}",
            listing.rendered
        );
        assert!(
            !listing.rendered.contains("caller-team"),
            "{}",
            listing.rendered
        );
        let refused = list_targets_response_for_dir("relative");
        assert!(refused.error.is_some() && refused.orchestrations.is_empty());
    }

    /// The `dir` field is additive: an older CLI's dispatch, with no `dir`,
    /// still parses as a default dispatch, and a dispatch with none serializes
    /// without the key, byte for byte what an older CLI sends.
    #[test]
    fn dispatch_signal_dir_is_additive_and_omitted_when_absent() {
        let legacy = r#"{"message_type":"dispatch","pane_id":"p1","name":"unit",
                         "task":"do it","timestamp":"2026-08-08T00:00:00Z"}"#;
        let msg: crate::event::DaemonMessage = serde_json::from_str(legacy).unwrap();
        let crate::event::DaemonMessage::Dispatch(sig) = msg else {
            panic!("expected a dispatch message");
        };
        assert_eq!(sig.dir, None);
        let json = serde_json::to_string(&crate::event::DaemonMessage::Dispatch(sig)).unwrap();
        assert!(!json.contains("\"dir\""), "{json}");
    }

    /// The wire choice maps onto the spawn override, and ABSENT stays absent —
    /// that is what preserves the pre-selector behaviour for an older CLI.
    #[test]
    fn wire_shape_maps_onto_the_spawn_override() {
        use crate::event::DispatchShape;
        assert_eq!(shape_override_of(None), None);
        assert_eq!(
            shape_override_of(Some(&DispatchShape::SingleAgent)),
            Some(SpawnShapeOverride::SingleAgent)
        );
        assert_eq!(
            shape_override_of(Some(&DispatchShape::Orchestration { name: None })),
            Some(SpawnShapeOverride::Orchestration(None))
        );
        assert_eq!(
            shape_override_of(Some(&DispatchShape::Orchestration {
                name: Some("review".into())
            })),
            Some(SpawnShapeOverride::Orchestration(Some("review".into())))
        );
    }

    /// The `shape` field is additive: a payload written by a CLI that predates it
    /// still deserializes, and lands as `None` (= config-derived), so an older
    /// client keeps working against a newer daemon.
    #[test]
    fn dispatch_signal_without_shape_still_deserializes_as_config_derived() {
        let legacy = r#"{"message_type":"dispatch","pane_id":"p1","name":"unit",
                         "task":"do it","timestamp":"2026-08-08T00:00:00Z"}"#;
        let msg: crate::event::DaemonMessage =
            serde_json::from_str(legacy).expect("a pre-selector dispatch payload must still parse");
        match msg {
            crate::event::DaemonMessage::Dispatch(sig) => {
                assert_eq!(sig.name, "unit");
                assert!(
                    sig.shape.is_none(),
                    "an omitted shape must mean config-derived, not a parse failure"
                );
            }
            other => panic!("expected a dispatch message, got {other:?}"),
        }
    }
}
