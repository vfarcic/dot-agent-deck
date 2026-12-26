# Starting from a repository on a cluster deck

A cluster deck starts an agent, or a team, from a git repository (PRD #2662). It reads the repository before anything runs, asks a person once, and starts every role at the commit that was read. This page is for people changing that code. A deck on a machine starts from directories and keeps its own rule, `src/project_trust.rs`.

## The three steps

| Step | Request | What the deck does |
| --- | --- | --- |
| Look | `ResolveRepository` | resolves the branch to a commit, reads the project file and the files that decide permissions, and answers what could be started and whether it is trusted |
| Prepare | `PrepareRepositoryOrchestration` | takes what it read at that commit, from memory, compares it with the digest the person was shown, records the approval or refuses, and writes a **run** |
| Start | `StartAgent` for each role, naming the run | starts the role as the run has it, at the run's commit |

`RevokeRepositoryTrust` takes the approval back. All four travel behind the capability `repository-orchestration`, and `src/daemon_client.rs` checks it before sending any of them. An agent may look. It may prepare only what is already trusted, and `approve` from an agent is refused, as is revoking (`src/daemon_protocol.rs::repository_request`).

A single agent goes through the same steps as a team of one role. The New agent forms still have one Start button, so `DaemonClient` looks, approves and starts in one go for them (`approve_single_agent`).

## One repository, one URL

`src/substrate/repository.rs` turns every spelling into one canonical URL: HTTPS, the host in lower case, no user, no port 443. On github.com, gitlab.com and bitbucket.org the path is in lower case and loses `.git`. On any other host the path is kept byte for byte, because two spellings can be two repositories there. The clone and the trust store both use it. GitHub and GitLab were measured to serve the lower-case path without a redirect; Bitbucket answered 401 for both spellings, so its half of the rule is not confirmed.

## Reading without running

`src/substrate/bootstrap.rs` makes a sandbox of its own for each reading. The agent host in it (`src/agent_host/repo_read.rs`) fetches the commit and reads files out of git's objects. Nothing is checked out. Hooks, filters, submodules, redirects and every protocol but HTTPS are off, and the sandbox gets the deck's git credentials and no other.

The sandbox is written to the actor map before it exists, marked as never started, and deleted after the reading, a failed one included. A daemon that dies in between leaves the entry, and the next one deletes the sandbox.

## What asks again

`src/substrate/repository_trust.rs` keeps one entry for each repository and what was started from it, in `repository-trust.json` in the state directory. A start asks when one of these differs from what was approved, a narrowing included:

- the set of roles
- a role's agent, command or credentials
- a file its agent takes permissions from, byte for byte
- a file the command hands its agent in an option or a variable, such as `--settings ci/settings.json`

What a role is only told (its prompt, its description, sizes, timeouts, delegation) does not ask. The next start carries a notice of it, once.

Two limits. A script the command runs is not followed, so a change inside it does not ask. A change of a file's mode alone is not compared.

### The files, for each agent

A file counts in any folder of the repository, because these CLIs also read the folders above or below the one they start in. A folder holding `.claude-plugin` or `.codex-plugin` is a plugin, and its manifests, hooks, MCP servers, agents, skills, commands, workflows and `bin` count for the agents marked with plugins.

| Agent | Counts | Left out, since it only instructs | Plugins | Source |
| --- | --- | --- | --- | --- |
| Claude Code | `.claude`, `.mcp.json`, `.worktreeinclude` | `.claude/CLAUDE.md`, `.claude/rules`, `.claude/output-styles`, `.claude/agent-memory` | yes | [settings](https://code.claude.com/docs/en/settings), [hooks](https://code.claude.com/docs/en/hooks), [MCP](https://code.claude.com/docs/en/mcp), [skills](https://code.claude.com/docs/en/skills), [subagents](https://code.claude.com/docs/en/sub-agents), [plugins](https://code.claude.com/docs/en/plugins-reference), [worktrees](https://code.claude.com/docs/en/worktrees), [memory](https://code.claude.com/docs/en/memory) |
| Codex | `.codex`, `.agents/skills`, `.agents/plugins`, `.claude-plugin/marketplace.json` | | yes | [config](https://learn.chatgpt.com/docs/config-file/config-basic), [hooks](https://learn.chatgpt.com/codex/hooks), [rules](https://learn.chatgpt.com/codex/agent-configuration/rules), [subagents](https://learn.chatgpt.com/codex/agent-configuration/subagents), [skills](https://learn.chatgpt.com/codex/build-skills), [plugins](https://learn.chatgpt.com/codex/build-plugins) |
| OpenCode | `opencode.json`, `opencode.jsonc`, `.opencode`, `.claude/skills`, `.agents/skills` | | no | [config](https://opencode.ai/docs/config/) |
| Pi | `.pi`, `.agents/skills` | `.pi/prompts`, `.pi/SYSTEM.md`, `.pi/APPEND_SYSTEM.md` | no | [README](https://github.com/badlogic/pi-mono/tree/main/packages/coding-agent) |
| Devin | `.devin`, `.agents`, and what it imports: `.claude/settings.json`, `.claude/settings.local.json`, `.claude/skills`, `.mcp.json`, `.cursor/mcp.json`, `opencode.json`, `.zed/settings.json`, and `skills` in `.windsurf`, `.kiro`, `.github` and `.codex` | `.devin/rules`, `.agents/rules` | no | [config](https://docs.devin.ai/cli/reference/configuration/config-file.md), [imports](https://docs.devin.ai/cli/reference/configuration/read-config-from.md), [permissions](https://docs.devin.ai/cli/reference/permissions.md), [hooks](https://docs.devin.ai/cli/extensibility/hooks/overview.md), [skills](https://docs.devin.ai/cli/extensibility/skills/overview.md), [rules](https://docs.devin.ai/cli/extensibility/rules.md) |
| Antigravity | `.agents`, `.agent`, `_agents`, `_agent`, `.gemini/config.json` | `rules` in each | no | [discovery](https://antigravity.google/docs/customization-discovery/), [settings](https://antigravity.google/docs/settings/), [permissions](https://antigravity.google/docs/permissions/), [hooks](https://antigravity.google/docs/hooks/), [rules](https://antigravity.google/docs/rules/) |

A command whose agent the deck does not know counts all of them. `reads` matches on the agent with no wildcard, so a new agent does not compile until its files are named.

The documentation leaves these open: whether Codex follows symbolic links for plugins, and how OpenCode treats `.opencode/tools`, `.opencode/package.json` and a project's `tui.json`. The first two of OpenCode's are inside a folder that counts whole; `tui.json` does not count.

## A run

A prepared start is a folder, `repository-runs/<id>` in the state directory: `run.json` with the commit, the approved permissions and the task, and a copy of the project file. The id is 128 random bits and is what each `StartAgent` names. The folder with the project file is the team's `orchestration_cwd`, so everything that reads a team's configuration reads it at the pinned commit, and `src/state.rs::trust_check` leaves these folders to this module.

`repository_runs::admit` is where a launch is let through (`src/substrate/launch.rs::build`): a role a person starts, one that a delegate starts on demand and one restarted in its pane without a sandbox. It refuses a repository start with no run, and a run whose approval was revoked or replaced by one with other permissions. Delegating to a worker that is already running asks nothing.

A run nothing has used for an hour is deleted when the deck starts or prepares another.

## After the deck restarts

A cluster deck's agents outlive it, with their agent and pane ids. After the adoption and before the hook socket answers, `src/team_restore.rs::reseat_adopted` gives them back their roles from the seats saved in the actor map.

`src/inbox_team_work.rs` keeps the open tasks and the reports nobody confirmed in `team-work.json`:

- A task is saved before its worker can fetch it, with who gave it, who has it and whether the worker confirmed it. When it cannot be saved, the delegation is refused and the orchestrator is told why. After a restart a confirmed one carries on. For an unconfirmed one the orchestrator gets the message `a task may not have arrived`, and delegating again replaces it.
- A report is saved before the worker's `work-done` is answered. It is posted at least once: after a restart it is posted again, under its own id, unless the orchestrator's confirmation was saved. A deck that dies right after a confirmation can post the report again.
- A report that cannot be saved is still taken, and the deck logs a warning. The next change saves it. It is lost if the deck restarts before that. A worker that repeats `work-done` is told that the report was already taken.
- What belongs to an agent that is gone is dropped.
- A file that cannot be read is kept as `team-work.unreadable-<time>.json`, and each orchestrator gets the message `open tasks may be lost`, which tells it to ask its workers.

A task carried over has no idle-worker timer.
