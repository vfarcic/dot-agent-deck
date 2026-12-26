# Starting from a repository on a cluster deck

A cluster deck starts an agent, or a team, from a git repository (PRD #2662). It reads the repository before anything runs, asks a person once, and starts every role at the commit that was read. This page is for people changing that code. A deck on a machine starts from directories and keeps its own rule, `src/project_trust.rs`.

## The three steps

| Step | Request | What the deck does |
| --- | --- | --- |
| Look | `ResolveRepository` | resolves the branch to a commit, reads the project file and the files that decide permissions, and answers what could be started and whether it is trusted |
| Prepare | `PrepareRepositoryOrchestration` | takes what it read at that commit, from memory, compares it with the digest the person was shown, records the approval or refuses, and writes a **run** |
| Start | `StartAgent` for each role, naming the run | starts the role as the run has it, at the run's commit |

`RevokeRepositoryTrust` takes the approval back. The approval compares and writes in one step, and one that was under way when the trust was taken back is refused (`repository_trust::approve_since`). All four travel behind the capability `repository-orchestration`, and `src/daemon_client.rs` checks it before sending any of them. An agent may look. It may prepare only what is already trusted, and `approve` from an agent is refused, as is revoking (`src/daemon_protocol.rs::repository_request`).

A single agent goes through the same steps as a team of one role.

The clients show the look as a review before the other two. Its words, and what it lists, come from one place, `src/substrate/repository_review.rs`: the TUI draws it in `src/ui_repository_form.rs`, and the desktop app's backend (`desktop/src-tauri/src/repository_start.rs`) hands it to `RepositoryReviewDialog.tsx`. Changes that do not ask are listed there, before Start.

## A start that waits for a person

When an agent asks to prepare what no person approved, or a delegate or a restart needs an agent of a team whose approval is gone, the deck refuses and lists a request (`src/trust_requests.rs::raise_repository`) in the list issue #2330 made for projects, with `TrustRequest::repository` saying what to read. The list is kept in `waiting-approvals.json` in the state directory, so a restart does not lose it, and a request stays until a person approves or denies it. A client opens its review only when asked to, because opening it makes the deck read the repository. Approving in the review is the same request a person's start makes, with nothing started after it; the agent is told in its inbox and tries again.

## One repository, one URL

`src/substrate/repository.rs` turns every spelling into one canonical URL: HTTPS, the host in lower case, no user, the port as a number and left out when it is 443. On github.com, gitlab.com and bitbucket.org the path is in lower case and loses `.git`. On any other host the path is kept byte for byte, because two spellings can be two repositories there. The clone and the trust store both use it. GitHub and GitLab were measured to serve the lower-case path without a redirect; Bitbucket answered 401 for both spellings, so its half of the rule is not confirmed.

## Reading without running

`src/substrate/bootstrap.rs` makes a sandbox of its own for each reading. The agent host in it (`src/agent_host/repo_read.rs`) fetches the commit and reads files out of git's objects. Nothing is checked out. Hooks, filters, submodules, redirects and every protocol but HTTPS are off. The sandbox reaches the repository's own host and no other, with the deck's git credential for that host when it has one (`src/substrate/actors.rs::reaching_only`). A host the deck's own network settings do not allow is refused before that.

Links are resolved in the file system's order: a link is followed before a `..` after it. What cannot be compared exactly is refused, with the path and what to do: a path or a link's target that is not UTF-8 among the files that count, a path that passes through more than 20 links, and a path through a link that leads out of the repository, with an absolute target or with `..` past its top. Such a link could come back in, to a file whose changes nobody would be asked about. A link that leads to nothing in the repository is compared as its own text.

What a reading takes from a repository is cleaned before the deck shows it or puts it in an error (`src/substrate/repository_trust.rs::shown`): control characters are written out, and text that looks like a credential is hidden. The deck keeps the command as it stands, to run it and to compare it. A team or a role whose name would be changed by that is refused, because clients send the name back. A project file that is not valid is reported by its line, without the parser's words.

The sandbox is written to the actor map before it exists, marked as never started, and deleted after the reading, a failed one included. A daemon that dies in between leaves the entry, and the next one deletes the sandbox.

## What asks again

`src/substrate/repository_trust.rs` keeps one entry for each repository and what was started from it, in `repository-trust.json` in the state directory. A start asks when one of these differs from what was approved, a narrowing included:

- the set of roles
- a role's agent or command
- a credential the role gets: its kind, host, Secret reference, header, prefix or variables. Its value is not read, so a new value in the same Secret does not ask
- a file its agent takes permissions from, byte for byte
- a file or a folder its command names, such as `--settings ci/settings.json`, and the files of the launcher it starts, such as `devbox.json`; or the whole repository when that cannot be told from the command

When a role declares one agent and its command starts another, the files of both count.

What a role is only told (its prompt, its description, `clear`) does not ask, and neither do the team's `on_demand` and `worker_response_timeout_minutes`. The next start carries a notice of a change, once.

A **plain** command is words and quotes. `src/substrate/repository_trust.rs::named` splits it with `shlex`, and each word counts when it names a file or a folder of the repository, read from the folder the agent starts in and from the top. So does what follows an `=` in it or the letter of an option such as `-Cci`, and so do the words inside a quoted one. Which option takes a file is not worked out: a word that happens to name a file makes the deck ask once too often, which is harmless. A folder counts with everything in it.

What the command starts decides what else counts (`started_by`). Leading `NAME=value` words, `env`, `nohup` and the other wrappers `src/blanket_approval.rs::launcher_end` reads, and `sh -c` are looked through.

| It starts | What counts |
| --- | --- |
| an agent the deck knows | nothing more |
| a script by its path (`./run.sh`, `bash run.sh`) | that file, as a word of the command |
| `devbox` | `devbox.json`, `devbox.jsonc` |
| `npm`, `pnpm`, `yarn`, `bun` | `package.json`, `.npmrc`, `pnpm-workspace.yaml`, `.pnpmfile.cjs`, `.yarnrc`, `.yarnrc.yml`, `bunfig.toml` |
| `make` | `GNUmakefile`, `makefile`, `Makefile` |
| `just` | `justfile`, `Justfile`, `JUSTFILE`, `.justfile` |
| `task` | `Taskfile.yml` and the other names Task looks for |
| `mise` | `mise.toml` and its local and dotted forms, `mise`, `.mise`, `.config/mise`, the task folders, `.tool-versions` |
| anything else, `npx` and its like included | the whole repository |

A launcher's files count in the folder the agent starts in and in each folder above it up to the repository's top, also when they are not there yet. A launcher named later in the command counts too, as in `devbox run npm run worker`. A launcher given an option of its own before `--`, or a yarn workspace, counts the whole repository, since that can choose another folder or file. The names are from the launchers' documentation and source: [devbox](https://github.com/jetify-com/devbox/blob/main/internal/devconfig/configfile/file.go), [just](https://github.com/casey/just#readme), [Task](https://github.com/go-task/task/blob/main/taskfile/taskfile.go), [mise](https://mise.jdx.dev/configuration.html).

For any other command the whole repository counts, by the id git gives the commit's top folder, so the deck asks again after any change. That is one with shell syntax, in quotes or out of them, since a quoted word may be a script for another shell: `$`, a backquote, `;`, `|`, `&`, `(`, `)`, `<`, `>`, `*`, `?`, `[`, `~`, `{`, `#`, `\` or a line break. It is also one that does not split, and one that names the top folder or a path outside the repository. A quoted prompt that ends in `?` is caught too, and that is accepted. A model name that ends in `[1m]` stays plain. The role's `any_change` in what the deck answers, and what it says changed, tell the person why and that a plain command avoids it.

Limits. A path joined to other text in one word in another way, as in `a.json,b.json`, is not seen. A script named by its path counts, and a launcher's own file does, but what either of them reads, includes or runs does not. Neither does a `justfile` in another mix of cases, nor the file of a mise environment (`mise.production.toml`). A change of a file's mode alone is not compared, except where a folder or the whole repository counts.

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

A prepared start is a folder, `repository-runs/<id>` in the state directory: `run.json` with the commit, the approved permissions and the task, and a copy of the project file. The id is 128 random bits and is what each `StartAgent` names. The folder with the project file is the team's `orchestration_cwd`, so everything that reads a team's configuration reads it at the pinned commit, and `src/state.rs::trust_check` leaves these folders to this module. It does so on a cluster deck, for the folders of runs in that deck's own state directory. A deck on a machine asks for its own approval in any folder.

`repository_runs::admit` is where a launch is let through (`src/substrate/launch.rs::build`): a role a person starts, one that a delegate starts on demand and one restarted in its pane without a sandbox. It refuses a repository start with no run, and a run whose approval was revoked or replaced by one with other permissions. Of what the client sent for the environment, the launch keeps the pane's id. The shell and the other variables are the deck's.

An agent that has a sandbox can be run in it again: a `clear = true` worker for its next task, or a role somebody restarts. That goes on while the repository's team is approved, in this version or another, so a team that runs is not stopped by an approval of a newer one. Once the trust is taken back it is refused, and a person has to start the team from the New agent form once (`repository_runs::may_run_again`). The running agent and its task are left alone, unless the trust is taken back while the worker is already starting again: that can end its previous task. The actor map keeps what each agent was approved as, so this holds after the deck restarts. Delegating to a worker that is running and keeps its conversation asks nothing.

A run nothing has used for an hour is deleted when the deck starts or prepares another.

## After the deck restarts

A cluster deck's agents outlive it, with their agent and pane ids. After the adoption and before the hook socket answers, `src/team_restore.rs::reseat_adopted` gives them back their roles from the seats saved in the actor map.

`src/inbox_team_work.rs` keeps the open tasks and the reports nobody confirmed in `team-work.json`:

- A task is saved before its worker can fetch it, with who gave it, who has it and whether the worker confirmed it. When it cannot be saved, the delegation is refused and the orchestrator is told why. Before a `clear = true` worker is restarted for a task, the file is written once as a check, so a volume that takes no writes leaves the worker and its older task as they were. One that fills up between that check and the save ends the older task. After a restart a confirmed one carries on. For an unconfirmed one the orchestrator gets the message `a task may not have arrived`, and delegating again replaces it. A task that was being handed out when the deck died wins over the worker's older one.
- A report is saved before the worker's `work-done` is answered. It is posted at least once: after a restart it is posted again, under its own id, unless the orchestrator's confirmation was saved. A deck that dies right after a confirmation can post the report again.
- A report that cannot be saved is still taken, and the deck logs a warning. The next change saves it. It is lost if the deck restarts before that. A worker that repeats `work-done` is told that the report was already taken.
- What belongs to an agent that is gone is dropped.
- A file that cannot be read is kept as `team-work.unreadable-<time>.json`, and each orchestrator gets the message `open tasks may be lost`, which tells it to ask its workers.

A task carried over has no idle-worker timer.
