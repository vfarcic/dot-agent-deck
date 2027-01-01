# Starting from a repository on a cluster deck

A cluster deck starts an agent, or a team, from a git repository (PRD #2662). It reads the repository before anything runs, asks a person once, and starts every role at the commit that was read. This page is for people changing that code. A deck on a machine starts from directories and keeps its own rule, `src/project_trust.rs`.

## The three steps

| Step | Request | What the deck does |
| --- | --- | --- |
| Look | `ResolveRepository` | resolves the branch to a commit, reads the project file and the files that decide permissions, and answers what could be started and whether it is trusted |
| Prepare | `PrepareRepositoryOrchestration` | takes what it read at that commit, from memory, compares it with the digest the person was shown, records the approval when there is one, and writes a **run** |
| Start | `StartAgent` for each role, naming the run | starts the role as the run has it, at the run's commit |

Each look carries the **revision** of the repository's trust, which every revoke raises, and an approval names it. One that names another revision approves nothing, so a revoke ends every review made before it. A start from a review marked trusted sends no approval. When the deck does not trust what a person starts, it answers with the start as it stands now, and the client shows the review again.

`RevokeRepositoryTrust` takes the approval back. All of these travel behind the capability `repository-orchestration`, and `src/daemon_client.rs` checks it before sending any of them. An agent may look. It may prepare only what is already trusted, and `approve` from an agent is refused, as is revoking (`src/daemon_protocol.rs::repository_request`).

A single agent goes through the same steps as a team of one role.

The clients show the look as a review before the other two. Its words come from one place, `src/substrate/repository_review.rs`, for `src/ui_repository_form.rs` and for the desktop app's `RepositoryReviewDialog.tsx`. Changes that do not ask are listed there, before Start.

## A start that waits for a person

When an agent asks to prepare what no person approved, or a delegate or a restart needs an agent of a team whose approval is gone, the deck refuses and lists a request (`src/trust_requests.rs::raise_repository`) in the list issue #2330 made for projects, with `TrustRequest::from_repository`. A request is about one version: the deck keeps the commit, what an approval of it covers and what a person is shown, in `waiting-approvals.json` in the state directory, which only its owner can read. Clients and agents are sent an id, a digest and names, never a command.

`ReviewWaitingStart` with the id and the digest shows it, whatever the branch holds by now, and approves it when it names a revision. `DenyTrustRequest` takes the same two. Either is refused once the request was answered or replaced. A request closes when a person answers it, when anything else makes its start trusted, and when the same start is asked for at another version; the agents that waited are told which. The deck looks again when it starts, for an approval saved just before it stopped.

A preparation is refused, whoever asks, when the command, the task or a name given with it looks like it holds a credential, before anything is kept. So is an agent's request for a repository whose own command does; a person sees that command with the value hidden and can approve it. Each field and the whole list have a limit (`What::check`, `Hub::fits`). A refusal does not repeat the value.

## A start that failed, made again

`DaemonClient::prepare_repository_start` does it with steps every client has. The deck prepares the new start, which knows nothing of the old one. Then the client closes what failed with the ordinary `stop-agent`, a team's workers first and its orchestrator last, and then it starts what was prepared. A step that fails leaves the failed orchestrator, whose start can be made again, or a form whose **Start** works again. A prepared start (`repository-runs/<id>`) is deleted with the last agent that came from it, or after an hour when none did.

## One repository, one URL

`src/substrate/repository.rs` turns every spelling into one canonical URL: HTTPS, the host in lower case, no user, the port as a number and left out when it is 443. On github.com, gitlab.com and bitbucket.org the path is in lower case and loses `.git`. On any other host the path is kept byte for byte, because two spellings can be two repositories there. GitHub and GitLab were measured to serve the lower-case path without a redirect; for Bitbucket that is not confirmed.

## Reading without running

`src/substrate/bootstrap.rs` makes a sandbox of its own for each reading. The agent host in it (`src/agent_host/repo_read.rs`) fetches the commit and reads files out of git's objects. Nothing is checked out. Hooks, filters, submodules, redirects and every protocol but HTTPS are off. The sandbox reaches the repository's own host and no other, with the deck's git credential for that host when it has one (`src/substrate/actors.rs::reaching_only`). A host the deck's own network settings do not allow is refused before that.

Links are resolved in the file system's order: a link is followed before a `..` after it. What cannot be compared exactly is refused, with the path and what to do: a path or a link's target that is not UTF-8 among the files that count, a path that passes through more than 20 links, and a path through a link that leads out of the repository, with an absolute target or with `..` past its top. Such a link could come back in, to a file whose changes nobody would be asked about. A link that leads to nothing in the repository is compared as its own text.

What a reading takes from a repository is cleaned before the deck shows it or puts it in an error (`src/substrate/repository_trust.rs::shown`): hidden characters are written out (`src/untrusted_text.rs::lossless`), and text that looks like a credential is hidden. The deck keeps the command as it stands, to run it and to compare it. A team or a role whose name would be changed by that is refused, because clients send the name back. A project file that is not valid is reported by its line, without the parser's words.

The sandbox is written to the actor map before it exists, marked as never started, and deleted after the reading, a failed one included. A daemon that dies in between leaves the entry, and the next one deletes the sandbox.

## What asks again

`src/substrate/repository_trust.rs` keeps one entry for each repository and what was started from it, in `repository-trust.json` in the state directory. A start asks when one of these differs from what was approved, a narrowing included:

- the set of roles
- a role's agent or command
- a credential the role gets: its kind, host, Secret reference, header, prefix or variables. Its value is not read, so a new value in the same Secret does not ask
- a file its agent takes permissions from, byte for byte
- a file or a folder its command names, such as `--settings ci/settings.json`, and the files of the launcher it starts, such as `devbox.json`; or the whole repository when that cannot be told from the command

When a role declares one agent and its command starts another, the files of both count.

What a role is only told (its prompt, its description, `clear`) does not ask, and neither do the team's `on_demand`, `worker_response_timeout_minutes` and `branches`: a branch's name says where work goes, not what a role may do. The next start carries a notice of a change, once.

The folder the agents start in is part of what is approved: the same team in another folder is another start. A folder that is a link in the repository, or is reached through one, is refused when the repository is read (`Tree::no_link_on`): what is compared is found by the path that was given, and the agents would start somewhere else.

What a command starts decides what else counts (`started_by`). Four forms are followed, each after any `NAME=value` words:

| Form | What counts beside the files it names |
| --- | --- |
| an agent the deck knows, with any arguments | nothing |
| a script of the repository by its path, alone or as a shell's only argument (`./run.sh`, `bash run.sh`) | that file |
| a launcher below, its run word when it has one, and one script name that is not a launcher | the launcher's files |
| `devbox run [--]` and an agent the deck knows | devbox's files |

**Anything else counts the whole repository**, by the id git gives the commit's top folder, so the deck asks again after any change. That includes an option of a launcher, `env` and other wrappers, `sh -c`, `npx`, arguments after a script, and shell syntax in or out of quotes. The role's `any_change` tells the person so.

| Launcher | Its files |
| --- | --- |
| `devbox` | `devbox.json`, `devbox.jsonc` |
| `npm`, `pnpm`, `yarn`, `bun` | `package.json`, `.npmrc`, `pnpm-workspace.yaml`, `.pnpmfile.cjs`, `.yarnrc`, `.yarnrc.yml`, `bunfig.toml` |
| `make` | `GNUmakefile`, `makefile`, `Makefile` |
| `just` | `justfile`, `Justfile`, `JUSTFILE`, `.justfile` |
| `task` | `Taskfile.yml` and the other names Task looks for |
| `mise` | `mise.toml` and its local and dotted forms, `mise`, `.mise`, `.config/mise`, the task folders, `.tool-versions` |

They count in the folder the agent starts in and in each folder above it up to the repository's top, also when they are not there yet. The names are from the launchers' documentation and source: [devbox](https://github.com/jetify-com/devbox/blob/main/internal/devconfig/configfile/file.go), [just](https://github.com/casey/just#readme), [Task](https://github.com/go-task/task/blob/main/taskfile/taskfile.go), [mise](https://mise.jdx.dev/configuration.html).

In a followed command each word also counts when it names a file or a folder of the repository, read from the folder the agent starts in and from the top, and so does what follows an `=` in it or the letter of an option such as `-Cci` (`named`). A folder counts with everything in it.

Limits. A path joined to other text in another way, as in `a.json,b.json`, is not seen. What a script or a launcher's file reads, includes or runs does not count. A variable before a launcher can point it at another file, and is only seen when it names one. A change of a file's mode alone is not compared, except where a folder or the whole repository counts.

### An image

A role's image decides what every program in its sandbox is, the deck's own host included, so it counts as its command does: `RolePermissions::image` holds what the project file names, and another one asks again. An approval from before there were images reads as one of a role without an image. The size does not count (`sizes::numbers_of`); a changed one is news.

**An agent names only an image a person put in force** (`repository_runs::not_an_agents_image`): the deck's, or one in the stored approval of the same repository (`trust::approved_images`). What the project file says now does not count, because an agent can push that file, and a node fetches an image from outside what the agent's own network reaches. The refusal lists the images the agent may name and does not repeat the one it gave. `dispatch` and the preparation of a start check it, and so does a delegate for the worker it starts; `admit` checks once more as each sandbox is made, because an approval may have changed since. The images a team's own roles have stay as they were approved while it runs. A person's start takes any image, which the review shows in full, beside the one the project file names when that is another (`RepositoryRole::project_image`): the approval grants the project file's image, not the one the person typed.

### The files, for each agent

A file counts in any folder of the repository, because these CLIs also read the folders above or below the one they start in. A folder holding `.claude-plugin` or `.codex-plugin` is a plugin, and its manifests, hooks, MCP servers, agents, skills, commands, workflows and `bin` count for the agents marked with plugins.

| Agent | Counts | Left out, since it only instructs | Plugins | Source |
| --- | --- | --- | --- | --- |
| Claude Code | `.claude`, `.mcp.json`, `.worktreeinclude` | `.claude/CLAUDE.md`, `.claude/rules`, `.claude/output-styles`, `.claude/agent-memory` | yes | [settings](https://code.claude.com/docs/en/settings), [hooks](https://code.claude.com/docs/en/hooks), [MCP](https://code.claude.com/docs/en/mcp), [skills](https://code.claude.com/docs/en/skills), [subagents](https://code.claude.com/docs/en/sub-agents), [plugins](https://code.claude.com/docs/en/plugins-reference), [worktrees](https://code.claude.com/docs/en/worktrees), [memory](https://code.claude.com/docs/en/memory) |
| Codex | `.codex`, `.agents/skills`, `.agents/plugins`, `.claude-plugin/marketplace.json` | | yes | [config](https://learn.chatgpt.com/docs/config-file/config-basic), [hooks](https://learn.chatgpt.com/codex/hooks), [rules](https://learn.chatgpt.com/codex/agent-configuration/rules), [subagents](https://learn.chatgpt.com/codex/agent-configuration/subagents), [skills](https://learn.chatgpt.com/codex/build-skills), [plugins](https://learn.chatgpt.com/codex/build-plugins) |
| OpenCode | `opencode.json`, `opencode.jsonc`, `.opencode`, `.claude/skills`, `.agents/skills` | | no | [config](https://opencode.ai/docs/config/) |
| Pi | `.pi`, `.agents/skills` | `.pi/prompts`, `.pi/SYSTEM.md`, `.pi/APPEND_SYSTEM.md` | no | [README](https://github.com/badlogic/pi-mono/tree/main/packages/coding-agent) |
| Antigravity | `.agents`, `.agent`, `_agents`, `_agent`, `.gemini/config.json` | `rules` in each | no | [discovery](https://antigravity.google/docs/customization-discovery/), [settings](https://antigravity.google/docs/settings/), [permissions](https://antigravity.google/docs/permissions/), [hooks](https://antigravity.google/docs/hooks/), [rules](https://antigravity.google/docs/rules/) |

A command whose agent the deck does not know counts all of them. `reads` matches on the agent with no wildcard, so a new agent does not compile until its files are named.

The documentation leaves these open: whether Codex follows symbolic links for plugins, and how OpenCode treats `.opencode/tools`, `.opencode/package.json` and a project's `tui.json`. The first two of OpenCode's are inside a folder that counts whole; `tui.json` does not count.

## A run

A prepared start is a folder, `repository-runs/<id>` in the state directory: `.run.json` with the commit, the approved permissions, the task and the patterns for its branches, `.branches` with the ones of workers that joined, and a copy of the project file. The id is 128 random bits and is what each `StartAgent` names. The folder with the project file is the team's `orchestration_cwd`, so everything that reads a team's configuration reads it at the pinned commit, and `src/state.rs::trust_check` leaves these folders to this module. It does so on a cluster deck, for the folders of runs in that deck's own state directory. A deck on a machine asks for its own approval in any folder.

`repository_runs::admit` is where a launch is let through (`src/substrate/launch.rs::build`): a role a person starts, one that a delegate starts on demand and one restarted in its pane without a sandbox. It refuses a repository start with no run, and a new start of a run whose approval was revoked or replaced by one with other permissions. A role of a team that runs already, which is when a live orchestrator has the run's folder as its own, starts as that run was approved, at the run's commit, until the repository's trust is taken back. `repository_runs::refused` is that one rule; `team_waits`, which refuses a `delegate`, a `pane spawn` and a `pane restart` before they do anything, asks it too. Of what the client sent for the environment, the launch keeps the pane's id. The shell and the other variables are the deck's.

An agent that has a sandbox can be run in it again: a `clear = true` worker for its next task, or a role somebody restarts. That too goes on while the repository's team is approved, in this version or another. Once the trust is taken back it is refused, and a person has to start the team from the New agent form once (`repository_runs::may_run_again`). The running agent and its task are left alone, unless the trust is taken back while the worker is already starting again: that can end its previous task. The actor map keeps what each agent was approved as, so this holds after the deck restarts. Delegating to a worker that is running and keeps its conversation asks nothing.

A run nothing has used for an hour is deleted when the deck starts or prepares another.

## The team's branches

A run of a team has a base branch for its orchestrator and one for each worker (`src/substrate/team_branches.rs`). The patterns are the project file's `[orchestrations.branches]`, or the ones a person typed under Advanced, which `PrepareRepositoryOrchestration` carries and the run keeps. `{run}` is the first eight hex digits of a hash of the run's id, because the id itself is what a start names. `check` refuses a pattern before anything is approved, naming the rule; characters outside `[A-Za-z0-9._/-]` in a team's or a role's name become `-`, so a name is safe in the shell lines the messages give.

**The claim.** The deck runs no git, so the host of the orchestrator creates the branches after its clone and before the agent starts (`agent_host::repo::create`). It makes one empty commit on the approved one, whose message names the run, and pushes it to every name in one `--atomic` push, each with `--force-with-lease=<ref>:`, which means "only if it is not there". So the repository creates all of them or none, and of two runs that want one name, one gets it. The commit is what lets a host that took over from a lost one see that the branches are its own run's. No worker has a task before that, because only the orchestrator gives tasks. The clone stays on the approved commit; the orchestrator's first message tells it to switch.

A refusal ends the orchestrator's start, with git's words escaped, cut and with anything that looks like a credential withheld. It shows where every failed start does: the card, the badge and the pane's last line.

A role that joins a running team, or a worker started on demand, gets its branch the same way from its own host, on top of the base branch. Its name is added to the run's folder.

**The steps** are in the messages: `write_delegate_task` puts what to fetch before a task and what to push after it, the report's wrapper says how to merge and delete, and the orchestrator's context names its branches. A deck on a machine or over SSH has no branches, and its messages are byte for byte what they were (`substrate/branches/004`).

**At the end** the answer to `DispatchWorktreeClosePreview` lists the branches the run made. The deck does not ask the repository which are still there; `git push --delete` with full names accepts one that is gone.

## After the deck restarts

A cluster deck's agents outlive it, with their agent and pane ids. After the adoption and before the hook socket answers, `src/team_restore.rs::reseat_adopted` gives them back their roles from the seats saved in the actor map.

`src/inbox_team_work.rs` keeps the open tasks and the reports nobody confirmed in `team-work.json`:

- A task is saved before its worker can fetch it, with who gave it, who has it and whether the worker confirmed it. When it cannot be saved, the delegation is refused and the orchestrator is told why. Before a `clear = true` worker is restarted for a task, the file is written once as a check, so a volume that takes no writes leaves the worker and its older task as they were. One that fills up between that check and the save ends the older task. After a restart a confirmed one carries on. For an unconfirmed one the orchestrator gets the message `a task may not have arrived`, and delegating again replaces it. A task that was being handed out when the deck died wins over the worker's older one.
- A report is saved before the worker's `work-done` is answered. It is posted at least once: after a restart it is posted again, under its own id, unless the orchestrator's confirmation was saved. A deck that dies right after a confirmation can post the report again.
- A report that cannot be saved is still taken, and the deck logs a warning. The next change saves it. It is lost if the deck restarts before that. A worker that repeats `work-done` is told that the report was already taken.
- What the deck tells an orchestrator of a worker that did not start, or that its provider's usage limit stops, is kept until the orchestrator confirms it, like a report. Whether it was told is saved after the message: with the failed worker's entry in the actor map, or with the open task. So a deck that stops in between tells it twice, and never not at all. The check runs when the worker fails or blocks, when an orchestrator takes its seat, and when the deck takes a team over.
- A notice that the recipient's full inbox refused is kept until there is room, whatever it is about, and so is what it tells: it counts as told once it is posted. `InboxHub::tick` saves it at the latest a second after the refusal. This includes the end of a dispatched unit, which another deck sets aside as a recovery row. `a task may not have arrived` is the exception, because the next start says it again itself.
- The `worker exited` and `task not delivered` notices are kept the same way, and so is that a dispatched unit ended without a report, so its dispatcher is told once.
- An agent can end while the deck is away, or before the deck has read this file. It is still listed, so what it owed is taken back, and its end is then settled as if it had ended later (`src/team_restore.rs::restore_work`).
- What belongs to an agent that is not listed any more is dropped.
- A file that cannot be read is kept as `team-work.unreadable-<time>.json`, and each orchestrator gets the message `open tasks may be lost`, which tells it to ask its workers.

A task carried over has no idle-worker timer.
